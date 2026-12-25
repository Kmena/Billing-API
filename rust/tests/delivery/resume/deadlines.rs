//! Distinct orders exercise expiry and quota. All timing assertions use
//! PostgreSQL. Schedulers do not need to finish a signature within 8 s.
use super::*;

pub(super) async fn evidence(db: &PgPool, id: Uuid, label: &str) {
    // No document identifiers, XML, credential references or payloads.
    let facts:Value=sqlx::query_scalar("SELECT jsonb_build_object(
        'clock',clock_timestamp(),'created',j.created_at,'run_at',j.run_at,'until',j.review_until,
        'resolved',j.resolved_at,'policy',j.policy,'limits',j.review_limits,'phase',j.phase,
        'result',j.result,'code',j.last_code,'status',w.status,
        'events',(SELECT jsonb_agg(jsonb_build_array(a.action,a.created_at,a.metadata->>'code') ORDER BY a.created_at)
            FROM audit_logs a WHERE a.resource=j.id::text AND a.action IN ('submission.review-required','submission.review-authorized')),
        'alerts',(SELECT alerts FROM fiscal_queue_metrics WHERE company_id=w.company_id AND environment=w.environment),
        'attempts',(SELECT count(*) FROM fiscal_attempts WHERE job_id=j.id),
        'calls',(SELECT count(*) FROM qx_calls WHERE job=j.id))
        FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id WHERE w.document_id=$1")
        .bind(id).fetch_one(db).await.unwrap();
    println!("V7 {label} {facts}");
}

