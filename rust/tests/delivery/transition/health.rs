use super::*;
use sqlx::postgres::PgListener;
use tokio::time::{Instant, timeout};

const WINDOW: Duration = Duration::from_secs(3);

// Listen from scratch at every checkpoint. Neither an old connection's
// buffered messages nor A's consumer can supply the signal for B.
async fn fresh(company: &str) -> Option<Uuid> {
    let mut listener = PgListener::connect(&env::var("QX_TEST_DB").unwrap())
        .await
        .unwrap();
    let channel = format!("billing_sandbox_{}", company.replace('-', ""));
    listener.listen(&channel).await.unwrap();
    timeout(WINDOW, listener.recv()).await.ok().map(|event| {
        let event = event.unwrap();
        assert_eq!(event.channel(), channel);
        event.payload().parse::<Uuid>().unwrap()
    })
}

async fn observe(app: &App, step: &str, company: &str, expected: bool) -> Option<Uuid> {
    let start = Instant::now();
    let signal = timeout(Duration::from_secs(4), fresh(company))
        .await
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(signal.is_some(), expected, "{step} after {elapsed:?}");
    assert!(elapsed < Duration::from_secs(4));
    let live = http(app, "GET", "/health/live", "").await;
    assert_eq!(live, (200, json!({"status":"ok"})));
    let up = json!({"database":{"status":"up"}});
    let ready = http(app, "GET", "/health/ready", "").await;
    assert_eq!(
        ready,
        (
            200,
            json!({"status":"ok","info":up,"error":{},"details":up})
        )
    );
    println!("VB {step} +{elapsed:?} API=200/ok DB=200/up worker={signal:?}");
    signal
}

pub(super) async fn verify(db: &PgPool, api: &mut Child, app: &App, calls: &AtomicUsize) -> Child {
    assert_eq!(
        count(
            db,
            &format!("SELECT count(*) FROM fiscal_queue_metrics WHERE company_id='{B}'")
        )
        .await,
        0
    );
    let before = inspect(db).await;
    let all = snapshot(db).await;
    let initial_calls = calls.load(SeqCst);
    let unchanged = || async {
        assert_eq!(inspect(db).await, before);
        assert_eq!(snapshot(db).await, all);
        assert_eq!(calls.load(SeqCst), initial_calls);
    };

    observe(app, "absent", B, false).await;
    unchanged().await;
    let mut worker = service(false, B);
    let first = observe(app, "idle", B, true).await.unwrap();
    let (same, other) = tokio::join!(
        observe(app, "next-poll", B, true),
        observe(app, "other-company", A, false)
    );
    assert_eq!((same, other), (Some(first), None));
    assert!(worker.try_wait().unwrap().is_none());
    unchanged().await;

    let previous_pid = worker.id().unwrap();
    worker.kill().await.unwrap();
    assert!(!worker.wait().await.unwrap().success());
    observe(app, "killed", B, false).await;
    unchanged().await;

    // An open connection in a live process blocked before the first poll
    // must not be mistaken for a functioning consumer.
    let mut lock = db.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,7))")
        .bind(B)
        .execute(&mut *lock)
        .await
        .unwrap();
    let mut restarted = service(false, B);
    observe(app, "blocked", B, false).await;
    // Under contention the worker releases its transaction, sleeps and
    // tries again. Observe a completed rollback and no SQL lock waiter
    // while this session still owns the issuer's advisory lock.
    timeout(Duration::from_secs(2), async {
        loop {
            let (released, waiting): (bool, bool) = sqlx::query_as(
                "SELECT coalesce(bool_or(state='idle' AND xact_start IS NULL
                   AND query ILIKE 'ROLLBACK%'),false),
                   coalesce(bool_or(wait_event_type='Lock' AND wait_event='advisory'),false)
                 FROM pg_stat_activity WHERE datname=current_database()
                   AND application_name='qx09_worker'",
            )
            .fetch_one(db)
            .await
            .unwrap();
            assert!(!waiting && restarted.try_wait().unwrap().is_none());
            if released { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.unwrap();
    unchanged().await;
    lock.rollback().await.unwrap();

    let second = observe(app, "restarted", B, true).await.unwrap();
    assert_ne!(first, second);
    assert!(restarted.try_wait().unwrap().is_none());
    assert!(api.try_wait().unwrap().is_none());
    unchanged().await;
    println!(
        "VB API pid={} worker pid={previous_pid} -> {} calls={initial_calls} no changes across {} tables",
        api.id().unwrap(),
        restarted.id().unwrap(),
        all.len()
    );
    restarted
}
