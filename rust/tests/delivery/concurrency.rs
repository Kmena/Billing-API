//! 07-R2-B. The api_keys table lock stops execution *after* the lease
//! and attempt commit. The observer uses a separate connection.
use super::*;

async fn mr(db: &PgPool, app: &App, n: u32) -> Uuid {
    // Reserve 660..668 for these unsigned supplier fixtures. VA uses 61..87.
    let created = expect(
        request(
            db,
            app,
            "receiver-messages",
            &Uuid::new_v4().to_string(),
            &message("ACCEPT", 600 + n),
        )
        .await,
        202,
    );
    created["operationId"].as_str().unwrap().parse().unwrap()
}

async fn snapshot(db: &PgPool, ids: &[Uuid]) -> Vec<Value> {
    let rows:Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object(
        'origin',CASE WHEN legacy_job IS NULL THEN 'new' ELSE 'adopted' END,
        'phase',phase,'owner',owner_id,'version',lease_version,'expires',lease_until,
        'due',run_at,'result',result,'live',lease_until>clock_timestamp(),
        'attempts',(SELECT count(*) FROM fiscal_attempts WHERE job_id=w.id),
        'calls',(SELECT count(*) FROM qx_calls WHERE job=w.id),
        'started',(SELECT started_at FROM fiscal_attempts a WHERE job_id=w.id
            AND a.owner_id=w.owner_id AND a.lease_version=w.lease_version AND a.finished_at IS NULL),
        'policy',policy)
        FROM fiscal_work w WHERE document_id=ANY($1) ORDER BY array_position($1,document_id)")
       .bind(ids).fetch_all(db).await.unwrap();
    assert_eq!(rows.len(), ids.len());
    rows
}

