use super::*;
use std::time::Instant;

pub(super) async fn slow(db: &PgPool) -> bool {
    count(
        db,
        "SELECT count(*) FROM pg_trigger WHERE tgname='qx09_slow_commit'",
    )
    .await
        == 1
}

async fn sample(db: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT jsonb_build_object(
      'job',w.id,'doc',w.document_id,'kind',w.kind,'status',w.status,'phase',w.phase,
      'identity',encode(sha256(convert_to(jsonb_build_array(w.id,w.document_id,w.kind,w.clave,
        w.sequence,w.submission_id,w.receiver_message_id,w.actor_id,w.created_at,w.policy)::text,'UTF8')),'hex'),
      'ready',w.run_at<=statement_timestamp(),'expired',w.lease_until<statement_timestamp(),
      'completed',(SELECT count(*) FROM fiscal_attempts a WHERE a.job_id=w.id AND a.finished_at IS NOT NULL),
      'due',w.run_at,'owner',w.owner_id,'version',w.lease_version,'lease',w.lease_until,
      'result',w.result,'code',w.last_code,'resolved',w.resolved_at,'posts',w.post_count,
      'observed',(SELECT count(*) FROM qx_calls c WHERE c.job=w.id AND c.phase='POST'),
      'attempts',(SELECT jsonb_agg(jsonb_build_array(a.lease_version,a.phase,a.phase_attempt,
        a.started_at,a.finished_at,a.result) ORDER BY a.lease_version) FROM fiscal_attempts a WHERE a.job_id=w.id))
      FROM fiscal_work w WHERE w.company_id=$1 AND kind<>'INVOICE' ORDER BY kind")
      .bind(A.parse::<Uuid>().unwrap()).fetch_all(db).await
}

fn trace(rows: &[Value], start: Instant, label: &str) {
    for row in rows {
        println!("VA {label} +{:?} {row}", start.elapsed());
    }
}

async fn baseline(db: &PgPool, opened: Instant, mr: &Value) {
    let id = mr["operationId"].as_str().unwrap().parse::<Uuid>().unwrap();
    let start = Instant::now();
    for _ in 0..250 {
        let ok: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM fiscal_work WHERE
            receiver_message_id=$1 AND result='ACCEPTED' AND post_count=1)",
        )
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap();
        assert!(!ok, "slow case did not reproduce the original boundary");
        sleep(Duration::from_millis(100)).await;
    }
    println!(
        "VA original 250 probes exhausted in {:?} MR {id}",
        start.elapsed()
    );
    trace(&sample(db).await.unwrap(), opened, "boundary");
}

// One lease without any durable advance is a stall when work is due.
// A batch can never borrow more than one lease window per original job.
const STALL: Duration = Duration::from_secs(30);
const LIMIT: Duration = Duration::from_secs(150);

pub(super) async fn frozen(db: &PgPool) -> Vec<Value> {
    let rows = sample(db).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "CREDIT_NOTE",
            "DEBIT_NOTE",
            "RECEIVER_ACCEPT",
            "RECEIVER_PARTIAL",
            "RECEIVER_REJECT"
        ]
    );
    for r in &rows {
        assert!(r["result"].is_null() && r["attempts"].is_null() && r["owner"].is_null());
        assert!(r["posts"] == 0 && r["observed"] == 0 && r["version"] == 0);
    }
    rows
}

fn evaluate(rows: &[Value], original: &[Value]) -> Result<bool, &'static str> {
    if rows.len() != original.len() {
        return Err("BATCH_SIZE");
    }
    let mut done = true;
    for (r, old) in rows.iter().zip(original) {
        if r["identity"] != old["identity"] {
            return Err("BATCH_IDENTITY");
        }
        if r["expired"] == true {
            return Err("BATCH_LEASE_EXPIRED");
        }
        if r["posts"].as_i64().unwrap() > 1 || r["observed"].as_i64().unwrap() > 1 {
            return Err("BATCH_DUPLICATE_POST");
        }
        if r["result"].is_null() {
            done = false;
        } else if r["result"] != "ACCEPTED"
            || r["posts"] != 1
            || r["observed"] != 1
            || !r["owner"].is_null()
        {
            return Err("BATCH_TERMINAL_MISMATCH");
        }
    }
    Ok(done)
}

async fn watch(db: &PgPool, original: &[Value], opened: Instant) -> Result<(), &'static str> {
    let mut last = opened;
    let mut advances = 0;
    let mut rows = original.to_vec();
    let result = tokio::time::timeout(LIMIT.saturating_sub(opened.elapsed()), async {
        loop {
            rows = tokio::time::timeout(STALL, sample(db))
                .await
                .map_err(|_| "BATCH_SQL_TIMEOUT")?
                .map_err(|_| "BATCH_SQL_ERROR")?;
            if evaluate(&rows, original)? {
                return Ok(());
            }
            let progress = rows
                .iter()
                .map(|r| r["version"].as_i64().unwrap() + r["completed"].as_i64().unwrap())
                .sum::<i64>();
            let due = rows
                .iter()
                .any(|r| r["result"].is_null() && (r["ready"] == true || !r["owner"].is_null()));
            if progress > advances || !due {
                if progress > advances {
                    println!(
                        "VA progress +{:?} claims+completions={progress}",
                        opened.elapsed()
                    );
                }
                advances = progress;
                last = Instant::now();
            } else if last.elapsed() >= STALL {
                return Err("BATCH_STALLED");
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or(Err("BATCH_DEADLINE"));
    trace(&rows, opened, result.err().unwrap_or("resolved"));
    result
}

pub(super) async fn negative(db: &PgPool, original: &[Value]) {
    let before = inspect(db).await;
    let started = Instant::now();
    let result = watch(db, original, started).await;
    assert_eq!(result, Err("BATCH_STALLED"));
    assert!(started.elapsed() >= STALL && started.elapsed() < LIMIT);
    assert_eq!(before, inspect(db).await);
    println!(
        "VA negative no worker {result:?} +{:?}, zero changes",
        started.elapsed()
    );
}

pub(super) async fn resume(
    db: &PgPool,
    original: &[Value],
    opened: Instant,
    first: &Value,
    delayed: bool,
) {
    let observer = watch(db, original, opened);
    if delayed {
        // Compare with the old predicate on the exact same executions.
        let (result, probe) = tokio::join!(
            observer,
            tokio::time::timeout(LIMIT, baseline(db, opened, first))
        );
        probe.unwrap();
        result.unwrap();
    } else {
        observer.await.unwrap();
    }
}
