use super::*;
use std::{fs::DirBuilder, os::unix::fs::DirBuilderExt, path::PathBuf};

// Each interruption is gated on a committed cursor, never on a guessed sleep.
struct Case {
    id: Uuid,
    path: String,
}
impl Case {
    async fn wait(&self, db: &PgPool, predicate: &str) {
        until(db, &format!("id='{}' AND {predicate}", self.id)).await;
    }
    async fn validated(db: &PgPool, base: &str, app: &App, sale: &Value, key: &str) -> Self {
        let doc = prepare(db, app, sale, key).await;
        let path = format!("{base}/invoices/{doc}");
        expect(
            http(app, "POST", &format!("{path}/submit"), "{}").await,
            202,
        );
        let id = sqlx::query_scalar("SELECT id FROM fiscal_work WHERE document_id=$1::text::uuid")
            .bind(doc)
            .fetch_one(db)
            .await
            .unwrap();
        let case = Self { id, path };
        let mut process = child(false, true);
        case.wait(
            db,
            "phase='POST' AND last_code='VALIDATED' AND owner_id IS NULL AND lease_version=2",
        )
        .await;
        process.kill().await.unwrap();
        case.wait(db,"run_at>clock_timestamp() AND post_count=0 AND token_version=1
            AND EXISTS (SELECT FROM fiscal_attempts a WHERE a.job_id=fiscal_work.id AND a.lease_version=2
            AND a.result='VALIDATED' AND a.next_phase='POST' AND a.next_at=fiscal_work.run_at
            AND a.next_at-a.finished_at>interval '0.95 second')").await;
        case
    }
    async fn status(&self, app: &App) -> Value {
        expect(
            http(app, "GET", &format!("{}/submission", self.path), "").await,
            200,
        )
    }
    async fn trace(&self, db: &PgPool, key: &str) -> Vec<(String, String, bool)> {
        let rows = sqlx::query(
            "SELECT a.phase,a.result,a.lease_version,a.phase_attempt,
            a.started_at::text AS start,a.next_at::text AS next,q.received IS NOT NULL AS received,
            a.started_at>=lag(a.next_at) OVER(ORDER BY a.attempt) AS waited,
            a.finished_at IS NOT NULL AS finished FROM fiscal_attempts a LEFT JOIN qx_calls q
            ON q.job=a.job_id AND q.lease=a.lease_version AND q.phase=a.phase
            WHERE a.job_id=$1 ORDER BY a.attempt",
        )
        .bind(self.id)
        .fetch_all(db)
        .await
        .unwrap();
        rows.iter()
            .enumerate()
            .map(|(i, r)| {
                assert_eq!(r.get::<i64, _>("lease_version"), i as i64 + 1);
                assert!(r.get::<bool, _>("finished"));
                if i > 0 {
                    assert!(r.get::<bool, _>("waited"))
                }
                let item = (
                    r.get::<String, _>("phase"),
                    r.get::<String, _>("result"),
                    r.get::<bool, _>("received"),
                );
                println!(
                    "VC {key} lease={} attempt={} {item:?} start={} next={:?}",
                    i + 1,
                    r.get::<i32, _>("phase_attempt"),
                    r.get::<String, _>("start"),
                    r.get::<Option<String>, _>("next")
                );
                item
            })
            .collect()
    }
}

async fn refused_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    assert_eq!(
        TcpStream::connect(address).await.unwrap_err().kind(),
        std::io::ErrorKind::ConnectionRefused
    );
    address.port()
}