async fn wait_session(db: &PgPool, name: &str, condition: &str) -> String {
    let sql=format!("SELECT CASE WHEN state='idle' THEN 'committed' ELSE 'barrier' END
        FROM pg_stat_activity WHERE datname=current_database() AND application_name=$1 AND ({condition})");
    for _ in 0..200 {
        if let Some(state) = sqlx::query_scalar(&sql)
            .bind(name)
            .fetch_optional(db)
            .await
            .unwrap()
        {
            return state;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!("V6 worker {name} did not reach {condition}")
}

async fn hold(
    db: &PgPool,
    ids: &[Uuid],
    slots: usize,
) -> (
    sqlx::Transaction<'static, sqlx::Postgres>,
    Vec<Child>,
    Vec<Value>,
) {
    let mut lock = db.begin().await.unwrap();
    sqlx::query("LOCK TABLE api_keys IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let before = snapshot(db, ids).await;
    let mut workers = vec![];
    let url = env::var("QX_TEST_DB").unwrap();
    let join = if url.contains('?') { '&' } else { '?' };
    let blocked = "wait_event='relation' AND query LIKE 'SELECT key_hash FROM api_keys%'";
    // Start the challenger only after all expected owners are blocked. Its
    // own completed admission transaction proves it actually checked the queue.
    for index in 0..=slots {
        let name = format!("v6-{}", Uuid::new_v4());
        workers.push(
            command(false, true)
                .env(
                    "DATABASE_URL",
                    format!("{url}{join}application_name={name}"),
                )
                .env("BILLING_QUEUE_CONCURRENCY", "8")
                .spawn()
                .unwrap(),
        );
        if index < slots {
            wait_session(db, &name, blocked).await;
        } else {
            let state = wait_session(
                db,
                &name,
                &format!("{blocked} OR (state='idle' AND query='COMMIT')"),
            )
            .await;
            let held = snapshot(db, ids).await;
            println!("V6 challenger={state} barrier={}", json!(held));
            assert_eq!(state, "committed", "challenger acquired a forbidden slot");
            for (i, row) in held.iter().enumerate() {
                assert_eq!(row["policy"], before[i]["policy"]);
                assert_eq!(row["calls"], 0);
                if i < slots {
                    assert_eq!(row["live"], true);
                    assert!(!row["owner"].is_null() && !row["started"].is_null());
                    assert_eq!(row["attempts"], 1);
                    assert_eq!(row["version"], 1);
                    assert!(held[..i].iter().all(|other| other["owner"] != row["owner"]));
                } else {
                    assert_eq!(*row, before[i]);
                    assert_eq!(row["attempts"], 0);
                    assert_eq!(row["version"], 0);
                }
            }
        }
    }
    (lock, workers, snapshot(db, ids).await)
}

// Compare every admission with every then-live attempt. This also catches
// overlaps after the barrier was lifted, across later network phases.
async fn history(db: &PgPool, ids: &[Uuid], held: &[Value]) {
    let completed = snapshot(db, ids).await;
    for (i, row) in completed.iter().enumerate() {
        assert_eq!(row["policy"], held[i]["policy"]);
        assert_eq!(row["attempts"], row["version"]);
        assert!(row["owner"].is_null() && !row["result"].is_null());
    }
    let rows: Vec<Value>=sqlx::query_scalar("WITH trace AS (
      SELECT array_position($1,w.document_id) AS slot,a.owner_id,a.lease_version,a.started_at,a.finished_at,
         (w.policy->>'CONCURRENCY')::int AS cap,a.phase,a.result,q.received
      FROM fiscal_work w JOIN fiscal_attempts a ON a.job_id=w.id
      LEFT JOIN qx_calls q ON q.job=w.id AND q.lease=a.lease_version AND q.phase=a.phase
      WHERE w.document_id=ANY($1))
      SELECT to_jsonb(t)||jsonb_build_object('valid',(
         SELECT count(*)<=min(active.cap) FROM trace active
         WHERE active.started_at<=t.started_at AND active.finished_at>t.started_at))
      FROM trace t ORDER BY started_at").bind(ids).fetch_all(db).await.unwrap();
    println!("V6 completed={}", json!(rows));
    assert!(
        rows.iter()
            .all(|r| r["valid"] == true && !r["finished_at"].is_null())
    );
    for (i, id) in ids.iter().enumerate() {
        let trace: Vec<_> = rows.iter().filter(|r| r["slot"] == i + 1).collect();
        let first = trace[0];
        if held[i]["live"] == true {
            assert_eq!(first["owner_id"], held[i]["owner"]);
            assert_eq!(first["started_at"], held[i]["started"]);
        }
        assert_eq!(
            completed[i]["calls"],
            trace.iter().filter(|a| !a["received"].is_null()).count()
        );
        assert!(
            trace
                .iter()
                .enumerate()
                .all(|(n, a)| a["lease_version"] == n + 1),
            "{id}"
        );
        if first["phase"] == "PREPARE_MR" {
            // The deliberately unsigned supplier input must stop locally.
            assert_eq!(trace.len(), 1);
            assert_eq!(first["result"], "ERROR_LOCAL_CHECK");
            assert_eq!(completed[i]["calls"], 0);
        } else {
            assert_eq!(trace.iter().filter(|a| a["phase"] == "POST").count(), 1);
            assert_eq!(completed[i]["calls"], 4);
            assert_eq!(completed[i]["result"], "ACCEPTED");
        }
    }
}

async fn local_review(db: &PgPool, id: Uuid) {
    let alerts = count(db, "SELECT alerts FROM fiscal_queue_metrics").await;
    let before = snapshot(db, &[id]).await;
    sqlx::query(
        "UPDATE fiscal_jobs SET created_at=clock_timestamp()-interval '2 days'
        WHERE receiver_message_id=$1",
    )
    .bind(id)
    .execute(db)
    .await
    .unwrap();
    until(
        db,
        &format!(
            "document_id='{id}' AND last_code='ERROR_MAX_AGE' AND result='REVIEW'
        AND run_at>clock_timestamp() AND status='MANUAL_REVIEW'"
        ),
    )
    .await;
    assert_eq!(
        count(db, "SELECT alerts FROM fiscal_queue_metrics").await,
        alerts + 1
    );
    let after = snapshot(db, &[id]).await;
    assert_eq!(before[0]["due"], after[0]["due"]);
    assert_eq!(after[0]["attempts"], 0);
    assert_eq!(after[0]["calls"], 0);
    assert_eq!(
        count(
            db,
            &format!(
                "SELECT count(*) FROM audit_logs a JOIN fiscal_work w ON a.resource=w.id::text
       WHERE a.action='submission.review-required' AND w.document_id='{id}'"
            )
        )
        .await,
        1
    );
    println!(
        "V6 busy future due={} age reviews=1 attempts=0 calls=0",
        after[0]["due"]
    );
}

async fn receivers(db: &PgPool, app: &App, start: u32, caps: &[i32], slots: usize, future: Uuid) {
    let mut ids = vec![];
    for i in 0..caps.len() {
        ids.push(mr(db, app, start + i as u32).await);
    }
    sqlx::query(
        "UPDATE fiscal_jobs SET
        run_at=now()-make_interval(secs=>12-2*array_position($1,receiver_message_id)),
        policy=policy||jsonb_build_object('AGE',86400,'LEASE',60,'CONCURRENCY',
        ($2::int[])[array_position($1,receiver_message_id)]) WHERE receiver_message_id=ANY($1)",
    )
    .bind(&ids)
    .bind(caps)
    .execute(db)
    .await
    .unwrap();
    let (lock, mut workers, held) = hold(db, &ids, slots).await;
    for (i, row) in held.iter().enumerate() {
        assert_eq!(row["phase"], "PREPARE_MR");
        assert_eq!(row["policy"]["CONCURRENCY"], caps[i]);
    }
    if start == 61 {
        sleep(Duration::from_secs(4)).await;
        // The audit insert needs access to api_keys for its foreign key.
        // Pin only the first MR (signature takes FOR UPDATE) while the
        // challenger reviews the unrelated job with every slot occupied.
        let mut pin = db.begin().await.unwrap();
        sqlx::query("SELECT id FROM receiver_messages WHERE id=$1 FOR UPDATE")
            .bind(ids[0])
            .fetch_one(&mut *pin)
            .await
            .unwrap();
        lock.rollback().await.unwrap();
        local_review(db, future).await;
        assert_eq!(snapshot(db, &ids).await, held);
        pin.rollback().await.unwrap();
    } else {
        lock.rollback().await.unwrap();
    }
    for id in &ids {
        until(db, &format!("document_id='{id}' AND result='REVIEW'")).await;
    }
    for w in &mut workers {
        w.kill().await.unwrap()
    }
    history(db, &ids, &held).await;
}

async fn mixed(db: &PgPool, app: &App, sale: &Value, expire: bool) {
    let adopted = format!("v6-adopted-{expire}");
    let fresh = format!("v6-new-{expire}");
    let old = prepare(db, app, sale, &adopted).await;
    let new = prepare(db, app, sale, &fresh).await;
    let mut policy = billing_read::emission::delivery::policy().unwrap();
    policy["LEASE"] = if expire { json!(8) } else { json!(60) };
    let transfer = control(
        db,
        json!({"action":"legacy","actor":app.id.to_string(),"orders":[
        {"doc":old,"scenario":adopted,"policy":policy}]}),
    );
    let submit = format!("/api/v1/companies/{A}/fiscal-documents/SANDBOX/invoices/{new}/submit");
    let ids = if expire {
        transfer.await;
        expect(http(app, "POST", &submit, "{}").await, 202);
        [old.parse().unwrap(), new.parse().unwrap()]
    } else {
        expect(http(app, "POST", &submit, "{}").await, 202);
        transfer.await;
        [new.parse().unwrap(), old.parse().unwrap()]
    };
    let (lock, mut workers, held) = hold(db, &ids, 1).await;
    let legacy = usize::from(!expire);
    assert_eq!(held[legacy]["origin"], "adopted");
    assert_eq!(held[legacy]["policy"], policy);
    assert_eq!(held[1 - legacy]["origin"], "new");
    assert_eq!(held[1 - legacy]["policy"]["CONCURRENCY"], 8);
    if expire {
        // Both workers stay alive. The challenger must recover the expired
        // attempt and claim the next order before the old owner can proceed.
        until(
            db,
            &format!(
                "document_id='{}' AND lease_version=1 AND owner_id IS NOT NULL",
                ids[1]
            ),
        )
        .await;
        let next = snapshot(db, &ids).await;
        assert_eq!(next[0]["version"], 1);
        assert!(next[0]["owner"].is_null());
        assert_ne!(next[1]["owner"], held[0]["owner"]);
        assert_eq!(next[1]["live"], true);
        assert!(next.iter().all(|r| r["calls"] == 0));
        println!("V6 reclaimed={}", json!(next));
    }
    lock.rollback().await.unwrap();
    for id in ids {
        until(
            db,
            &format!("document_id='{id}' AND result='ACCEPTED' AND post_count=1"),
        )
        .await;
    }
    for w in &mut workers {
        w.kill().await.unwrap()
    }
    history(db, &ids, &held).await;
    if expire {
        let expired:bool=sqlx::query_scalar("SELECT a.result='ERROR_LEASE_EXPIRED'
            AND a.finished_at >= $2::text::timestamptz AND q.job IS NULL AND b.started_at>=a.finished_at
            FROM fiscal_work w JOIN fiscal_attempts a ON a.job_id=w.id AND a.lease_version=1
            LEFT JOIN qx_calls q ON q.job=w.id AND q.lease=1
            JOIN fiscal_work n ON n.document_id=$3 JOIN fiscal_attempts b ON b.job_id=n.id AND b.lease_version=1
            WHERE w.document_id=$1").bind(ids[0]).bind(held[0]["expires"].as_str().unwrap()).bind(ids[1])
            .fetch_one(db).await.unwrap();
        assert!(expired);
    }
}

pub(super) async fn verify(db: &PgPool, app: &App, sale: &Value) {
    let future = mr(db, app, 60).await;
    sqlx::query(
        "UPDATE fiscal_jobs SET run_at=now()+interval '1 hour' WHERE receiver_message_id=$1",
    )
    .bind(future)
    .execute(db)
    .await
    .unwrap();
    receivers(db, app, 61, &[1, 1, 8], 1, future).await;
    receivers(db, app, 64, &[8, 1], 1, future).await;
    receivers(db, app, 66, &[2, 8, 8], 2, future).await;
    let mut api = command(true, true)
        .env("BILLING_QUEUE_CONCURRENCY", "8")
        .env("BILLING_QUEUE_LEASE", "60")
        .spawn()
        .unwrap();
    mixed(db, app, sale, false).await;
    mixed(db, app, sale, true).await;
    api.kill().await.unwrap();
}
