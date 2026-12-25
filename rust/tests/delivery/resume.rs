mod deadlines;
use super::*;

fn reason(actor: &App, value: &'static str) -> App {
    let mut app = App {
        id: actor.id,
        headers: actor.headers.clone(),
    };
    app.headers
        .insert("x-review-reason", value.parse().unwrap());
    app
}

async fn state(db: &PgPool, id: Uuid) -> Value {
    sqlx::query_scalar("SELECT jsonb_build_object(
        'cursor',to_jsonb(j),'status',w.status,'identity',jsonb_build_array(w.document_id,w.company_id,w.environment,w.kind,w.clave,w.sequence),
        'attempts',(SELECT count(*) FROM fiscal_attempts WHERE job_id=j.id),
        'calls',(SELECT count(*) FROM qx_calls WHERE job=j.id),
        'posts',(SELECT count(*) FROM qx_calls WHERE job=j.id AND phase='POST'),
        'reviews',(SELECT count(*) FROM audit_logs WHERE resource=j.id::text AND action='submission.review-required'),
        'grants',(SELECT count(*) FROM audit_logs WHERE resource=j.id::text AND action='submission.review-authorized'))
        FROM fiscal_work w JOIN fiscal_jobs j ON j.id=w.id WHERE w.document_id=$1")
        .bind(id).fetch_one(db).await.unwrap()
}

async fn work(db: &PgPool, id: Uuid, target: &str) -> Value {
    let mut worker = child(false, true);
    until(db, &format!("document_id='{id}' AND {target}")).await;
    worker.kill().await.unwrap();
    completed(db, id).await
}

async fn completed(db: &PgPool, id: Uuid) -> Value {
    let after = state(db, id).await;
    assert_eq!(after["cursor"]["lease_version"], after["attempts"]);
    let complete:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT FROM fiscal_attempts a JOIN fiscal_work w ON w.id=a.job_id
        WHERE w.document_id=$1 AND (a.finished_at IS NULL OR a.lease_version<>a.attempt OR a.attempt<1 OR a.attempt>w.lease_version))")
        .bind(id).fetch_one(db).await.unwrap();
    assert!(complete);
    after
}

async fn confirm(
    db: &PgPool,
    id: Uuid,
    before: &Value,
    requester: &App,
    phase: &str,
    next: &str,
) -> Value {
    let after = state(db, id).await;
    assert_eq!(after["identity"], before["identity"]);
    assert_eq!(after["attempts"], before["attempts"]);
    assert_eq!(after["calls"], before["calls"]);
    assert_eq!(after["cursor"]["phase"], phase);
    assert_eq!(after["cursor"]["continuation"], next);
    for key in [
        "id",
        "correlation_id",
        "policy",
        "created_at",
        "post_count",
        "query_count",
        "lease_version",
        "import_posts",
        "import_queries",
    ] {
        assert_eq!(after["cursor"][key], before["cursor"][key]);
    }
    let n = before["grants"].as_i64().unwrap() + 1;
    assert_eq!(after["cursor"]["review_grants"], n);
    assert_eq!(after["grants"], n);
    let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id
        JOIN audit_logs a ON a.resource=j.id::text AND a.action='submission.review-authorized'
        WHERE w.document_id=$1 AND a.api_key_id=$2 AND a.metadata->>'operation'=$1::uuid::text
        AND a.metadata->>'reason'='PROVIDER_RECOVERED' AND (a.metadata->>'grant')::int=j.review_grants
        AND a.metadata->>'phase'=j.phase AND a.metadata->>'continuation'=j.continuation
        AND a.metadata->'limits'=j.review_limits AND (a.metadata->>'until')::timestamptz=j.review_until
        AND j.review_until=j.run_at+make_interval(secs=>greatest((j.policy->>'AGE')::int,2*(j.policy->>'LEASE')::int)))")
        .bind(id).bind(requester.id).fetch_one(db).await.unwrap();
    assert!(valid);
    after
}

async fn grant(db: &PgPool, id: Uuid, route: &str, requester: &App, next: &str) -> Value {
    let before = state(db, id).await;
    assert_eq!(before["cursor"]["result"], "REVIEW");
    expect(http(requester, "POST", route, "{}").await, 202);
    confirm(db, id, &before, requester, "TOKEN", next).await
}