pub(super) async fn verify(db: &PgPool, base: &str, app: &App, sale: &Value) {
    let mut api = command(true, true)
        .env("BILLING_QUEUE_POST", "2")
        .env("BILLING_QUEUE_DELAY_MS", "1000")
        .env("BILLING_QUEUE_CAP_MS", "2000")
        .env("BILLING_QUEUE_QUERY", "2")
        .spawn()
        .unwrap();
    let empty = PathBuf::from(env::var("BILLING_TOKEN_DIR").unwrap()).join("vc-private");
    DirBuilder::new().mode(0o700).create(&empty).unwrap();
    assert!(empty.read_dir().unwrap().next().is_none());
    let mut recovered = 0;
    for (key, code, next) in [
        ("vc-token", "ERROR_TOKEN_MISSING", "TOKEN"),
        ("vc-connect", "ERROR_CONNECT", "POST"),
    ] {
        let c = Case::validated(db, base, app, sale, key).await;
        let mut cmd = command(false, true);
        if key == "vc-token" {
            cmd.env("BILLING_TOKEN_DIR", &empty);
        } else {
            cmd.env("BILLING_SIMULATOR_PORT", refused_port().await.to_string());
        }
        let mut worker = cmd.spawn().unwrap();
        c.wait(db, &format!("last_code='{code}' AND owner_id IS NULL"))
            .await;
        worker.kill().await.unwrap();
        let before = sqlx::query(
            "SELECT w.phase,w.post_count,w.uncertain,w.run_at>clock_timestamp() AS waiting,
            s.first_submitted_at IS NULL AND s.last_attempt_at IS NULL AS fresh,s.attempt_count
            FROM fiscal_work w JOIN fiscal_submissions s ON s.id=w.submission_id WHERE w.id=$1",
        )
        .bind(c.id)
        .fetch_one(db)
        .await
        .unwrap();
        assert!(before.get::<bool, _>("waiting"));
        let phase = before.get::<String, _>("phase");
        let posts = before.get::<i32, _>("post_count");
        let uncertain = before.get::<bool, _>("uncertain");
        println!("VC {key} before restart phase={phase} post_count={posts} uncertain={uncertain}");
        let mut restart = command(false, true);
        if key == "vc-token" {
            restart.env("BILLING_TOKEN_DIR", &empty);
        }
        let mut worker = restart.spawn().unwrap();
        c.wait(db, "result IS NOT NULL").await;
        worker.kill().await.unwrap();
        let status = c.status(app).await;
        let trace = c.trace(db, key).await;
        let received = trace
            .iter()
            .filter(|(phase, _, received)| phase == "POST" && *received)
            .count();
        println!(
            "VC {key} after restart status={} attemptCount={} POST received={received}",
            status["status"], status["attemptCount"]
        );
        if phase == next
            && posts == 0
            && !uncertain
            && before.get::<bool, _>("fresh")
            && before.get::<i32, _>("attempt_count") == 0
            && status["status"] == "ACCEPTED"
            && status["attemptCount"] == 1
            && received == 1
        {
            recovered += 1;
            assert_eq!(trace[2], ("POST".to_owned(), code.to_owned(), false));
            assert_eq!(
                trace.iter().map(|(p, _, _)| p.as_str()).collect::<Vec<_>>(),
                if key == "vc-token" {
                    vec!["TOKEN", "VALIDATE", "POST", "TOKEN", "POST", "QUERY"]
                } else {
                    vec!["TOKEN", "VALIDATE", "POST", "POST", "QUERY"]
                }
            );
        }
    }
    assert_eq!(
        recovered, 2,
        "VC must recover both pre-send failures without consuming a transmission"
    );

    // Two refused connections must exhaust attempt 2 despite replacing
    // the process, with no transmission, inquiry or lost audit record.
    let c = Case::validated(db, base, app, sale, "vc-limit").await;
    let port = refused_port().await;
    let mut worker = command(false, true)
        .env("BILLING_SIMULATOR_PORT", port.to_string())
        .spawn()
        .unwrap();
    c.wait(db, "last_code='ERROR_CONNECT' AND run_at>clock_timestamp()")
        .await;
    worker.kill().await.unwrap();
    let mut worker = command(false, true)
        .env("BILLING_SIMULATOR_PORT", port.to_string())
        .spawn()
        .unwrap();
    c.wait(db,"result='REVIEW' AND last_code='ERROR_LIMIT' AND NOT uncertain AND post_count=0 AND query_count=0").await;
    worker.kill().await.unwrap();
    let trace = c.trace(db, "vc-limit").await;
    assert_eq!(trace.len(), 4);
    assert!(
        trace[2..]
            .iter()
            .all(|(phase, code, received)| phase == "POST"
                && code == "ERROR_CONNECT"
                && !*received)
    );
    let status = c.status(app).await;
    assert_eq!(status["status"], "MANUAL_REVIEW_REQUIRED");
    assert_eq!(status["attemptCount"], 0);
    assert_eq!(status["reconciliationAttemptCount"], 0);
    let bounded: bool = sqlx::query_scalar(
        "SELECT count(*)=2 AND bool_and(CASE phase_attempt
        WHEN 1 THEN next_at-finished_at BETWEEN interval '0.95 seconds' AND interval '1.5 seconds'
        WHEN 2 THEN next_at-finished_at BETWEEN interval '1.95 seconds' AND interval '2 seconds'
        ELSE false END) FROM fiscal_attempts WHERE job_id=$1 AND phase='POST'",
    )
    .bind(c.id)
    .fetch_one(db)
    .await
    .unwrap();
    assert!(bounded);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM audit_logs WHERE action='submission.review-required' AND resource=$1")
        .bind(c.id.to_string()).fetch_one(db).await.unwrap(),1);
    assert_eq!(count(db,"SELECT count(*) FROM fiscal_queue_metrics WHERE alerts=(SELECT count(*) FROM fiscal_work WHERE result='REVIEW') AND pending=0 AND alerts>0").await,1);

    // Stop with a committed POST reservation but no final record. Holding
    // the access table blocks the worker's post-commit local checks.
    let reserved = Case::validated(db, base, app, sale, "vc-reserved").await;
    let mut lock = db.begin().await.unwrap();
    sqlx::query("LOCK TABLE api_keys IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let mut worker = child(false, true);
    reserved.wait(db,"phase='POST' AND owner_id IS NOT NULL AND lease_version=3
        AND EXISTS (SELECT FROM fiscal_attempts a WHERE a.job_id=fiscal_work.id AND a.phase='POST' AND a.finished_at IS NULL)").await;
    worker.kill().await.unwrap();
    lock.rollback().await.unwrap();
    let mut worker = child(false, true);
    reserved
        .wait(db, "result='REVIEW' AND post_count=1 AND query_count=2")
        .await;
    worker.kill().await.unwrap();
    let trace = reserved.trace(db, "vc-reserved").await;
    assert_eq!(trace.len(), 5);
    assert_eq!(
        trace[2],
        ("POST".to_owned(), "ERROR_LEASE_EXPIRED".to_owned(), false)
    );
    assert!(
        trace[3..]
            .iter()
            .all(|(phase, code, received)| phase == "QUERY"
                && code == "ERROR_NOT_FOUND"
                && *received)
    );
    assert_eq!(reserved.status(app).await["attemptCount"], 1);

    // Observe a prefix of the request over a real socket and close before
    // replying. The worker cannot prove how much arrived.
    let partial = Case::validated(db, base, app, sale, "vc-partial").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut worker = command(false, true)
        .env(
            "BILLING_SIMULATOR_PORT",
            listener.local_addr().unwrap().port().to_string(),
        )
        .spawn()
        .unwrap();
    let (mut stream, _) = tokio::time::timeout(Duration::from_secs(8), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut prefix = [0; 16];
    stream.read_exact(&mut prefix).await.unwrap();
    assert_eq!(&prefix, b"POST /recepcion ");
    let committed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM fiscal_attempts a JOIN fiscal_jobs j
        ON j.id=a.job_id AND j.owner_id=a.owner_id AND j.lease_version=a.lease_version
        WHERE j.id=$1 AND a.phase='POST' AND a.finished_at IS NULL AND j.lease_until>clock_timestamp())")
        .bind(partial.id).fetch_one(db).await.unwrap();
    assert!(committed);
    drop(stream);
    drop(listener);
    partial
        .wait(
            db,
            "last_code='ERROR_TRANSPORT' AND uncertain AND post_count=1 AND phase='QUERY'",
        )
        .await;
    worker.kill().await.unwrap();
    let mut worker = child(false, true);
    partial
        .wait(db, "result='REVIEW' AND post_count=1 AND query_count=2")
        .await;
    worker.kill().await.unwrap();
    let trace = partial.trace(db, "vc-partial").await;
    assert_eq!(trace.len(), 5);
    assert_eq!(
        trace[2],
        ("POST".to_owned(), "ERROR_TRANSPORT".to_owned(), false)
    );
    assert!(
        trace[3..]
            .iter()
            .all(|(phase, code, received)| phase == "QUERY"
                && code == "ERROR_NOT_FOUND"
                && *received)
    );
    assert_eq!(partial.status(app).await["attemptCount"], 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fiscal_attempts WHERE job_id=$1")
            .bind(c.id)
            .fetch_one(db)
            .await
            .unwrap(),
        4
    );
    println!(
        "VC exhausted two local attempts, no further activity. Reserved and partial (16 bytes observed) only queried. Prior lost case received one complete POST."
    );

    api.kill().await.unwrap();
}
