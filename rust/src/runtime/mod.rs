//! One composition root for the three runtime roles and legacy commands.
mod http;
mod supervisor;
pub(crate) use supervisor::Control;

use crate::emission::delivery;
use sqlx::postgres::PgPoolOptions;
use std::{env, sync::{Arc, OnceLock}, time::Duration};
use tokio::{signal::unix::{SignalKind, signal}, sync::watch, task::JoinSet};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Entry { Billing, Read, Worker }

impl Entry {
    pub fn packaged() -> Self {
        let executable = env::args_os().next().unwrap_or_default();
        match std::path::Path::new(&executable).file_name().and_then(|v| v.to_str()) {
            Some("billing-read") => Self::Read,
            Some("billing-worker") => Self::Worker,
            _ => Self::Billing,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode { Standalone, Api, Worker, Pilot, Preflight }

impl Mode {
    fn http(self) -> bool { matches!(self, Self::Standalone | Self::Api | Self::Pilot) }
    fn worker(self) -> bool { matches!(self, Self::Standalone | Self::Worker) }
    fn writable(self) -> bool { matches!(self, Self::Standalone | Self::Api) }

    fn parse(entry: Entry, args: &[&str], configured: Option<&str>) -> Result<Self> {
        let invalid = "Invalid billing role or arguments";
        match entry {
            Entry::Read => match (args, configured) {
                ([], Some("api")) => Ok(Self::Api),
                ([], None | Some("read")) => Ok(Self::Pilot),
                _ => Err(invalid),
            },
            // Legacy VT05 invokes both pinned commands with one environment.
            // The worker executable has never opened the HTTP server.
            Entry::Worker => match (args, configured) {
                ([], None | Some("worker" | "api")) => Ok(Self::Worker),
                (["--preflight-read-only"], None | Some("worker" | "api")) => Ok(Self::Preflight),
                _ => Err(invalid),
            },
            Entry::Billing => match (args, configured) {
                ([] | ["standalone"], None | Some("standalone")) => Ok(Self::Standalone),
                (["api"], None | Some("api")) => Ok(Self::Api),
                (["worker"], None | Some("worker")) => Ok(Self::Worker),
                (["worker", "--preflight-read-only"], None | Some("worker")) => Ok(Self::Preflight),
                _ => Err(invalid),
            },
        }
    }
}

static MODE: OnceLock<Mode> = OnceLock::new();

// Preserve the original API restrictions when both roles are co-located.
// In-process legacy tools do not start this composition root.
pub(crate) fn writing_api() -> bool {
    MODE.get().map_or_else(
        || env::var("BILLING_PROCESS").as_deref() == Ok("api"),
        |mode| mode.writable(),
    )
}

fn option(name: &str) -> Result<Option<String>> {
    match env::var(name) {
        Ok(s) => Ok(Some(s)),
        Err(env::VarError::NotPresent) => Ok(None),
        _ => Err("Invalid process configuration"),
    }
}

fn fault(mode: Mode, option: Option<&str>, simulation: bool) -> Result<bool> {
    match (mode, option) {
        (_, None) => Ok(false),
        (Mode::Standalone, Some("usr1")) if cfg!(feature = "lab") && simulation => Ok(true),
        _ => Err("Invalid worker fault configuration"),
    }
}

pub async fn start(entry: Entry) -> Result<()> {
    std::panic::set_hook(Box::new(|_| eprintln!("billing: runtime task panic")));
    let args = env::args_os().skip(1).map(|arg|
        arg.into_string().map_err(|_| "Invalid arguments")).collect::<Result<Vec<_>>>()?;
    let mode = Mode::parse(
        entry, &args.iter().map(String::as_str).collect::<Vec<_>>(),
        option("BILLING_PROCESS")?.as_deref(),
    )?;
    let inject = fault(mode, option("BILLING_LAB_WORKER_FAULT")?.as_deref(), delivery::simulation())?;
    if mode == Mode::Preflight {
        #[cfg(feature = "lab")]
        return Err("Native worker required");
        #[cfg(not(feature = "lab"))]
        return delivery::preflight_read_only().await.map_err(|_| "Preflight blocked");
    }
    if mode.worker() && ["BILLING_PREFLIGHT_SIGNED_SHA256", "BILLING_PREFLIGHT_RESPONSE_SHA256"]
        .iter().any(|k| env::var_os(k).is_some()) {
        return Err("Explicit preflight mode required");
    }
    if mode != Mode::Pilot && !delivery::enabled() {
        return Err("Explicit fiscal transport required");
    }

    MODE.set(mode).map_err(|_| "Process already configured")?;
    #[cfg(feature="lab-multi")]
    crate::activation::start(match mode {Mode::Api=>"api",Mode::Worker=>"worker",_=>"other"})?;
    let url = env::var("DATABASE_URL").map_err(|_| "Missing DATABASE_URL")?;
    let mut term = signal(SignalKind::terminate()).map_err(|_| "Cannot handle SIGTERM")?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(|_| "Cannot handle SIGINT")?;
    let failure = if inject {
        Some(signal(SignalKind::user_defined1()).map_err(|_| "Cannot handle LAB signal")?)
    } else { None };
    let health = Arc::new(supervisor::Progress::new(mode.worker()));
    let (stop, draining) = watch::channel(false);
    let mut tasks = JoinSet::new();

    // Finish validating and binding every requested role before starting any.
    let processor = if mode.worker() {
        let worker = delivery::Processor::new().map_err(|_| "Worker configuration invalid")?;
        let options = PgPoolOptions::new().max_connections(5);
        #[cfg(feature="lab-multi")]
        let options = crate::activation::observer(options);
        let config = url.parse::<sqlx::postgres::PgConnectOptions>().map_err(|_|"Database unavailable")?;
        #[cfg(feature="lab-multi")]
        let config = if option("BILLING_LAB_JOIN_ONE")?.as_deref()==Some("1") {
            if mode!=Mode::Worker || !crate::access::invoice_lab::enabled()
                || option("BILLING_PROCESS")?.as_deref()!=Some("worker") {
                return Err("LAB worker required");
            }
            config.options([("join_collapse_limit","1")])
        } else {config};
        let pool = options.connect_with(config).await.map_err(|_| "Database unavailable")?;
        #[cfg(feature="lab-multi")]
        if option("BILLING_LAB_JOIN_ONE")?.as_deref()==Some("1") {
            if sqlx::query_scalar::<_, String>("SHOW join_collapse_limit").fetch_one(&pool)
                .await.ok().as_deref()!=Some("1") {return Err("LAB planning option rejected");}
            eprintln!("BA01_PLAN worker join_collapse_limit=1");
        }
        Some((worker, pool))
    } else { None };
    if mode.http() {
        let server = http::Server::bind(&url, mode.writable(), health.clone()).await?;
        tasks.spawn(server.serve(draining.clone()));
    }
    if let Some((worker, pool)) = processor {
        tasks.spawn(supervisor::run(worker, pool, health.clone(), draining, failure));
    }

    let mut result = tokio::select! {
        _ = term.recv() => Ok(()),
        _ = interrupt.recv() => Ok(()),
        _ = tasks.join_next() => Err("Required billing role stopped"),
    };
    health.drain();
    stop.send_replace(true);
    eprintln!("billing: draining");
    let drain = async {
        while let Some(done) = tasks.join_next().await {
            if !matches!(done, Ok(Ok(()))) { result = Err("Billing drain failed"); }
        }
    };
    // Never treat a timeout as proof that a network write was cancelled.
    // Durable in-flight reservations retain their normal expiry and fencing.
    tokio::time::timeout(Duration::from_secs(135), drain).await
        .map_err(|_| "Drain timeout, reconciliation required")?;
    eprintln!("billing: stopped");
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_are_explicit_and_never_expand_legacy_commands() {
        for (args, mode, api, writes, worker) in [
            (&[][..], Mode::Standalone, true, true, true),
            (&["standalone"][..], Mode::Standalone, true, true, true),
            (&["api"][..], Mode::Api, true, true, false),
            (&["worker"][..], Mode::Worker, false, false, true),
            (&["worker","--preflight-read-only"][..], Mode::Preflight, false, false, false),
        ] {
            let selected = Mode::parse(Entry::Billing, args, None).unwrap();
            assert_eq!((selected, selected.http(), selected.writable(), selected.worker()),
                       (mode, api, writes, worker));
        }
        assert_eq!(Mode::parse(Entry::Read, &[], None), Ok(Mode::Pilot));
        assert_eq!(Mode::parse(Entry::Read, &[], Some("api")), Ok(Mode::Api));
        assert_eq!(Mode::parse(Entry::Worker, &[], Some("api")), Ok(Mode::Worker));
        assert_eq!(Mode::parse(Entry::Worker, &["--preflight-read-only"], None), Ok(Mode::Preflight));
        assert!(Mode::parse(Entry::Billing, &[], Some("worker")).is_err());
        for args in [&["worker","api"][..], &["API"], &["--unknown"], &["api","--preflight-read-only"]] {
            assert!(Mode::parse(Entry::Billing, args, None).is_err());
        }
        assert!(Mode::parse(Entry::Billing, &["api"], Some("worker")).is_err());
        assert!(Mode::parse(Entry::Read, &["worker"], None).is_err());
    }

    #[test]
    fn fault_injection_is_standalone_lab_only() {
        for mode in [Mode::Api, Mode::Worker, Mode::Pilot, Mode::Preflight, Mode::Standalone] {
            assert_eq!(fault(mode, None, true), Ok(false));
            assert!(fault(mode, Some("usr1"), false).is_err());
            assert!(fault(mode, Some("bad"), true).is_err());
            assert_eq!(fault(mode, Some("usr1"), true).is_ok(),
                       cfg!(feature = "lab") && mode == Mode::Standalone);
        }
    }
}
