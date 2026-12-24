#[cfg(unix)]
use tokio::process::Command;
use super::*;
use crate::park;
use serde_json::json;
use tokio::io::AsyncReadExt;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt as _;
#[cfg(windows)]
use std::os::windows::process::ExitStatusExt as _;
use std::sync::atomic::AtomicBool;
use std::task::{Context, Poll, Wake, Waker};

const FRAMING: crate::jsonrpc::JsonRpc2 = crate::jsonrpc::JsonRpc2 { header: false };

fn failed_process(code: u8, stderr: &str) -> Exit {
    #[cfg(unix)]
    let status = ExitStatus::from_raw(i32::from(code) << 8);
    #[cfg(windows)]
    let status = ExitStatus::from_raw(u32::from(code));
    Exit { status: Some(status), stderr: stderr.into(), stream_failure: None, cause: ExitCause::Other }
}

fn assert_exit(expected: &Exit, error: RpcError) {
    let RpcError::Exited { status, stderr, stream_failure, cause } = error else {
        panic!("expected an exit error, got {error:?}");
    };
    assert_eq!(status, expected.status);
    assert_eq!(stderr, expected.stderr);
    assert_eq!(stream_failure, expected.stream_failure);
    assert_eq!(cause, expected.cause);
}

struct WakeFlag(AtomicBool, std::sync::Weak<Core>);

impl Wake for WakeFlag {
    fn wake(self: Arc<Self>) {
        assert!(self.1.upgrade().unwrap().state.try_lock().is_ok(), "RPC must release state before waking a caller");
        self.0.store(true, Ordering::Relaxed);
    }
}

