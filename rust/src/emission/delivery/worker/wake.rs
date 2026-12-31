//! A hint never grants work. Only tick(), under the issuer lock, can reserve.
use super::*;
use sqlx::postgres::PgListener;
use tokio::{sync::watch, time::sleep_until};

const WORK: &str = "billing_work_changed";
const EMPTY_SWEEP: Duration = Duration::from_secs(10);
const SWEEP: Duration = Duration::from_secs(8);
const PULSE: Duration = Duration::from_secs(2);

fn events(value: Option<&str>) -> Result<bool> {
    match value {
        Some("poll") => Ok(false),
        Some("events") | None => Ok(true),
        _ => Err(blocked()),
    }
}

pub(super) fn configured() -> Result<bool> {
    let mode = env::var_os("BILLING_WORKER_WAKE");
    events(mode.as_ref().map(|v| v.to_str().ok_or_else(blocked)).transpose()?)
}

pub(super) async fn run(
    pool: &PgPool, provider: &WorkerProvider, owner: Uuid, company: Uuid, control: &mut Control,
) -> Result<()> {
    let event_mode = configured()?;
    let health = format!("billing_sandbox_{}", company.simple());
    let (tx, mut notices) = watch::channel(());
    if !event_mode {
        return drive(pool, provider, owner, company, &health, None, control).await;
    }

    // No detached tasks. Closing the driver also drops and unlistens the
    // dedicated pool connection. Never run application SQL on this listener:
    // try_recv reads the wire directly, without building an application queue.
    tokio::select! {
        _ = listen(pool, &health, tx) => Err(blocked()),
        result = async {
            // Normally LISTEN is confirmed before the first scan. A listener
            // outage must not stall the queue. Registration always wakes us.
            tokio::select! {
                _ = control.stopped() => return Ok(()),
                _ = timeout(Duration::from_secs(3), notices.changed()) => (),
            }
            drive(pool, provider, owner, company, &health, Some(notices), control).await
        } => result,
    }
}

async fn subscribe(pool: &PgPool, health: &str) -> sqlx::Result<PgListener> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.eager_reconnect(false);
    listener.listen_all([WORK, health]).await?;
    Ok(listener)
}

async fn listen(pool: &PgPool, health: &str, notices: watch::Sender<()>) {
    let mut retry = 250;
    loop {
        if let Ok(Ok(mut listener)) = timeout(Duration::from_secs(2), subscribe(pool, health)).await {
            // Includes reconnect. The next snapshot covers the entire gap.
            notices.send_replace(());
            #[cfg(feature="lab-multi")]
            crate::activation::point("listener.ready");
            // Existing health pulses double as a watchdog for silent sockets.
            // They never wake a claim. A busy worker can safely resubscribe.
            while let Ok(Ok(Some(message))) = timeout(SWEEP, listener.try_recv()).await {
                retry = 250;
                if message.channel() == WORK {
                #[cfg(feature="lab-multi")]
                crate::activation::point("listener.message");
                    notices.send_replace(());
                    #[cfg(feature="lab-multi")]
                    crate::activation::point("listener.hint");
                }
                tokio::task::yield_now().await;
            }
        }
        eprintln!("worker: listener unavailable, resubscribing");
        sleep(Duration::from_millis(retry + rand::random::<u64>() % 100)).await;
        retry = (retry * 2).min(4000);
    }
}

// NULL = no eligible row in this partition. Use the SQL clock for the
// interval, clamped before conversion. Never rely on the host wall clock.
fn delay(ms: Option<i64>) -> Duration {
    ms.map(|v| Duration::from_millis(v.max(0) as u64).min(SWEEP))
        .unwrap_or(EMPTY_SWEEP)
}

fn deadline(start: Instant, ms: Option<i64>) -> Option<Instant> {
    let wait = delay(ms);
    (!wait.is_zero()).then(|| start + wait)
}

enum Step {
    Worked,
    Empty,
    Wait(Instant),
}

