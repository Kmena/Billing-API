use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::{signal::unix::Signal, time::{Instant, sleep}};

const MARKER: &str = "/tmp/billing-worker.ready";

pub(super) struct Progress {
    start: Instant,
    valid_until_ns: AtomicU64,
    draining: AtomicBool,
    lab_marker: bool,
}

impl Progress {
    pub(super) fn new(worker: bool) -> Self {
        let lab_marker = worker && delivery::simulation()
            && env::var("BILLING_LAB_HEALTH").as_deref() == Ok("1");
        if lab_marker { let _ = std::fs::remove_file(MARKER); }
        Self {
            start: Instant::now(),
            // The API-only process and pilot have no local consumer.
            valid_until_ns: AtomicU64::new(if worker { 0 } else { u64::MAX }),
            draining: AtomicBool::new(false),
            lab_marker,
        }
    }

    pub(super) fn open(&self) -> bool {
        self.open_at(Instant::now())
    }

    fn nanos(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.start).as_nanos().try_into().unwrap_or(u64::MAX)
    }

    fn open_at(&self, now: Instant) -> bool {
        self.nanos(now) < self.valid_until_ns.load(Ordering::Acquire)
            && !self.draining.load(Ordering::Acquire)
    }

    fn confirm(&self, at: Instant) {
        let now = self.nanos(at);
        let deadline = now.saturating_add(10_000_000_000);
        if self.valid_until_ns.swap(deadline, Ordering::AcqRel) <= now {
            eprintln!("billing: worker active");
        }
    }

    pub(super) fn drain(&self) {
        self.draining.store(true, Ordering::Release);
    }

    fn down(&self) {
        self.valid_until_ns.store(0, Ordering::Release);
        if self.lab_marker { let _ = std::fs::remove_file(MARKER); }
    }

    fn pulse(&self, instance: &str) {
        let confirmed = Instant::now();
        if self.lab_marker {
            // Private tmpfs, never a host-provided path. Refuse symlinks.
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let write = || -> std::io::Result<()> {
                let pending = "/tmp/.billing-worker.next";
                let _ = std::fs::remove_file(pending);
                let mut file = std::fs::OpenOptions::new()
                    .write(true).create_new(true).mode(0o600).open(pending)?;
                file.write_all(instance.as_bytes())?;
                std::fs::rename(pending, MARKER)
            };
            if write().is_err() {
                self.down();
                eprintln!("billing: worker heartbeat unavailable");
                return;
            }
        }
        self.confirm(confirmed);
    }
}

#[cfg_attr(feature="lab-multi", derive(Clone))]
pub(crate) struct Control {
    halt: watch::Receiver<bool>,
    progress: Arc<Progress>,
}

impl Control {
    pub(crate) fn unmanaged() -> (watch::Sender<bool>, Self) {
        let (tx, halt) = watch::channel(false);
        (tx, Self { halt, progress: Arc::new(Progress::new(false)) })
    }
    pub(crate) fn stopping(&self) -> bool {
        *self.halt.borrow() || self.progress.draining.load(Ordering::Acquire)
    }
    pub(crate) async fn stopped(&mut self) {
        if !self.stopping() { let _ = self.halt.changed().await; }
    }
    pub(crate) fn pulse(&self, instance: &str) {
        if !self.stopping() { self.progress.pulse(instance); }
    }
    pub(crate) fn unavailable(&self) { self.progress.down(); }
}

async fn fail(signal: &mut Option<Signal>) {
    if let Some(signal) = signal {
        if signal.recv().await.is_some() { return; }
    }
    std::future::pending().await
}

pub(super) async fn run(
    worker: delivery::Processor, pool: sqlx::PgPool, progress: Arc<Progress>,
    mut stop: watch::Receiver<bool>, mut failure: Option<Signal>,
) -> Result<()> {
    let worker = Arc::new(worker);
    let mut backoff = 2;
    while !*stop.borrow() {
        let started = Instant::now();
        let (halt, flag) = watch::channel(false);
        let control = Control { halt: flag, progress: progress.clone() };
        let engine = worker.clone();
        let db = pool.clone();
        let mut task = tokio::spawn(async move { engine.drive(&db, control).await });
        tokio::select! {
            biased;
            _ = stop.changed() => {
                halt.send_replace(true);
                let result = task.await;
                progress.down();
                pool.close().await;
                return if matches!(result, Ok(Ok(()))) { Ok(()) } else { Err("Worker did not drain") };
            }
            _ = &mut task => {}
            _ = fail(&mut failure) => {
                // A LAB-only recoverable exit between phases. It never
                // cancels an external call or starts a second lease holder.
                progress.down();
                halt.send_replace(true);
                let _ = task.await;
            }
        }
        progress.down();
        if *stop.borrow() { break; }
        if started.elapsed() >= Duration::from_secs(60) { backoff = 2; }
        eprintln!("billing: worker unavailable, retry in {backoff}s");
        tokio::select! {
            _ = stop.changed() => break,
            _ = sleep(Duration::from_secs(backoff)) => (),
        }
        backoff = (backoff * 2).min(30);
    }
    progress.down();
    pool.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_consumer_loses_admission_at_ten_seconds() {
        let guard = Progress::new(true);
        let t = guard.start + Duration::from_secs(3);
        let limit = t + Duration::from_secs(10);
        assert!(!guard.open_at(t));
        guard.confirm(t);
        assert!(guard.open_at(t));
        assert!(guard.open_at(limit - Duration::from_nanos(1)));
        assert!(!guard.open_at(limit));
        assert!(!guard.open_at(limit + Duration::from_secs(1)));
        guard.confirm(limit + Duration::from_secs(2));
        assert!(guard.open_at(limit + Duration::from_secs(3)));
        guard.down();
        assert!(!guard.open_at(limit + Duration::from_secs(3)));
        guard.confirm(limit + Duration::from_secs(4));
        assert!(guard.open_at(limit + Duration::from_secs(4)));
        guard.drain();
        guard.confirm(limit + Duration::from_secs(5));
        assert!(!guard.open_at(limit + Duration::from_secs(5)));
        let independent = Progress::new(false);
        assert!(independent.open_at(independent.start + Duration::from_secs(86400)));
        independent.drain();
        assert!(!independent.open());
    }

    #[tokio::test]
    async fn drain_is_irreversible_and_interrupts_idle_wait() {
        let (halt, mut control) = Control::unmanaged();
        control.unavailable();
        assert!(!control.progress.open());
        control.pulse("synthetic");
        assert!(control.progress.open());
        halt.send_replace(true);
        control.stopped().await;
        control.progress.drain();
        control.pulse("late");
        assert!(!control.progress.open());
    }
}
