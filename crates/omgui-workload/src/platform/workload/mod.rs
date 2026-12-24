use crate::{Control, Owner, Protection, Snapshot, TaskBudget};
#[cfg(any(windows, target_os = "linux"))]
use crate::{Group, Limits};
use std::io;
#[cfg(not(any(windows, target_os = "linux")))]
use std::process::Command;

#[cfg(any(windows, target_os = "linux"))]
mod policy {
    use super::{Owner, Protection, Snapshot, backend::Manager, pressure_status};
    use std::sync::OnceLock;

    static MANAGER: OnceLock<Result<Manager, String>> = OnceLock::new();

    pub(super) fn manager() -> Option<&'static Manager> {
        MANAGER.get()?.as_ref().ok()
    }

    pub fn init() -> Protection {
        match MANAGER.get_or_init(|| Manager::new().map_err(|e| format!("{}: {e}", Manager::INIT_ERROR))) {
            Ok(manager) => {
                pressure_status();
                Protection::Active(manager.live_limits())
            }
            Err(reason) => Protection::Unavailable(reason.clone()),
        }
    }

    pub fn shutdown() {
        if let Some(manager) = manager() { manager.shutdown(); }
    }

    pub fn snapshot() -> Snapshot {
        match MANAGER.get() {
            Some(Ok(manager)) => manager.snapshot().unwrap_or_else(|e| Snapshot::unavailable(format!("{}: {e}", Manager::SNAPSHOT_ERROR))),
            Some(Err(reason)) => Snapshot::unavailable(reason),
            None => Snapshot::default(),
        }
    }

    pub(super) const MIB: u64 = 1024 * 1024;
    pub(super) const SESSION: u64 = 256 * MIB;
    pub(super) const JOB: u64 = 32 * MIB;

    pub(super) fn analyzer(total: u64) -> u64 { (total / 5).clamp(512 * MIB, 6144 * MIB) }

    pub(super) fn estimate(owner: &Owner, is_analyzer: bool, total: u64) -> u64 {
        if is_analyzer { return analyzer(total); }
        match owner {
            Owner::Session(_) => SESSION,
            Owner::Job(label) if label.starts_with("Jam: ") => SESSION,
            Owner::Job(_) | Owner::Terminal { .. } => JOB,
        }
    }

    pub(super) fn cpu_percent(cores: u64, memory_max: u64) -> u64 {
        ((cores * 3 / 4).min((memory_max >> 30).max(1)) * 100).max(50)
    }

    pub(super) fn instance_pids() -> u64 { configured_pids("OMGUI_INSTANCE_PIDS_MAX", 8192) }

    pub(super) fn workload_pids(tasks: u64) -> u64 {
        configured_pids("OMGUI_WORKLOAD_PIDS_MAX", 1024).min((tasks / 2).max(1))
    }

    fn configured_pids(name: &str, fallback: u64) -> u64 {
        let Ok(value) = std::env::var(name) else { return fallback };
        value.parse::<u32>().ok().filter(|n| *n > 0).map(u64::from).unwrap_or_else(|| {
            eprintln!("Ignoring invalid {name}; using {fallback}");
            fallback
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub tasks: u64,
    pub memory: u64,
    pub resident: u64,
    pub cpu_usec: u64,
    pub task_limit_hits: u64,
    pub memory_throttles: u64,
    #[cfg(windows)]
    pub memory_limit_hits: u64,
    pub oom_kills: u64,
}

pub use backend::{Enrollment, analyzer_admission, control, enroll, recent_memory, task_budget};
#[cfg(any(windows, target_os = "linux"))]
pub use policy::{init, shutdown, snapshot};
#[cfg(not(any(windows, target_os = "linux")))]
pub use backend::{init, shutdown, snapshot};
#[cfg(target_os = "linux")]
pub use backend::{budget::marker as launch_marker, join_terminal, tracked_child};

mod pressure;

pub use pressure::{
    PressureReadings, PressureReason, PressureScope, PressureSignals, PressureState, PressureStatus, PressureThresholds,
    PressureTransition, pressure_status,
};

mod launch;
pub use launch::{AnalyzerReservation, Tracked, track, track_analyzer, track_tokio};

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod backend;
#[cfg(windows)]
#[path = "windows.rs"]
mod backend;

#[cfg(not(any(windows, target_os = "linux")))]
mod backend {
    use super::*;

    const REASON: &str = "Local process limits are available only on Linux with a delegated systemd user session";

    pub struct Enrollment { _private: () }
    impl Enrollment {
        pub(super) fn attach(self, _: &mut Command) -> io::Result<()> { Ok(()) }
    }

    pub fn analyzer_admission() -> io::Result<()> { Ok(()) }
    pub fn recent_memory() -> Vec<crate::MemorySample> { Vec::new() }
    pub fn init() -> Protection { Protection::Unavailable(REASON.into()) }
    pub fn shutdown() {}
    pub fn snapshot() -> Snapshot { Snapshot::unavailable(REASON) }
    pub fn task_budget() -> Option<TaskBudget> { None }
    pub fn control(_: u64, _: Control) -> io::Result<()> { Err(io::Error::new(io::ErrorKind::Unsupported, REASON)) }
    pub fn enroll(_: Owner) -> io::Result<Option<Enrollment>> { Ok(None) }
}
