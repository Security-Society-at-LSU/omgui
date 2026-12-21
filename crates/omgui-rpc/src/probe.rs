use omgui_harness_api::{Availability, AvailabilityStatus};
use std::collections::HashMap;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use omgui_exec::exec;
use omgui_util_api::LockExt;
use tokio::sync::watch;

pub async fn probe(program: &Path, version_args: &[&str]) -> Availability {
    let Some(executable) = omgui_exec::program::which(program) else {
        return Availability::unavailable(AvailabilityStatus::NotInstalled, format!("`{}` not found", program.display()));
    };
    let key = (executable.clone(), version_args.iter().copied().map(str::to_owned).collect());
    PROBES.run(key, async {
        match exec::probe_cli(&executable, version_args, Availability::PROBE_TIMEOUT).await {
            Ok(stdout) => Availability::ready(Some(executable), exec::parse_version(&stdout)),
            Err(err) => Availability { executable: Some(executable), ..Availability::unavailable(AvailabilityStatus::Failed, err.to_string()) },
        }
    }).await
}

type ProbeKey = (PathBuf, Vec<String>);
static PROBES: LazyLock<ProbeFlights<ProbeKey, Availability>> = LazyLock::new(ProbeFlights::default);

pub struct ProbeFlights<K, V> {
    entries: Mutex<HashMap<K, watch::Receiver<Option<V>>>>,
}

impl<K, V> Default for ProbeFlights<K, V> {
    fn default() -> Self { Self { entries: Default::default() } }
}

impl<K: Clone + Eq + Hash, V: Clone + Send + Sync> ProbeFlights<K, V> {
    pub async fn run(&self, key: K, probe: impl Future<Output = V>) -> V {
        let tx = loop {
            let mut rx = {
                let mut entries = self.entries.locked();
                let Some(rx) = entries.get(&key) else {
                    let (tx, rx) = watch::channel(None);
                    entries.insert(key.clone(), rx);
                    break tx;
                };
                rx.clone()
            };
            if rx.changed().await.is_ok() && let Some(value) = rx.borrow().clone() {
                return value;
            }
        };
        let leader = scopeguard::guard(tx, move |_tx| {
            self.entries.locked().remove(&key);
        });
        let value = probe.await;
        leader.send_replace(Some(value.clone()));
        value
    }
}

#[cfg(test)]
mod tests;