async fn sale_review(
    db: &PgPool,
    base: &str,
    actor: &App,
    sale: &Value,
    key: &str,
) -> (Uuid, String) {
    let doc = prepare(db, actor, sale, key).await;
    let path = format!("{base}/invoices/{doc}");
    expect(
        http(actor, "POST", &format!("{path}/submit"), "{}").await,
        202,
    );
    let id = doc.parse().unwrap();
    // Quota tests require an actual provider attempt before review. A short
    // age there could expire between TOKEN and the first VALIDATE claim.
    // For the future POST, expire after validation but before Retry-After (10s).
    let age = match key {
        "ve-token" | "ve-validate" => 86400,
        "ve-future" => 6,
        _ => 2,
    };
    let configured = sqlx::query("UPDATE fiscal_jobs j SET policy=j.policy||jsonb_build_object('TOKEN',1,'VALIDATE',1,'AGE',$3::int),
        created_at=CASE WHEN $2 THEN now()-interval '20 seconds' ELSE j.created_at END
        FROM fiscal_work w WHERE j.id=w.id AND w.document_id=$1 AND j.lease_version=0
        AND j.review_grants=0 AND j.review_until IS NULL")
        .bind(id)
        .bind(matches!(key, "ve-revoke" | "ve-ambiguous"))
        .bind(age)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(configured.rows_affected(), 1);
    let before = work(db, id, "result='REVIEW'").await;
    deadlines::evidence(db, id, key).await;
    assert_eq!(before["posts"], 0);
    assert_eq!(before["reviews"], 1);
    assert_eq!(before["status"], "MANUAL_REVIEW_REQUIRED");
    (id, format!("{path}/submission/reconcile"))
}

async fn sales(db: &PgPool, base: &str, actor: &App, requester: &App, sale: &Value) {
    for (key, kind) in [
        ("ve-token", "TOKEN"),
        ("ve-validate", "VALIDATE"),
        ("ve-future", "POST"),
    ] {
        let (id, route) = sale_review(db, base, actor, sale, key).await;
        let initial = state(db, id).await;
        assert_eq!(initial["cursor"]["phase"], kind);
        if kind != "POST" {
            let used = if kind == "TOKEN" { 1 } else { 2 };
            assert_eq!(initial["cursor"]["last_code"], "ERROR_LIMIT");
            assert_eq!(initial["attempts"], used);
            assert_eq!(initial["calls"], used);
        }
        let next = if kind == "POST" { "POST" } else { "VALIDATE" };
        let approved = grant(db, id, &route, requester, next).await;
        assert_eq!(approved["cursor"]["review_limits"]["TOKEN"], 2);
        if kind == "VALIDATE" {
            assert_eq!(approved["cursor"]["review_limits"][kind], 2);
        }
        if kind == "POST" {
            assert_eq!(initial["cursor"]["last_code"], "ERROR_MAX_AGE");
            assert_eq!(approved["cursor"]["run_at"], initial["cursor"]["run_at"]);
        }
        let done = work(db, id, "result='ACCEPTED'").await;
        assert_eq!(done["identity"], initial["identity"]);
        assert_eq!(done["posts"], 1);
        assert_eq!(done["grants"], 1);
        assert_eq!(http(requester, "POST", &route, "{}").await.0, 409);
        assert!(state(db, id).await == done);
        if kind == "POST" {
            let timely:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM fiscal_work w JOIN fiscal_attempts a ON a.job_id=w.id
              JOIN fiscal_attempts b ON b.job_id=w.id AND b.attempt=a.attempt+1 JOIN qx_calls q ON q.job=w.id AND q.lease=b.lease_version
              JOIN audit_logs l ON l.resource=w.id::text AND l.action='submission.review-authorized'
              WHERE w.document_id=$1 AND a.phase='VALIDATE' AND b.phase='TOKEN' AND b.started_at>=a.next_at
                 AND q.received>=a.next_at AND a.next_at>l.created_at AND a.next_at-a.finished_at>interval '9.95 seconds')")
                .bind(id).fetch_one(db).await.unwrap();
            assert!(timely);
        }
        println!(
            "VE {key} limits={} attempts={} calls={} POST=1, terminal retained",
            approved["cursor"]["review_limits"], done["attempts"], done["calls"]
        );
    }
    let (id, route) = sale_review(db, base, actor, sale, "ve-persist").await;
    grant(db, id, &route, requester, "VALIDATE").await;
    let repeated = work(db, id, "result='REVIEW' AND last_code='ERROR_LIMIT'").await;
    assert_eq!(repeated["attempts"], 2);
    assert_eq!(repeated["posts"], 0);
    assert_eq!(repeated["reviews"], 2);
    grant(db, id, &route, requester, "VALIDATE").await;
    let expired = work(
        db,
        id,
        "result='REVIEW' AND last_code='ERROR_MAX_AGE' AND run_at>clock_timestamp()",
    )
    .await;
    assert_eq!(expired["calls"], 3);
    assert_eq!(expired["reviews"], 3);
    assert_eq!(expired["grants"], 2);
    assert_eq!(expired["cursor"]["review_limits"]["TOKEN"], 3);
    println!("VE persistent: 3 TOKEN, 2 grants, 3 reviews including age renewal, 0 POST");

    // Conflicting evidence: the POST counter is zero and the cursor still
    // points at validation, but the durable history includes a lost POST.
    let (id, route) = sale_review(db, base, actor, sale, "ve-ambiguous").await;
    sqlx::query("WITH bumped AS (UPDATE fiscal_jobs j SET lease_version=1 FROM fiscal_work w
         WHERE j.id=w.id AND w.document_id=$1 AND j.post_count=0 AND j.lease_version=0 RETURNING j.id)
         INSERT INTO fiscal_attempts(job_id,attempt,owner_id,lease_version,phase,phase_attempt,result,finished_at)
         SELECT id,1,gen_random_uuid(),1,'POST',1,'ERROR_LEASE_EXPIRED',clock_timestamp() FROM bumped")
         .bind(id).execute(db).await.unwrap();
    grant(db, id, &route, requester, "QUERY").await;
    let checked = work(db, id, "result='ACCEPTED'").await;
    assert_eq!(checked["posts"], 0);
    assert_eq!(checked["calls"], 2);
    assert_eq!(checked["cursor"]["query_count"], 1);
    println!("VE ambiguous history with zero counter: TOKEN then QUERY, no POST");

    let (id, route) = sale_review(db, base, actor, sale, "ve-revoke").await;
    let reviewer = app(
        db,
        TENANT,
        A.parse().unwrap(),
        "TEST",
        &["invoices:write", "invoices:read"],
    )
    .await;
    grant(
        db,
        id,
        &route,
        &reason(&reviewer, "PROVIDER_RECOVERED"),
        "VALIDATE",
    )
    .await;
    sqlx::query("UPDATE api_keys SET status='REVOKED',revoked_at=now() WHERE id=$1")
        .bind(reviewer.id)
        .execute(db)
        .await
        .unwrap();
    let denied = work(db, id, "result='REVIEW' AND last_code='ERROR_LOCAL_CHECK'").await;
    assert_eq!(denied["calls"], 0);
    assert_eq!(denied["reviews"], 2);
    assert_eq!(denied["grants"], 1);
    println!("VE revoked after grant: 0 calls, new review");
}

