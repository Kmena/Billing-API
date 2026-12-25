use super::*;
use billing_read::emission::delivery::policy;

async fn synthetic(db: &PgPool, actor: &App, n: u32, due: bool, aged: bool) -> Uuid {
    let created = expect(
        request(
            db,
            actor,
            "receiver-messages",
            &Uuid::new_v4().to_string(),
            &message("ACCEPT", n),
        )
        .await,
        202,
    );
    let id: Uuid = created["operationId"].as_str().unwrap().parse().unwrap();
    sqlx::query(
        "UPDATE fiscal_jobs SET phase='QUERY',continuation='QUERY',uncertain=true,post_count=1,
        run_at=now()+CASE WHEN $2 THEN interval '-1 second' ELSE interval '1 hour' END,
        created_at=now()-interval '20 seconds',policy=jsonb_set(policy,'{AGE}',to_jsonb($3::int))
        WHERE receiver_message_id=$1",
    )
    .bind(id)
    .bind(due)
    .bind(if aged { 1 } else { 86400 })
    .execute(db)
    .await
    .unwrap();
    id
}
async fn state(db: &PgPool, id: Uuid) -> Value {
    sqlx::query_scalar("SELECT jsonb_build_object('status',status,'result',result,'code',last_code,
        'due',run_at::text,'future',run_at>clock_timestamp(),'grants',review_grants,
        'attempts',(SELECT count(*) FROM fiscal_attempts WHERE job_id=w.id),
        'calls',(SELECT count(*) FROM qx_calls WHERE job=w.id),
        'reviews',(SELECT count(*) FROM audit_logs WHERE resource=w.id::text AND action='submission.review-required'))
        FROM fiscal_work w WHERE document_id=$1").bind(id).fetch_one(db).await.unwrap()
}
async fn rate_limited(db: &PgPool, base: &str, actor: &App, reviewer: &App, sale: &Value) {
    let doc = prepare(db, actor, sale, "vd-throttle").await;
    let id = doc.parse().unwrap();
    let path = format!("{base}/invoices/{doc}");
    let created = expect(
        http(actor, "POST", &format!("{path}/submit"), "{}").await,
        202,
    );
    let alerts = count(db, "SELECT alerts FROM fiscal_queue_metrics").await;
    let mut worker = child(false, true);
    until(
        db,
        &format!("document_id='{id}' AND last_code='ERROR_RATE_LIMIT' AND result IS NULL"),
    )
    .await;
    worker.kill().await.unwrap();
    let paused = state(db, id).await;
    assert_eq!(paused["attempts"], 4);
    assert_eq!(paused["calls"], 4);
    assert_eq!(paused["future"], true);
    let mut first = child(false, true);
    let mut second = child(false, true);
    until(db, &format!("document_id='{id}' AND result='REVIEW'")).await;
    let review = state(db, id).await;
    assert_eq!(review["status"], "MANUAL_REVIEW_REQUIRED");
    assert_eq!(review["code"], "ERROR_MAX_AGE");
    assert_eq!(review["reviews"], 1);
    assert_eq!(review["attempts"], paused["attempts"]);
    assert_eq!(review["calls"], paused["calls"]);
    assert_eq!(review["due"], paused["due"]);
    assert_eq!(review["future"], true);
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts + 1
    );
    let read = expect(
        http(actor, "GET", &format!("{path}/submission"), "").await,
        200,
    );
    assert_eq!(read["status"], review["status"]);
    assert_eq!(read["lastNormalizedErrorCode"], "ERROR_MAX_AGE");
    assert!(read["nextAttemptAt"].is_string());
    let callback = json!({"clave":created["clave"],"ind-estado":"rechazado"}).to_string();
    let reconcile = format!("{path}/submission/reconcile");
    let (a, b, hint) = tokio::join!(
        http(reviewer, "POST", &reconcile, "{}"),
        http(reviewer, "POST", &reconcile, "{}"),
        http(actor, "POST", "/api/v1/hacienda/callback", &callback)
    );
    for answer in [a, b] {
        assert_eq!(expect(answer, 202)["nextAttemptAt"], read["nextAttemptAt"]);
    }
    expect(hint, 200);
    let granted = state(db, id).await;
    assert_eq!(granted["grants"], 1);
    assert_eq!(granted["due"], paused["due"]);
    assert_eq!(granted["future"], true);
    assert_eq!(granted["calls"], 4);
    assert_eq!(granted["attempts"], 4);
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts
    );
    until(db, &format!("document_id='{id}' AND result='ACCEPTED'")).await;
    first.kill().await.unwrap();
    second.kill().await.unwrap();
    let timing: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object(
        'limit',a.finished_at,'minimum',a.next_at,'review',r.created_at,'grant',g.created_at,
        'first',q.received,'phase',q.phase)
        FROM fiscal_work w JOIN fiscal_attempts a ON a.job_id=w.id AND a.http_status=429
        JOIN fiscal_attempts b ON b.job_id=w.id AND b.lease_version=a.lease_version+1
        JOIN qx_calls q ON q.job=b.job_id AND q.lease=b.lease_version
        JOIN audit_logs r ON r.resource=w.id::text AND r.action='submission.review-required'
        JOIN audit_logs g ON g.resource=w.id::text AND g.action='submission.review-authorized'
        WHERE w.document_id=$1 AND w.post_count=1 AND w.review_grants=1
          AND a.next_at-a.finished_at>interval '9.95 seconds' AND b.started_at>=a.next_at
          AND q.received>=a.next_at AND q.phase='TOKEN'
          AND r.created_at<a.next_at AND g.created_at<a.next_at",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap();
    let done = state(db, id).await;
    assert_eq!(done["reviews"], 1);
    assert_eq!(done["attempts"], 6);
    assert_eq!(done["calls"], 6);
    println!(
        "VD AGE=4 Retry-After=10 {timing}, 4 calls until the deadline, 1 grant then TOKEN and QUERY"
    );
}