async fn step(pool: &PgPool, provider: &Provider, owner: Uuid, company: Uuid, timer: bool, control: &mut Control,
    #[cfg(all(feature="lab",feature="lab-multi"))] cursor:&mut Option<Uuid>,
) -> Result<Step> {
    #[cfg(all(feature="lab",feature="lab-multi"))]
    if let Some(last)=cursor {
        let start=Instant::now();
        let Some((issuer,ms))=scoped::turn(pool,company,*last).await? else {
            observation::wait(owner,None,start.elapsed());
            return Ok(Step::Wait(start+EMPTY_SWEEP));
        };
        if let Some(until)=deadline(start,Some(ms)) {
            observation::wait(owner,Some(ms),start.elapsed());
            return Ok(Step::Wait(until));
        }
        // A missed SKIP LOCKED opportunity still advances the in-memory
        // turn so an unavailable issuer cannot starve the following ones.
        *last=issuer;
        return Ok(if tick(pool,provider,owner,issuer,control).await? {
            Step::Worked
        } else {Step::Empty});
    }
    // A pending receiver journal must recover even if no row is due.
    if enabled() {
        signing::recover_mr(pool, company).await?;
    }
    if timer {
        let start = Instant::now();
        let ms = sqlx::query_scalar(DEADLINE)
            .bind(company)
            .bind(route().ok_or_else(blocked)?)
            .bind(approved_order())
            .fetch_one(pool)
            .await?;
        if let Some(until) = deadline(start, ms) {
            return Ok(Step::Wait(until));
        }
    }
    if tick(pool, provider, owner, company, control).await? {
        Ok(Step::Worked)
    } else {
        Ok(Step::Empty)
    }
}

pub(super) async fn pulse(pool: &PgPool, channel: &str, instance: &str, next: &mut Instant, control: &Control) {
    if Instant::now() >= *next {
        let signal = sqlx::query("SELECT pg_notify($1,$2)")
            .bind(channel)
            .bind(instance)
            .execute(pool);
        if !matches!(timeout(Duration::from_millis(500), signal).await, Ok(Ok(_))) {
            control.unavailable();
            eprintln!("worker: health signal unavailable");
        } else {
            control.pulse(instance);
        }
        *next = Instant::now() + PULSE;
    }
}

// A slow read consumes the original budget. Never delay a due scan for
// the heartbeat or let its completion reset the deadline.
pub(super) async fn wait_for_work(
    rx: &mut watch::Receiver<()>, until: Instant, pulse_at: Instant,
) -> Result<bool> {
    let now = Instant::now();
    if now >= until {
        return Ok(true);
    }
    if now >= pulse_at {
        return Ok(false);
    }
    tokio::select! {
        biased;
        _ = sleep_until(until) => {
            #[cfg(feature="lab-multi")]
            crate::activation::point("tokio.timer");
            Ok(true)
        },
        // An indefinite stream of hints cannot starve a due heartbeat.
        _ = sleep_until(pulse_at) => Ok(false),
        changed = rx.changed() => {
            changed.map_err(|_| blocked())?;
            #[cfg(feature="lab-multi")]
            crate::activation::point("tokio.resume");
            let coalesce = Instant::now() + Duration::from_millis(15);
            sleep_until(until.min(coalesce)).await;
            #[cfg(feature="lab-multi")]
            crate::activation::point("tokio.coalesced");
            Ok(true)
        }
    }
}

