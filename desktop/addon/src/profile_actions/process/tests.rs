#[test]
fn output_tail_keeps_the_final_meaningful_line() {
    let mut tail = Tail::default();
    tail.push(b"previous\r\n  final");
    tail.push(b" line  \r\n \t\n");
    assert_eq!(tail.finish().as_deref(), Some("final line"));

    let mut tail = Tail::default();
    tail.push(&[b'x'; LINE_LIMIT / 2]);
    tail.push(&[b'x'; LINE_LIMIT / 2]);
    tail.push(b"end");
    let line = tail.finish().unwrap();
    assert!(line.starts_with('…') && line.ends_with("end"));
    assert_eq!(line.strip_prefix('…').unwrap().len(), LINE_LIMIT);
}

async fn assert_stopped(
    dir: tempfile::TempDir, reason: &str,
    run: impl AsyncFnOnce(PathBuf, String) -> Result<Option<String>, String>,
) {
    let script = if cfg!(windows) {
        "cmd /d /c \"ping -n 3 127.0.0.1 >nul & echo x> marker\""
    } else {
        "(sleep 1; touch marker) & wait"
    };
    let started = std::time::Instant::now();
    let result = run(dir.path().to_path_buf(), script.into()).await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "process was not stopped: {elapsed:?}");
    let error = result.expect_err("expected process termination");
    assert!(error.contains(reason), "{error}");
    assert!(error.contains(script), "{error}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!dir.path().join("marker").exists(), "grandchild survived: {reason}");
}

#[tokio::test]
async fn timeout_stops_long_running_process_and_reports_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert_stopped(dir, "timeout after 150 milliseconds", async |cwd, script| {
        run_with_timeout(cwd, script, Duration::from_millis(150), std::future::pending()).await
    }).await;
}

#[tokio::test]
async fn cancellation_stops_the_process_without_waiting_for_the_timeout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (stop, cancelled) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        stop.send_replace(true);
    });
    assert_stopped(dir, "was stopped", async |cwd, script| run_cancellable(cwd, script, cancelled).await).await;
}