#[tokio::test]
async fn replies_wake_callers_outside_the_state_lock() {
    let (core, _frames) = Core::channel(FRAMING);
    let mut pending = std::pin::pin!(core.begin_request_as(json!("current"), "test", Json::Null).unwrap());
    let wake = Arc::new(WakeFlag(AtomicBool::new(false), Arc::downgrade(&core)));
    let waker = Waker::from(wake.clone());
    assert!(pending.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());
    let inbound = Arc::new(wire::WireCall::default());
    core.dispatch(br#"{"id":"current","result":"ready"}"#, &inbound).await;
    assert!(wake.0.load(Ordering::Relaxed));
    assert_eq!(pending.await.unwrap(), "ready");
}

#[test]
fn failed_writes_release_output_before_reporting_exit() {
    let exit = Arc::new(failed_process(1, "test process failed"));
    for sender_present in [false, true] {
        let (core, frames) = Core::channel(FRAMING);
        let mut pending = std::pin::pin!(core.begin_request_as(json!("pending"), "test", Json::Null).unwrap());
        let wake = Arc::new(WakeFlag(AtomicBool::new(false), Arc::downgrade(&core)));
        let waker = Waker::from(wake.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(pending.as_mut().poll(&mut cx).is_pending());

        drop(frames);
        if !sender_present {
            core.out.locked().take();
        }
        assert!(matches!(core.send(&Json::Null, true), Err(RpcError::Closed)));

        let failed_write = core.enqueue(b"null\n".to_vec(), || {
            assert!(core.out.try_lock().is_ok(), "output guard retained with sender_present={sender_present}");
            std::thread::scope(|scope| scope.spawn(|| core.exited(&exit)).join().unwrap());
            Err(core.gone())
        });
        assert_exit(&exit, failed_write.unwrap_err());
        assert_exit(&exit, core.send(&Json::Null, true).unwrap_err());
        assert!(wake.0.load(Ordering::Relaxed), "exit did not wake the pending request");
        drop(core);
        let Poll::Ready(result) = pending.as_mut().poll(&mut cx) else {
            panic!("request was still pending after exit");
        };
        assert_exit(&exit, result.unwrap_err());
    }
}

#[tokio::test(start_paused = true)]
async fn timed_out_and_aborted_requests_release_their_slots() {
    let (core, mut frames) = Core::channel(FRAMING);
    let rpc = Arc::new(StdioRpc { core, next: AtomicU64::new(0), kill: watch::channel(()).0 });
    let inbound = Arc::new(wire::WireCall::default());
    let timed = park(tokio::time::timeout(Duration::from_secs(1), rpc.request_as(json!("old"), "test", Json::Null)));
    assert!(frames.recv().await.is_some());
    assert!(rpc.core.state.locked().pending.contains_key("old"));
    assert!(timed.await.is_err());
    assert!(rpc.core.state.locked().pending.is_empty());

    let start = |id: &'static str| {
        let rpc = rpc.clone();
        tokio::spawn(async move { rpc.request_as(json!(id), "test", Json::Null).await })
    };
    let request = start("cancelled");
    assert!(frames.recv().await.is_some());
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    assert!(rpc.core.state.locked().pending.is_empty());

    let request = start("current");
    assert!(frames.recv().await.is_some());
    rpc.core.dispatch(br#"{"id":"old","result":null}"#, &inbound).await;
    rpc.core.dispatch(br#"{"id":"cancelled","result":null}"#, &inbound).await;
    assert!(!request.is_finished());
    rpc.core.dispatch(br#"{"id":"current","result":"ok"}"#, &inbound).await;
    assert_eq!(request.await.unwrap().unwrap(), "ok");
    assert!(rpc.core.state.locked().pending.is_empty());
}

#[cfg(unix)]
fn shell(script: &str, inbound: impl Inbound) -> StdioRpc {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", script]);
    StdioRpc::spawn(cmd, FRAMING, Arc::new(inbound)).unwrap()
}

#[cfg(unix)]
fn blocked_notifications(script: &str) -> (StdioRpc, mpsc::Receiver<Json>, watch::Receiver<u64>) {
    struct Notifications {
        events: mpsc::Sender<Json>,
        dispatching: watch::Sender<u64>,
    }

    #[async_trait]
    impl Inbound for Notifications {
        async fn on_notification(&self, _: &str, params: Json) {
            self.dispatching.send_replace(params.as_u64().unwrap());
            let _ = self.events.send(params).await;
        }

        async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {
            let _ = self.events.send(json!("closed")).await;
        }
    }

    let (events, received) = mpsc::channel(1);
    let (dispatching, observed) = watch::channel(0);
    (shell(script, Notifications { events, dispatching }), received, observed)
}

#[cfg(unix)]
#[tokio::test]
async fn forced_shutdown_reaps_child_while_notification_delivery_is_blocked() {
    let (rpc, mut received, mut observed) = blocked_notifications(
        r#"printf '{"method":"test","params":%s}\n' 1 2 3 4; exec sleep 10"#,
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        drop(observed.wait_for(|&last| last == 2).await.unwrap());
        assert_eq!(received.recv().await, Some(json!(1)));
        assert_eq!(received.recv().await, Some(json!(2)));

        drop(observed.wait_for(|&last| last == 4).await.unwrap());
        let status = rpc.shutdown(Duration::from_millis(20)).await.unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert!(matches!(rpc.closed().await, RpcError::Exited { cause: ExitCause::AppShutdown, .. }));
        assert!(rpc.disconnect_reason().unwrap().contains("OMGUI requested"));
        assert_eq!(received.try_recv().unwrap(), json!(3));
        assert_eq!(received.recv().await, Some(json!("closed")));
    }).await.expect("forced shutdown should reap the child without draining notifications");
}

#[cfg(unix)]
#[tokio::test]
async fn natural_child_exit_resolves_pending_requests_even_when_stdout_dispatch_is_blocked() {
    let (rpc, received, mut observed) = blocked_notifications(
        r#"read -r frame; printf '{"method":"test","params":%s}\n' 1 2; read -r finish; exit 7"#,
    );
    let error = tokio::time::timeout(Duration::from_secs(3), async {
        let pending = rpc.begin_request_as(json!(1), "test", Json::Null).unwrap();
        drop(observed.wait_for(|&last| last == 2).await.unwrap());
        rpc.send(&json!(2)).unwrap();
        pending.await
    }).await.expect("a full event queue must not hide the child's exit").unwrap_err();
    drop(received);
    assert!(matches!(error, RpcError::Exited { status: Some(status), cause: ExitCause::Other, .. } if status.code() == Some(7)));
}

#[tokio::test]
async fn duplicate_live_host_calls_keep_the_original_owner() {
    use oneshot::error::TryRecvError;
    let mut wire = Wire::new(FRAMING);
    let (release, mut original) = wire.hold(br#"{"id":"same","method":"host_tool_call","params":"original"}"#).await;
    let mut duplicate = wire.dispatch(br#"{"id":"same","method":"host_tool_call","params":"duplicate"}"#).await;
    assert_eq!(duplicate.try_recv(), Err(TryRecvError::Closed), "duplicate should be dropped without spawning a handler");
    let _ = wire.dispatch(br#"{"id":"unique","method":"host_tool_call","params":{"id":"unique","label":"control"}}"#).await.await;
    let response: Json = serde_json::from_slice(&wire.peer.try_recv().unwrap()).unwrap();
    assert_eq!(response, json!({"id":"unique","result":{"type":"host_tool_result","id":"unique","result":"control"}}));
    assert_eq!(original.try_recv(), Err(TryRecvError::Empty));

    wire.core.exited(&Arc::new(Exit { status: None, stderr: String::new(), stream_failure: None, cause: ExitCause::Other }));
    let stopped = tokio::time::timeout(Duration::from_secs(3), original).await.expect("shutdown must stop the original");
    assert!(stopped.is_err());
    assert!(release.is_closed());
    assert!(matches!(wire.peer.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)));
}

#[tokio::test]
async fn numeric_and_string_host_call_ids_can_reply_independently() {
    let mut wire = Wire::new(crate::jsonrpc::JsonRpc2 { header: true });

    tokio::time::timeout(Duration::from_secs(3), async {
        let (release, numeric_done) = wire.hold(br#"{"jsonrpc":"2.0","id":1,"method":"echo","params":{"call":"numeric"}}"#).await;
        let string_done = wire.dispatch(br#"{"jsonrpc":"2.0","id":"1","method":"echo","params":{"call":"string"}}"#).await;
        let _ = string_done.await;
        let string: Json = serde_json::from_slice(&wire.peer.try_recv().expect("the string ID must reply while the numeric call is held")).unwrap();
        assert_eq!(string, json!({"jsonrpc":"2.0","id":"1","result":{"call":"string"}}));

        release.send(()).unwrap();
        let _ = numeric_done.await;
        let numeric: Json = serde_json::from_slice(&wire.peer.try_recv().expect("the released numeric call must also reply")).unwrap();
        assert_eq!(numeric, json!({"jsonrpc":"2.0","id":1,"result":{"call":"numeric"}}));
        assert!(matches!(wire.peer.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    }).await.expect("both wire calls should settle");
}

#[tokio::test]
async fn transport_exit_releases_a_pending_stdin_write() {
    let (mut input, mut peer) = tokio::io::duplex(1);
    let writer = async move { let _ = input.write_all(b"ok").await; };
    let core = Core { framing: FRAMING, out: Mutex::default(), state: Mutex::default() };
    let status = async {
        let mut first = [0u8];
        peer.read_exact(&mut first).await.unwrap();
        assert_eq!(first, *b"o");
        (None, None, std::future::ready(ExitCause::Other))
    };
    finish_transport(&core, writer, status, async { String::new() }).await;

    let mut next = [0u8];
    assert_eq!(peer.read(&mut next).await.unwrap(), 0, "transport exit must close stdin before the pending byte is written");
}

struct PausedReply {
    started: mpsc::UnboundedSender<()>,
    resume: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Framing for PausedReply {
    fn request(&self, _: &Json, _: &str, _: Json) -> Json { unreachable!() }

    fn response(&self, id: Json, method: &str, result: Result<Json>) -> Json {
        if result.as_ref().is_ok_and(|value| value == "original") {
            self.started.send(()).unwrap();
            self.resume.locked().recv_timeout(Duration::from_secs(3)).expect("release reply construction");
        }
        FRAMING.response(id, method, result)
    }

    fn classify(&self, mut msg: Json, is_pending: &dyn Fn(&str) -> bool) -> Option<Incoming> {
        if let Some(id) = msg.get_mut("cancel") {
            return Some(Incoming::Cancel { id: id.take() });
        }
        FRAMING.classify(msg, is_pending)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_host_call_cannot_reply_during_reply_construction() {
    check_paused_reply(None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_host_call_cannot_reply_after_id_reuse() {
    check_paused_reply(Some(br#"{"cancel":"same"}"#)).await;
}

async fn check_paused_reply(cancel: Option<&[u8]>) {
    tokio::time::timeout(Duration::from_secs(3), async {
        let (started, mut constructing) = mpsc::unbounded_channel();
        let (resume, release) = std::sync::mpsc::channel();
        let mut wire = Wire::new(PausedReply { started, resume: Mutex::new(release) });

        let original = wire.dispatch(br#"{"id":"same","method":"echo","params":"original"}"#).await;
        constructing.recv().await.expect("original reached reply construction");
        if let Some(cancel) = cancel {
            let _ = wire.dispatch(cancel).await.await;
        }
        let _ = wire.dispatch(br#"{"id":"same","method":"echo","params":"contender"}"#).await.await;
        let _ = wire.dispatch(br#"{"id":"unique","method":"echo","params":"control"}"#).await.await;
        resume.send(()).unwrap();
        let _ = original.await;

        let replies: Vec<Json> = std::iter::from_fn(|| wire.peer.try_recv().ok())
            .map(|line| serde_json::from_slice(&line).unwrap()).collect();
        let unique = json!({"id":"unique","result":"control"});
        let expected = if cancel.is_some() {
            [json!({"id":"same","result":"contender"}), unique]
        } else {
            [unique, json!({"id":"same","result":"original"})]
        };
        assert_eq!(replies, expected);
    }).await.expect("host calls should settle after the reply barrier opens");
}

#[tokio::test]
async fn requests_during_stderr_drain_receive_final_exit_diagnostics() {
    let exit = failed_process(7, "final stderr");
    tokio::time::timeout(Duration::from_secs(3), async {
        let (core, mut lines) = Core::channel(FRAMING);
        let (mut stdin, mut peer) = tokio::io::duplex(1);
        let (exiting, exited) = oneshot::channel();
        let (draining, drain_started) = oneshot::channel();
        let (release, drain_done) = oneshot::channel();
        let transport = tokio::spawn({
            let core = core.clone();
            async move {
                let writer = async move {
                    let line = lines.recv().await.unwrap();
                    let _ = stdin.write_all(&line).await;
                };
                let stderr = async {
                    draining.send(()).unwrap();
                    drain_done.await.unwrap();
                    "final stderr".to_owned()
                };
                finish_transport(&core, writer, async { (Some(exited.await.unwrap()), None, std::future::ready(ExitCause::Other)) }, stderr).await
            }
        });
        core.send(&json!(0), true).unwrap();
        let mut first = [0u8];
        peer.read_exact(&mut first).await.unwrap();
        assert_eq!(first, *b"0");
        exiting.send(exit.status.unwrap()).unwrap();
        drain_started.await.unwrap();
        assert_eq!(peer.read(&mut first).await.unwrap(), 0, "stdin must already be closed during stderr drain");

        let overlap = park(core.begin_request_as(json!(1), "test", Json::Null)
            .expect("a request during stderr drain should wait for the diagnostic"));
        release.send(()).unwrap();
        assert_exit(&exit, overlap.await.unwrap_err());
        transport.await.unwrap();
        assert_exit(&exit, core.begin_request_as(json!(2), "test", Json::Null).err().expect("request after exit"));
    }).await.expect("transport should close stdin and finish diagnostics");
}

#[cfg(unix)]
async fn failed_request(script: &str) -> (RpcError, String) {
    let rpc = shell(script, wire::WireCall::default());
    let error = tokio::time::timeout(Duration::from_secs(3), rpc.request_as(json!(1), "test", Json::Null))
        .await.expect("a pending command must receive the exit diagnostic").unwrap_err();
    (error, rpc.disconnect_reason().unwrap())
}

#[cfg(unix)]
#[tokio::test]
async fn losing_stdout_rejects_pending_commands_even_when_the_process_keeps_running() {
    let (error, reason) = failed_request("read -r frame; exec 1>&-; read -r another").await;
    assert!(matches!(&error, RpcError::Exited { stream_failure: Some(cause), cause: ExitCause::StreamCleanup, .. } if cause == "the harness output stream closed"));
    assert!(reason.contains("OMGUI stopped") && !reason.contains("oomd"), "{reason}");
}

#[cfg(unix)]
#[tokio::test]
async fn sigkill_without_a_managed_group_stays_unknown_even_with_suggestive_stderr() {
    let (error, reason) = failed_request("read -r frame; echo 'systemd-oomd: private detail' >&2; kill -KILL $$").await;
    assert!(matches!(error, RpcError::Exited { cause: ExitCause::UnknownKill, .. }));
    assert!(reason.contains("SIGKILL") && reason.contains("unknown source") && !reason.contains("oomd"), "{reason}");
    let startup = startup_error("omp", "ready", error);
    assert!(startup.message.contains("unknown source") && !startup.message.contains("private detail"));
}