async fn drive(
    pool: &PgPool, provider: &WorkerProvider, owner: Uuid, company: Uuid, health: &str,
    mut notices: Option<watch::Receiver<()>>, control: &mut Control,
) -> Result<()> {
    // Separate public process identity. No lease owner on the wire.
    let instance = Uuid::new_v4().to_string();
    let mut next = Instant::now();
    #[cfg(all(feature="lab",feature="lab-multi"))]
    let mut cursor=if scoped::active() {Some(scoped::recover(pool).await?)} else {None};
    #[cfg(feature="lab-multi")]
    if live::configured()? {
        if cursor.is_none() || !permitted(company) {return Err(blocked());}
        return live::drive(pool,provider,owner,company,control,health,
            notices.as_mut().ok_or_else(blocked)?).await;
    }
    let mut first = true;
    let mut retry = 100;
    loop {
        if control.stopping() { return Ok(()); }
        // Arm *before* the snapshot. A commit during or after the read
        // remains visible to changed(), even if it precedes the await.
        if let Some(rx) = &mut notices {
            rx.borrow_and_update();
            #[cfg(feature="lab-multi")]
            crate::activation::point("tokio.scan");
        }
        // Keep the first admission lock as the health observer's start fence.
        let task = step(pool, provider, owner, company, notices.is_some() && !first, control,
            #[cfg(all(feature="lab",feature="lab-multi"))] &mut cursor,
        );
        #[cfg(feature="lab-multi")]
        let task=crate::activation::root("worker.step",task);
        let state = match task.await {
            Ok(step) => step,
            Err(e) => {
                control.unavailable();
                eprintln!("worker: {}", e.code);
                sleep(Duration::from_millis(500)).await;
                continue;
            }
        };
        if control.stopping() { return Ok(()); }
        first = false;
        // No independent "healthy" task while an operation is blocked,
        // failing, or waiting on its first admission lock.
        if !matches!(state, Step::Wait(_)) {
            pulse(pool, health, &instance, &mut next, control).await;
        }
        match state {
            Step::Worked => retry = 100,
            Step::Empty if notices.is_none() => sleep(Duration::from_millis(100)).await,
            Step::Empty => {
                // SKIP LOCKED race / unavailable MR journal. Bound retries
                // even when another worker keeps notifying this process.
                sleep(Duration::from_millis(retry + rand::random::<u64>() % 100)).await;
                retry = (retry * 2).min(500);
            }
            Step::Wait(until) => {
                retry = 100;
                let rx = notices.as_mut().ok_or_else(blocked)?;
                loop {
                    tokio::select! {
                        biased;
                        _ = control.stopped() => return Ok(()),
                        result = wait_for_work(rx, until, next) => if result? { break; },
                    }
                    let signal = pulse(pool, health, &instance, &mut next, control);
                    if tokio::time::timeout_at(until, signal).await.is_err() {
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_poll_rolls_back() {
        assert!(matches!(events(None), Ok(true)));
        assert!(matches!(events(Some("events")), Ok(true)));
        assert!(matches!(events(Some("poll")), Ok(false)));
        for invalid in ["", "false", "POLL", "events "] {
            assert!(events(Some(invalid)).is_err());
        }
    }

    #[test]
    fn only_a_confirmed_empty_partition_gets_ten_seconds() {
        assert_eq!(delay(None), Duration::from_secs(10));
        for overdue in [i64::MIN, -1, 0] {
            assert_eq!(delay(Some(overdue)), Duration::ZERO);
        }
        assert_eq!(delay(Some(1)), Duration::from_millis(1));
        assert_eq!(delay(Some(7999)), Duration::from_millis(7999));
        assert_eq!(delay(Some(8000)), Duration::from_secs(8));
        assert_eq!(delay(Some(i64::MAX)), SWEEP);
        assert!(SWEEP + Duration::from_millis(500 + 599) < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn elapsed_query_time_is_charged_and_expiry_precedes_a_pulse() {
        let (tx, mut rx) = watch::channel(());
        let after = Instant::now();
        let start = after - Duration::from_secs(4);
        assert_eq!(deadline(start, None), Some(after + Duration::from_secs(6)));
        assert_eq!(deadline(start, Some(8000)), Some(after + Duration::from_secs(4)));
        assert_eq!(deadline(start, Some(0)), None);
        tx.send_replace(());
        let expired = deadline(after - EMPTY_SWEEP, None).unwrap();
        assert!(matches!(wait_for_work(&mut rx, expired, after).await, Ok(true)));
        let future = deadline(after, None).unwrap();
        assert!(matches!(wait_for_work(&mut rx, future, after).await, Ok(false)));
        assert!(rx.has_changed().unwrap());
    }

    #[tokio::test]
    async fn registration_and_reconnection_interrupt_an_empty_wait() {
        let (tx, mut rx) = watch::channel(());
        for _ in 0..2 {
            rx.borrow_and_update();
            let start = Instant::now();
            tx.send_replace(());
            let wait = wait_for_work(&mut rx, deadline(start, None).unwrap(), start + PULSE);
            assert!(matches!(timeout(Duration::from_secs(1), wait).await, Ok(Ok(true))));
        }
    }

    #[tokio::test]
    async fn commits_between_snapshot_and_sleep_are_coalesced_not_lost() {
        let (tx, mut rx) = watch::channel(());
        rx.borrow_and_update();
        for _ in 0..10_000 {
            tx.send_replace(());
        }
        timeout(Duration::from_secs(1), rx.changed()).await.unwrap().unwrap();
        assert!(!rx.has_changed().unwrap());
        tx.send_replace(());
        assert!(rx.has_changed().unwrap());
    }
}
