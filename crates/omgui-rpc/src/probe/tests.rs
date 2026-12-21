use super::*;
use std::time::Duration;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

fn count(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

async fn wait_for(path: &Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !path.exists() { tokio::time::sleep(Duration::from_millis(5)).await; }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {}", path.display()));
}

fn root(dir: &Path) -> String { dir.display().to_string().replace('\\', "/") }

#[tokio::test]
async fn probe_reports_missing_ready_and_failing_executables() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, bad) = (dir.path().join("ok"), dir.path().join("bad"));
    omgui_exec::exec::write_executable(&ok, "#!/bin/sh\necho \"fake 4.5.6\"\n").unwrap();
    omgui_exec::exec::write_executable(&bad, "#!/bin/sh\necho 'bad flag' >&2\nexit 3\n").unwrap();
    assert_eq!(probe(Path::new("omgui-no-such-harness"), &[]).await.status, AvailabilityStatus::NotInstalled);
    let ready = probe(&ok, &["--version"]).await;
    let resolved = omgui_exec::program::resolve(&ok);
    assert_eq!((ready.version.as_deref(), ready.executable.as_deref()), (Some("4.5.6"), Some(resolved.as_path())));
    let failed = probe(&bad, &["--version"]).await;
    assert_eq!(failed.status, AvailabilityStatus::Failed);
    assert!(failed.detail.unwrap().contains("bad flag"));
}

#[cfg(windows)]
#[tokio::test]
async fn probe_finds_and_runs_a_cmd_shim_on_path() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fake-npm-cli.cmd"), "@echo off\r\necho fake-npm-cli 7.8.9\r\n").unwrap();
    let path = std::env::join_paths([dir.path()]).unwrap();
    let found = omgui_exec::program::which_in(Path::new("fake-npm-cli"), Some(&path), None).unwrap();
    assert_eq!(found, dir.path().join("fake-npm-cli.cmd"));
    let ready = probe(&found, &["--version"]).await;
    assert!(ready.is_ready(), "{ready:?}");
    assert_eq!(ready.version.as_deref(), Some("7.8.9"));
}

#[tokio::test]
async fn probes_share_concurrent_processes_by_executable_and_args_and_refresh_after() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("probe");
    let root = root(dir.path());
    omgui_exec::exec::write_executable(&exe, format!(r#"#!/bin/sh
printf 'x' >> "{root}/count-$1"
: > "{root}/started-$1"
while [ ! -f "{root}/release-$1" ]; do sleep 0.02; done
echo "fake 2.3.4"
"#)).unwrap();
    let release = async {
        wait_for(&dir.path().join("started---version")).await;
        wait_for(&dir.path().join("started---mode")).await;
        std::fs::write(dir.path().join("release---version"), "").unwrap();
        std::fs::write(dir.path().join("release---mode"), "").unwrap();
    };
    let (version, duplicate, mode, ()) = tokio::join!(
        probe(&exe, &["--version"]),
        probe(&exe, &["--version"]),
        probe(&exe, &["--mode"]),
        release,
    );
    assert!(version.is_ready() && duplicate.is_ready() && mode.is_ready(), "{version:?} {duplicate:?} {mode:?}");
    assert_eq!(version, duplicate);
    assert_eq!(count(&dir.path().join("count---version")), 1, "same executable and args share one process");
    assert_eq!(count(&dir.path().join("count---mode")), 1, "different args run independently");

    let refreshed = probe(&exe, &["--version"]).await;
    assert_eq!(refreshed.version.as_deref(), Some("2.3.4"));
    assert_eq!(count(&dir.path().join("count---version")), 2, "completed probes are not cached");
}

#[tokio::test]
async fn probe_flights_share_concurrent_probes_and_retry_after_completion() {
    check_shared_probe(Ok(7)).await;
}

#[tokio::test]
async fn probe_flights_share_failed_probes_and_retry_after_completion() {
    check_shared_probe(Err("bad flag")).await;
}

async fn counted<T>(calls: &AtomicUsize, gate: Option<&Notify>, result: T) -> T {
    calls.fetch_add(1, Ordering::SeqCst);
    if let Some(gate) = gate { gate.notified().await; }
    result
}

fn park<F: Future>(future: F) -> std::pin::Pin<Box<F>> {
    use futures::FutureExt;
    let mut future = Box::pin(future);
    assert!(future.as_mut().now_or_never().is_none());
    future
}

async fn check_shared_probe(outcome: Result<u32, &'static str>) {
    let flights = ProbeFlights::default();
    let calls = AtomicUsize::new(0);
    let gate = Notify::new();
    let leader = park(flights.run("same", counted(&calls, Some(&gate), outcome)));
    let follower = park(flights.run("same", counted(&calls, None, Ok(99))));
    assert_eq!(calls.load(Ordering::SeqCst), 1, "only the leader polls its probe future");
    gate.notify_one();
    assert_eq!(tokio::join!(leader, follower), (outcome, outcome));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let refreshed = flights.run("same", counted(&calls, None, Ok(11))).await;
    assert_eq!(refreshed, Ok(11));
    assert_eq!(calls.load(Ordering::SeqCst), 2, "completed results are not cached");
}

#[tokio::test]
async fn probe_flights_keep_different_keys_independent() {
    let flights = ProbeFlights::<&str, u32>::default();
    let calls = AtomicUsize::new(0);
    let (first_gate, second_gate) = (Notify::new(), Notify::new());
    let first = park(flights.run("first", counted(&calls, Some(&first_gate), 1)));
    let second = park(flights.run("second", counted(&calls, Some(&second_gate), 2)));
    assert_eq!(calls.load(Ordering::SeqCst), 2, "different keys elect separate leaders");
    first_gate.notify_one();
    second_gate.notify_one();
    assert_eq!(tokio::join!(first, second), (1, 2));
}

#[tokio::test]
async fn probe_flights_cancellation_releases_key_and_follower_retries() {
    let flights = ProbeFlights::<&str, u32>::default();
    let calls = AtomicUsize::new(0);
    let blocked = Notify::new();
    let leader = park(flights.run("key", counted(&calls, Some(&blocked), 0)));
    let follower = park(flights.run("key", counted(&calls, None, 42)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(leader);
    let result = tokio::time::timeout(Duration::from_secs(5), follower).await.unwrap();
    assert_eq!(result, 42, "the follower retries with its own unpolled future");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let next = flights.run("key", counted(&calls, None, 43)).await;
    assert_eq!(next, 43, "cancellation released the key");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_parked_follower_does_not_block_a_new_probe_after_cancellation() {
    let flights = ProbeFlights::<&str, u32>::default();
    let first = park(flights.run("key", std::future::pending()));
    let parked = park(flights.run("key", async { 2 }));
    drop(first);
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), flights.run("key", async { 3 })).await.unwrap(), 3);
    assert_eq!(parked.await, 2);
}

#[test]
fn probes_can_run_on_another_thread_with_a_send_only_key() {
    fn assert_send(_: impl Send) {}
    let key = std::marker::PhantomData::<std::cell::Cell<u8>>;
    assert_send(ProbeFlights::default().run(key, async {}));
}