pub(super) async fn verify(db: &PgPool, base: &str, actor: &App, sale: &Value) {
    let mut api = command(true, true)
        .env("BILLING_QUEUE_AGE", "4")
        .spawn()
        .unwrap();
    let mut reviewer = App {
        id: actor.id,
        headers: actor.headers.clone(),
    };
    reviewer
        .headers
        .insert("x-review-reason", "PROVIDER_RECOVERED".parse().unwrap());
    rate_limited(db, base, actor, &reviewer, sale).await;
    let mut snapshot = policy().unwrap();
    snapshot["AGE"] = json!(1);
    let doc = prepare(db, actor, sale, "vd-adopt").await;
    control(db,json!({"action":"legacy","actor":actor.id.to_string(),"orders":[{"scenario":"vd-adopt","policy":snapshot,"doc":doc}]})).await;
    let adopted: Uuid = doc.parse().unwrap();
    let future = synthetic(db, actor, 41, false, true).await;
    let due = synthetic(db, actor, 42, true, true).await;
    let young = synthetic(db, actor, 43, false, false).await;
    let leased = synthetic(db, actor, 44, false, true).await;
    let terminal = synthetic(db, actor, 45, false, true).await;
    sqlx::query("UPDATE receiver_messages SET delivery_status='FINISHED' WHERE id=$1")
        .bind(terminal)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("WITH held AS (
        UPDATE fiscal_jobs SET owner_id=gen_random_uuid(),lease_until=now()+interval '1 hour',lease_version=1,query_count=1
        WHERE receiver_message_id=$1 RETURNING id,owner_id)
        INSERT INTO fiscal_attempts(job_id,owner_id,attempt,lease_version,phase,phase_attempt)
        SELECT id,owner_id,1,1,'QUERY',1 FROM held")
        .bind(leased).execute(db).await.unwrap();
    let busy = state(db, leased).await;
    let old_date = state(db, future).await["due"].clone();
    let previous = state(db, young).await;
    let transferred = state(db, adopted).await;
    let mut first = child(false, true);
    let mut second = child(false, true);
    until(db, &format!("document_id='{due}' AND result='REVIEW'")).await;
    // The due item can finish before the workers have seen every future
    // deadline. Require their committed states while the other lease is held.
    until(
        db,
        &format!("document_id='{terminal}' AND result='TERMINAL'"),
    )
    .await;
    for id in [adopted, future] {
        until(
            db,
            &format!("document_id='{id}' AND result='REVIEW' AND run_at>clock_timestamp()"),
        )
        .await;
    }
    assert_eq!(state(db, leased).await, busy);
    let completed = state(db, terminal).await;
    assert_eq!(completed["status"], "FINISHED");
    assert_eq!(completed["result"], "TERMINAL");
    assert_eq!(completed["attempts"], 0);
    assert_eq!(completed["reviews"], 0);
    sqlx::query(
        "UPDATE fiscal_jobs SET lease_until=now()-interval '1 second' WHERE receiver_message_id=$1",
    )
    .bind(leased)
    .execute(db)
    .await
    .unwrap();
    until(db, &format!("document_id='{leased}' AND result='REVIEW'")).await;
    let expired = state(db, leased).await;
    assert_eq!(expired["due"], busy["due"]);
    assert_eq!(expired["code"], "ERROR_MAX_AGE");
    assert_eq!(expired["reviews"], 1);
    assert_eq!(expired["attempts"], 1);
    assert_eq!(expired["calls"], 0);
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_attempts a JOIN fiscal_work w ON a.job_id=w.id
        WHERE w.receiver_message_id IS NOT NULL AND w.last_code='ERROR_MAX_AGE' AND a.result='ERROR_LEASE_EXPIRED'").await,1);
    println!("VD local review while issuer busy, terminal untouched, expired lease closed once");
    first.kill().await.unwrap();
    second.kill().await.unwrap();
    let mut reviews = 0;
    for (label, id) in [("V4-2", future), ("V4-3", due), ("young", young)] {
        let route = format!("{base}/receiver-messages/{id}");
        let before = state(db, id).await;
        let status = expect(http(actor, "GET", &route, "").await, 200);
        assert_eq!(status["deliveryStatus"], before["status"]);
        let reply = expect(
            http(
                &reviewer,
                "POST",
                &format!("{route}/submission/reconcile"),
                "{}",
            )
            .await,
            202,
        );
        let after = state(db, id).await;
        assert_eq!(reply["deliveryStatus"], after["status"]);
        println!("VD {label} before={before} after={after}");
        if id == young {
            assert_eq!(before, previous);
            assert_eq!(after, before);
        } else if before["status"] == "MANUAL_REVIEW" && before["result"] == "REVIEW" {
            reviews += 1;
            assert_eq!(before["code"], "ERROR_MAX_AGE");
            assert_eq!(before["reviews"], 1);
            assert_eq!(before["attempts"], 0);
            assert_eq!(before["calls"], 0);
            assert_eq!(after["grants"], 1);
            assert_eq!(after["status"], "RECONCILING");
            if id == future {
                assert_eq!(before["due"], old_date);
                assert_eq!(after["due"], old_date)
            }
        }
    }
    let after = state(db, adopted).await;
    println!("VD adopted {after}");
    assert_eq!(reviews, 2, "VD both V4 age limits require review");
    assert_eq!(after["due"], transferred["due"]);
    assert_eq!(after["status"], "MANUAL_REVIEW_REQUIRED");
    assert_eq!(after["reviews"], 1);
    assert_eq!(after["calls"], 0);
    assert_eq!(after["attempts"], 0);
    api.kill().await.unwrap();
}