async fn wait_for_expiration(db: &PgPool, id: Uuid) {
    // The job is not consumed while waiting. This is a clock observation,
    // never a write to run_at, review_until or the original history.
    tokio::time::timeout(Duration::from_secs(35), async {
        loop {
            let elapsed: bool = sqlx::query_scalar(
                "SELECT j.review_until<=clock_timestamp()
                FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id WHERE w.document_id=$1",
            )
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap();
            if elapsed {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("V7 PostgreSQL clock did not reach the fixed deadline");
}

pub(super) async fn expire(
    db: &PgPool,
    base: &str,
    writer: &App,
    actor: &App,
    sale: &Value,
) -> Uuid {
    let requester = reason(actor, "PROVIDER_RECOVERED");
    let messages = format!("{base}/receiver-messages");
    let mr = expect(
        request(
            db,
            writer,
            "receiver-messages",
            &Uuid::new_v4().to_string(),
            &message("ACCEPT", 2),
        )
        .await,
        202,
    );
    let message_id: Uuid = mr["operationId"].as_str().unwrap().parse().unwrap();
    let doc = prepare(db, actor, sale, "ve-expiry").await;
    let invoice_id: Uuid = doc.parse().unwrap();
    let invoice = format!("{base}/invoices/{doc}");
    expect(
        http(actor, "POST", &format!("{invoice}/submit"), "{}").await,
        202,
    );
    let cases = [
        (
            message_id,
            format!("{messages}/{message_id}/submission/reconcile"),
            "PREPARE_MR",
            "A1 MR",
        ),
        (
            invoice_id,
            format!("{invoice}/submission/reconcile"),
            "TOKEN",
            "A1 future FE",
        ),
    ];
    // Only the source fixtures, before either order has ever been claimed.
    let changed=sqlx::query("UPDATE fiscal_jobs j SET created_at=now()-interval '20 seconds',
        run_at=now()+CASE WHEN w.document_id=$2 THEN interval '15 seconds' ELSE interval '-1 second' END,
        policy=j.policy||jsonb_build_object('AGE',1,'LEASE',4,'QUERY',2)
        FROM fiscal_work w WHERE j.id=w.id AND w.document_id IN ($1,$2)
        AND j.lease_version=0 AND j.review_grants=0 AND j.review_until IS NULL")
        .bind(message_id).bind(invoice_id).execute(db).await.unwrap();
    assert_eq!(changed.rows_affected(), 2);
    let alerts = count(db, "SELECT alerts FROM fiscal_queue_metrics").await;
    let mr_due = state(db, message_id).await["cursor"]["run_at"].clone();
    let fe_due = state(db, invoice_id).await["cursor"]["run_at"].clone();
    for (id, _, _, label) in &cases {
        evidence(db, *id, &format!("{label} initial")).await;
    }
    let mut worker = child(false, true);
    for (id, _, _, _) in &cases {
        until(
            db,
            &format!("document_id='{id}' AND result='REVIEW' AND last_code='ERROR_MAX_AGE'"),
        )
        .await;
    }
    worker.kill().await.unwrap();
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts + 2
    );
    let mut granted = Vec::new();
    for (id, route, phase, label) in &cases {
        let before = state(db, *id).await;
        assert_eq!(before["reviews"], 1);
        assert_eq!(before["attempts"], 0);
        assert_eq!(before["calls"], 0);
        assert_eq!(
            &before["cursor"]["run_at"],
            if *id == invoice_id { &fe_due } else { &mr_due }
        );
        expect(http(&requester, "POST", route, "{}").await, 202);
        let active = confirm(db, *id, &before, &requester, phase, "VALIDATE").await;
        assert_eq!(active["cursor"]["policy"]["AGE"], 1);
        assert_eq!(active["cursor"]["policy"]["LEASE"], 4);
        if *id == invoice_id {
            assert_eq!(active["cursor"]["run_at"], fe_due);
        }
        let valid:bool=sqlx::query_scalar("SELECT j.review_until-j.run_at=interval '8 seconds'
            AND j.review_until>clock_timestamp() AND j.review_grants=1
            AND CASE WHEN w.document_id=$2 THEN j.run_at>clock_timestamp() ELSE j.run_at>=a.created_at END
            FROM fiscal_jobs j JOIN fiscal_work w ON j.id=w.id
            JOIN audit_logs a ON a.resource=j.id::text AND a.action='submission.review-authorized'
            WHERE w.document_id=$1").bind(id).bind(invoice_id).fetch_one(db).await.unwrap();
        assert!(valid);
        evidence(db, *id, &format!("{label} granted")).await;
        granted.push(active);
    }
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts
    );
    for ((id, _, _, label), active) in cases.iter().zip(&granted) {
        wait_for_expiration(db, *id).await;
        assert!(state(db, *id).await == *active);
        evidence(db, *id, &format!("{label} elapsed, consumer stopped")).await;
    }
    let mut worker = child(false, true);
    for (id, _, _, _) in &cases {
        until(
            db,
            &format!("document_id='{id}' AND result='REVIEW' AND last_code='ERROR_MAX_AGE'"),
        )
        .await;
    }
    worker.kill().await.unwrap();
    for ((id, _, _, label), active) in cases.iter().zip(&granted) {
        let after = state(db, *id).await;
        for k in ["attempts", "calls", "posts", "identity", "grants"] {
            assert_eq!(active[k], after[k]);
        }
        for k in [
            "id",
            "phase",
            "continuation",
            "lease_version",
            "policy",
            "run_at",
            "review_until",
            "review_grants",
        ] {
            assert_eq!(active["cursor"][k], after["cursor"][k]);
        }
        assert_eq!(after["reviews"], 2);
        assert_eq!(after["grants"], 1);
        let events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id
            JOIN audit_logs a ON a.resource=j.id::text WHERE w.document_id=$1
            AND a.action='submission.review-required' AND a.metadata->>'code'='ERROR_MAX_AGE'
            AND a.created_at>=j.review_until AND j.resolved_at>=j.review_until",
        )
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(events, 1);
        evidence(db, *id, &format!("{label} expired")).await;
    }
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts + 2
    );
    message_id
}

// Match each persisted attempt even if the worker has already advanced.
// A fresh bounded observation starts at each transition, independent of
// the duration of all earlier scenarios.
pub(super) async fn quota(db: &PgPool, id: Uuid, first: bool) -> Value {
    let mut worker = child(false, true);
    let path = [
        ("PREPARE_MR", 1, "SIGNED", None),
        ("TOKEN", 1, "AUTHENTICATED", Some(200)),
        ("VALIDATE", 1, "VALIDATED", Some(200)),
        ("POST", 1, "ERROR_PROVIDER", Some(503)),
        ("QUERY", 1, "ERROR_NOT_FOUND", Some(404)),
        ("QUERY", 2, "ERROR_NOT_FOUND", Some(404)),
        ("TOKEN", 2, "AUTHENTICATED", Some(200)),
        ("QUERY", 3, "ACCEPTED", Some(200)),
    ];
    for i in if first { 0..6 } else { 6..8 } {
        let (phase, n, result, http) = path[i];
        let a = i + 1;
        until(db,&format!("document_id='{id}' AND EXISTS(
            SELECT FROM fiscal_attempts a WHERE a.job_id=fiscal_work.id AND a.attempt={a} AND a.finished_at IS NOT NULL)")).await;
        let row=sqlx::query("SELECT a.phase,a.phase_attempt,a.result,a.http_status,
            a.lease_version,a.started_at::text AS started,a.next_at::text AS next,
            q.received IS NOT NULL AS seen,a.finished_at<j.review_until AS in_time,
            prev.next_at<=a.started_at AS waited
            FROM fiscal_attempts a JOIN fiscal_jobs j ON j.id=a.job_id
            JOIN fiscal_work w ON w.id=a.job_id LEFT JOIN qx_calls q ON q.job=j.id AND q.lease=a.lease_version AND q.phase=a.phase
            LEFT JOIN fiscal_attempts prev ON prev.job_id=a.job_id AND prev.attempt=a.attempt-1
            WHERE w.document_id=$1 AND a.attempt=$2")
            .bind(id).bind(a as i32).fetch_one(db).await.unwrap();
        assert_eq!(row.get::<i64, _>("lease_version"), a as i64);
        assert_eq!(row.get::<&str, _>("phase"), phase);
        assert_eq!(row.get::<i32, _>("phase_attempt"), n);
        assert_eq!(row.get::<&str, _>("result"), result);
        assert_eq!(row.get::<Option<i32>, _>("http_status"), http);
        assert_eq!(row.get::<bool, _>("seen"), http.is_some());
        assert!(row.get::<bool, _>("in_time"));
        if i > 0 {
            assert!(row.get::<bool, _>("waited"));
        }
        println!(
            "V7 A2 attempt={a} {phase} #{n} {result} http={http:?} started={} next={:?}",
            row.get::<String, _>("started"),
            row.get::<Option<String>, _>("next")
        );
    }
    let expected = if first {
        "result='REVIEW' AND last_code='ERROR_LIMIT' AND query_count=2"
    } else {
        "result='ACCEPTED'"
    };
    until(db, &format!("document_id='{id}' AND {expected}")).await;
    worker.kill().await.unwrap();
    let after = completed(db, id).await;
    let timely:bool=sqlx::query_scalar("SELECT j.review_until>clock_timestamp() AND j.review_until>j.resolved_at
        AND j.review_until=(a.metadata->>'until')::timestamptz
        FROM fiscal_jobs j JOIN fiscal_work w ON w.id=j.id JOIN audit_logs a ON a.resource=j.id::text
        WHERE w.document_id=$1 AND a.action='submission.review-authorized' AND (a.metadata->>'grant')::int=j.review_grants")
        .bind(id).fetch_one(db).await.unwrap();
    assert!(timely);
    evidence(
        db,
        id,
        if first {
            "A2 quota exhausted"
        } else {
            "A2 accepted"
        },
    )
    .await;
    after
}
