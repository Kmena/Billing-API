//! QA V4, cases 2 and 3. The two synthetic cursor states are intentionally
//! offline. No worker is alive while we inspect HTTP and database effects.
use super::*;

async fn state(db: &PgPool, id: Uuid) -> Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
        'cursor', to_jsonb(j),'status',m.delivery_status,
        'attempts',(SELECT count(*) FROM fiscal_attempts WHERE job_id=j.id),
        'calls',(SELECT count(*) FROM qx_calls),
        'audit',(SELECT count(*) FROM audit_logs WHERE event_class='FISCAL_AUDIT'
            AND action IN ('submission.review-authorized','submission.reconcile')
            AND resource IN (j.id::text,m.id::text)))
        FROM fiscal_jobs j JOIN receiver_messages m ON m.id=j.receiver_message_id WHERE m.id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap()
}

fn denial(body: &Value, post: bool) {
    let error = if post {
        assert!(body.as_object().is_some_and(|m| m.len() == 1));
        &body["error"]
    } else {
        body
    };
    assert!(error["code"].is_string() && error["correlationId"].is_string());
    assert!(error.as_object().unwrap().keys().all(|k| matches!(
        k.as_str(),
        "code" | "correlationId" | "message" | "timestamp"
    )));
}

pub(super) async fn verify(db: &PgPool, base: &str, both: &App, wrong: &App) {
    let company = A.parse().unwrap();
    let scopes = ["receiver-messages:read", "receiver-messages:write"];
    let reader = app(db, TENANT, company, "TEST", &scopes[..1]).await;
    let writer = app(db, TENANT, company, "TEST", &scopes[1..]).await;
    let invoice = app(
        db,
        TENANT,
        company,
        "TEST",
        &["invoices:read", "invoices:write"],
    )
    .await;
    let revoked = app(db, TENANT, company, "TEST", &scopes).await;
    let expired = app(db, TENANT, company, "TEST", &scopes).await;
    let foreign = app(db, FOREIGN, company, "TEST", &scopes).await;
    let live = app(db, TENANT, company, "LIVE", &scopes).await;
    sqlx::query("UPDATE api_keys SET revoked_at=clock_timestamp(),status='REVOKED' WHERE id=$1")
        .bind(revoked.id)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE api_keys SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(expired.id)
        .execute(db)
        .await
        .unwrap();
    let mut violations = 0;
    let mut n = 60;
    for (review, before_post) in [(false, false), (true, false), (true, true)] {
        for (label, actor, get, post) in [
            ("read", &reader, 200, 403),
            ("write", &writer, 403, 403),
            ("FE", &invoice, 403, 403),
            ("revoked", &revoked, 401, 401),
            ("expired", &expired, 401, 401),
            ("company", wrong, 403, 403),
            ("tenant", &foreign, 403, 403),
            ("environment", &live, 403, 403),
            ("both", both, 200, 202),
        ] {
            n += 1;
            let created = expect(
                request(
                    db,
                    &writer,
                    "receiver-messages",
                    &Uuid::new_v4().to_string(),
                    &message("PARTIAL", n),
                )
                .await,
                202,
            );
            let id: Uuid = created["operationId"].as_str().unwrap().parse().unwrap();
            sqlx::query("UPDATE fiscal_jobs SET phase='QUERY',continuation='QUERY',uncertain=true,post_count=1,
                run_at=now()+interval '1 hour',result=CASE WHEN $2 THEN 'REVIEW' END,
                last_code=CASE WHEN $2 THEN 'ERROR_MAX_AGE' END WHERE receiver_message_id=$1")
                .bind(id).bind(review).execute(db).await.unwrap();
            if before_post {
                sqlx::query("UPDATE fiscal_jobs SET phase='PREPARE_MR',continuation='VALIDATE',uncertain=false,post_count=0
                    WHERE receiver_message_id=$1").bind(id).execute(db).await.unwrap();
            }
            if review {
                sqlx::query(
                    "UPDATE receiver_messages SET delivery_status='MANUAL_REVIEW' WHERE id=$1",
                )
                .bind(id)
                .execute(db)
                .await
                .unwrap();
            }
            let before = state(db, id).await;
            let route = format!("{base}/receiver-messages/{id}");
            let (status, body) = http(actor, "GET", &route, "").await;
            assert_eq!(status, get);
            if get == 200 {
                assert_eq!(body["operationId"], created["operationId"]);
                assert_eq!(body["deliveryStatus"], before["status"]);
            } else {
                denial(&body, false)
            }
            assert!(state(db, id).await == before);
            let mut requester = App {
                id: actor.id,
                headers: actor.headers.clone(),
            };
            requester
                .headers
                .insert("x-review-reason", "PROVIDER_RECOVERED".parse().unwrap());
            let previous_success=count(db,"SELECT count(*) FROM audit_logs WHERE event_class='SECURITY' AND status_code BETWEEN 200 AND 299").await;
            let (actual, reply) = http(
                &requester,
                "POST",
                &format!("{route}/submission/reconcile"),
                "{}",
            )
            .await;
            let after = state(db, id).await;
            let grant = after["cursor"]["review_grants"].as_i64().unwrap();
            let audit = after["audit"].as_i64().unwrap();
            let unchanged = after["cursor"] == before["cursor"];
            println!(
                "VA review={review} before_post={before_post} {label}: GET {status}, POST {actual}, projection={}, unchanged={unchanged}, grants={grant}, success={audit}",
                reply.get("deliveryStatus").is_some()
            );
            assert_eq!(before["calls"], after["calls"]);
            assert_eq!(before["attempts"], after["attempts"]);
            assert_eq!(before["cursor"]["run_at"], after["cursor"]["run_at"]);
            if actual != post {
                violations += 1;
                continue;
            }
            if post == 202 {
                assert_eq!(reply["operationId"], created["operationId"]);
                assert_eq!(reply["deliveryStatus"], after["status"]);
                assert_eq!(grant, i64::from(review));
                assert_eq!(audit, 1 + grant);
                assert_eq!(unchanged, !review);
                if before_post {
                    assert_eq!(after["cursor"]["phase"], "PREPARE_MR");
                    assert_eq!(after["cursor"]["continuation"], "VALIDATE");
                    assert_eq!(after["status"], "QUEUED");
                } else if review {
                    assert_eq!(after["cursor"]["continuation"], "QUERY");
                    assert_eq!(after["status"], "RECONCILING");
                }
            } else {
                denial(&reply, true);
                if label == "write" {
                    assert_eq!(reply["error"]["code"], "INSUFFICIENT_SCOPE")
                }
                assert!(before == after);
                assert_eq!(count(db,"SELECT count(*) FROM audit_logs WHERE event_class='SECURITY' AND status_code BETWEEN 200 AND 299").await,previous_success);
            }
        }
    }
    assert_eq!(violations, 0, "MR reconciliation permission violations");
}