pub(super) async fn verify(db: &PgPool, base: &str, actor: &App, sale: &Value) {
    let mut api = child(true, true);
    let writer = app(
        db,
        TENANT,
        A.parse().unwrap(),
        "TEST",
        &["receiver-messages:write"],
    )
    .await;
    let expired = deadlines::expire(db, base, &writer, actor, sale).await;
    let messages = format!("{base}/receiver-messages");
    let created = expect(
        request(
            db,
            &writer,
            "receiver-messages",
            &Uuid::new_v4().to_string(),
            &message("ACCEPT", 1),
        )
        .await,
        202,
    );
    let id: Uuid = created["operationId"].as_str().unwrap().parse().unwrap();
    assert_ne!(id, expired);
    // This path measures QUERY exhaustion, not the short lab lease.
    // Use the standard lease for local signing, pinned before first claim.
    let configured=sqlx::query("UPDATE fiscal_jobs SET created_at=now()-interval '1 day 20 seconds',run_at=now()-interval '1 second',
        policy=policy||jsonb_build_object('AGE',86400,'LEASE',30,'QUERY',2) WHERE receiver_message_id=$1
        AND lease_version=0 AND review_grants=0 AND review_until IS NULL")
        .bind(id).execute(db).await.unwrap();
    assert_eq!(configured.rows_affected(), 1);
    deadlines::evidence(db, id, "A2 initial").await;
    let alerts = count(db, "SELECT alerts FROM fiscal_queue_metrics").await;
    let mut worker = child(false, true);
    until(db,&format!("document_id='{id}' AND result='REVIEW' AND phase='PREPARE_MR' AND last_code='ERROR_MAX_AGE'")).await;
    worker.kill().await.unwrap();
    let path = format!("{messages}/{id}");
    let route = format!("{path}/submission/reconcile");
    let before = state(db, id).await;
    assert_eq!(before["attempts"], 0);
    assert_eq!(before["calls"], 0);
    assert_eq!(before["status"], "MANUAL_REVIEW");
    assert_eq!(before["cursor"]["policy"]["AGE"], 86400);
    assert_eq!(before["cursor"]["policy"]["LEASE"], 30);
    assert_eq!(before["cursor"]["policy"]["QUERY"], 2);
    assert_eq!(before["reviews"], 1);
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts + 1
    );
    deadlines::evidence(db, id, "A2 initial review").await;
    assert_eq!(http(&writer, "GET", &path, "").await.0, 403);
    assert_eq!(
        http(&reason(&writer, "VERIFY_RECEIPT"), "POST", &route, "{}")
            .await
            .0,
        403
    );
    assert_eq!(
        expect(http(actor, "GET", &path, "").await, 200)["deliveryStatus"],
        "MANUAL_REVIEW"
    );
    let no_reason = http(actor, "POST", &route, "{}").await.0;
    let invalid = http(&reason(actor, "INVALID"), "POST", &route, "{}")
        .await
        .0;
    assert!(state(db, id).await == before);
    let requester = reason(actor, "PROVIDER_RECOVERED");
    let (a, b) = tokio::join!(
        http(&requester, "POST", &route, "{}"),
        http(&requester, "POST", &route, "{}")
    );
    let after = state(db, id).await;
    println!(
        "VE V4-1 missing={no_reason} invalid={invalid} concurrent={}/{} grants={} status={}",
        a.0, b.0, after["grants"], after["status"]
    );
    assert_eq!((no_reason, invalid, a.0, b.0), (400, 400, 202, 202));
    assert_eq!(after["grants"], 1);
    assert_eq!(after["cursor"]["review_grants"], 1);
    assert_eq!(after["cursor"]["phase"], "PREPARE_MR");
    assert_eq!(after["status"], "QUEUED");
    assert_eq!(after["identity"], before["identity"]);
    confirm(db, id, &before, &requester, "PREPARE_MR", "VALIDATE").await;
    deadlines::evidence(db, id, "A2 first grant").await;
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts
    );
    let unknown = deadlines::quota(db, id, true).await;
    assert_eq!(
        unknown["cursor"]["review_until"],
        after["cursor"]["review_until"]
    );
    assert_eq!(unknown["reviews"], 2);
    assert_eq!(unknown["attempts"], 6);
    assert_eq!(unknown["calls"], 5);
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts + 1
    );
    assert_eq!(unknown["posts"], 1);
    assert_eq!(unknown["cursor"]["uncertain"], true);
    assert_eq!(unknown["identity"], before["identity"]);
    let second = grant(db, id, &route, &requester, "QUERY").await;
    assert_eq!(second["cursor"]["review_limits"]["QUERY"], 3);
    deadlines::evidence(db, id, "A2 second grant").await;
    let done = deadlines::quota(db, id, false).await;
    assert_eq!(
        done["cursor"]["review_until"],
        second["cursor"]["review_until"]
    );
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts
    );
    assert_eq!(done["identity"], before["identity"]);
    assert_eq!(done["posts"], 1);
    assert_eq!(done["grants"], 2);
    assert_eq!(done["reviews"], 2);
    assert_eq!(done["cursor"]["query_count"], 3);
    assert_eq!(done["attempts"], 8);
    assert_eq!(done["calls"], 7);
    let final_state = expect(http(actor, "GET", &path, "").await, 200);
    for key in ["operationId", "invoiceKey", "receiverSequence", "decision"] {
        assert_eq!(final_state[key], created[key]);
    }
    assert_eq!(final_state["deliveryStatus"], "FINISHED");
    assert_eq!(final_state["haciendaStatus"], "ACCEPTED");
    assert_eq!(final_state["artifacts"].as_array().unwrap().len(), 2);
    assert_eq!(http(&requester, "POST", &route, "{}").await.0, 409);
    assert!(state(db, id).await == done);
    println!(
        "VE MR prepared after age, 1 POST 503, two 404, second grant query-only, accepted, 8 attempts"
    );

    for (key, next, goal) in [
        ("vc-limit", "POST", "ACCEPTED"),
        ("vc-reserved", "QUERY", "REVIEW"),
        ("vc-partial", "QUERY", "REVIEW"),
        ("vb-history", "QUERY", "ACCEPTED"),
    ] {
        let doc: Uuid =
            sqlx::query_scalar("SELECT id FROM fiscal_documents WHERE idempotency_key=$1")
                .bind(key)
                .fetch_one(db)
                .await
                .unwrap();
        let route = format!("{base}/invoices/{doc}/submission/reconcile");
        let old = state(db, doc).await;
        let plan = grant(db, doc, &route, &requester, next).await;
        assert_eq!(
            plan["cursor"]["review_limits"][next],
            if key == "vb-history" { 4 } else { 3 }
        );
        let done = work(db, doc, &format!("result='{goal}'")).await;
        assert_eq!(done["identity"], old["identity"]);
        assert_eq!(done["posts"], if key == "vc-limit" { 1 } else { 0 });
        assert_eq!(done["grants"], 1);
        assert_eq!(done["cursor"]["post_count"], 1);
        println!(
            "VE {key} next={next} limits={} posts={} result={goal}",
            plan["cursor"]["review_limits"], done["posts"]
        );
    }
    sales(db, base, actor, &requester, sale).await;
    api.kill().await.unwrap();
}
