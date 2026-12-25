use super::*;
use billing_read::emission::delivery::policy;

fn substitute() -> Child {
    command(false, false)
        .env("BILLING_QUEUE_AGE", "604800")
        .env("BILLING_QUEUE_CONCURRENCY", "8")
        .env("BILLING_QUEUE_QUERY", "100")
        .env("BILLING_QUEUE_POST", "5")
        .env("BILLING_QUEUE_LEASE", "30")
        .spawn()
        .unwrap()
}

pub(super) async fn verify(db: &PgPool, app: &App, sale: &Value) {
    let mut orders = vec![];
    for scenario in ["vb-age", "vb-history", "vb-401", "vb-safe", "vb-ack"] {
        let doc = prepare(db, app, sale, scenario).await;
        let mut snapshot = policy().unwrap();
        if scenario == "vb-age" {
            snapshot["AGE"] = json!(1);
        }
        orders.push(json!({"doc":doc,"scenario":scenario,"policy":snapshot}));
    }
    control(
        db,
        json!({"action":"legacy","actor":app.id.to_string(),"orders":orders}),
    )
    .await;
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_work WHERE legacy_job IS NOT NULL AND policy->>'AGE'='1'
        AND run_at<=clock_timestamp() AND created_at<=clock_timestamp()-interval '19 seconds'"
        )
        .await,
        1
    );
    let mut first = substitute();
    let mut other = substitute();
    for order in &orders {
        let key = order["scenario"].as_str().unwrap();
        let doc = order["doc"].as_str().unwrap();
        let expected = match key {
            "vb-age" => "result='REVIEW' AND last_code='ERROR_MAX_AGE'",
            "vb-ack" => {
                "result='ACCEPTED' AND post_count=1 AND acknowledged AND location='/recepcion/'||clave"
            }
            "vb-history" => {
                "result='REVIEW' AND last_code='ERROR_LIMIT' AND post_count=1 AND query_count=3"
            }
            _ => "result='ACCEPTED' AND post_count=1",
        };
        until(db, &format!("document_id='{doc}' AND {expected}")).await;
        let stored: Value =
            sqlx::query_scalar("SELECT policy FROM fiscal_work WHERE document_id=$1::text::uuid")
                .bind(doc)
                .fetch_one(db)
                .await
                .unwrap();
        assert_eq!(stored, order["policy"]);
    }
    assert!(first.try_wait().unwrap().is_none() && other.try_wait().unwrap().is_none());
    first.kill().await.unwrap();
    other.kill().await.unwrap();
    // Check every attempt, including non-HTTP outcomes, while two workers
    // compete for this issuer with eight slots in their local configuration.
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_attempts a JOIN fiscal_attempts b ON b.job_id>a.job_id
        JOIN fiscal_work x ON x.id=a.job_id JOIN fiscal_work y ON y.id=b.job_id
        WHERE x.legacy_job IS NOT NULL AND y.legacy_job IS NOT NULL
          AND tstzrange(a.started_at,a.finished_at) && tstzrange(b.started_at,b.finished_at)"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM fiscal_attempts a JOIN fiscal_work w ON w.id=a.job_id
        WHERE w.legacy_job IS NOT NULL AND w.policy->>'AGE'='1'"
        )
        .await,
        0
    );
    assert_eq!(
        count(db, "SELECT count(*) FROM qx_calls WHERE scenario='vb-age'").await,
        0
    );
    let trace: Vec<(String, String, i32, i32)> = sqlx::query_as(
        "SELECT q.scenario,q.phase,a.phase_attempt,a.http_status
        FROM qx_calls q JOIN fiscal_attempts a ON a.job_id=q.job AND a.lease_version=q.lease
        WHERE q.scenario LIKE 'vb-%' ORDER BY q.scenario,a.attempt",
    )
    .fetch_all(db)
    .await
    .unwrap();
    let expected = [
        ("vb-401", "TOKEN", 1, 200),
        ("vb-401", "VALIDATE", 1, 200),
        ("vb-401", "POST", 1, 401),
        ("vb-401", "QUERY", 1, 200),
        ("vb-ack", "TOKEN", 1, 200),
        ("vb-ack", "QUERY", 1, 200),
        ("vb-history", "TOKEN", 1, 200),
        ("vb-history", "QUERY", 3, 404),
        ("vb-safe", "TOKEN", 1, 200),
        ("vb-safe", "VALIDATE", 1, 200),
        ("vb-safe", "POST", 1, 201),
        ("vb-safe", "QUERY", 1, 200),
    ]
    .map(|(s, p, n, h)| (s.to_owned(), p.to_owned(), n, h));
    assert_eq!(trace, expected);
    println!("VB two substitutes, concurrency 1, expired 0 calls, traces {trace:?}");

    // Conversely a stricter process must not relax its own POST guard.
    let doc = prepare(db, app, sale, "vb-process").await;
    let mut relaxed = policy().unwrap();
    relaxed["single"] = json!(false);
    control(db,json!({"action":"legacy","actor":app.id.to_string(),"orders":[{"doc":doc,"scenario":"vb-process","policy":relaxed}]})).await;
    let mut strict = child(false, true);
    until(
        db,
        &format!("document_id='{doc}' AND result='ACCEPTED' AND post_count=1"),
    )
    .await;
    strict.kill().await.unwrap();
    assert_eq!(
        count(
            db,
            "SELECT count(*) FROM qx_calls WHERE scenario='vb-process' AND phase='POST'"
        )
        .await,
        1
    );
    println!("VB stricter process: one POST after permissive transfer");
}
