use async_trait::async_trait;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_harness_api::{Answer, Capabilities, Prompt, SessionState};
use omgui_tools_api::{CallCtx, ToolSpec};
use omgui_tools::call;
use omgui_bus::{LocalOnly, Persist, SessionId, SessionWriter, WriterConfig};
use omgui_bus_api::NodeKey;
use omgui_core_api::{Dom, Draft, ElementKind, Patch, PatchSink, Value, attr};
use omgui_core_api::NodeId;
use omgui_sandbox::isolation::{apply_patch, patch_files};
use omgui_sandbox::proto::{self, ExecRequest};
use omgui_sandbox::{Admission, Approvals, Availability, Channel, Machine, OpenJournal, PeerLink, Sandbox, SandboxEvent, SandboxKind, SandboxService, SandboxSpec, SandboxTaskResult, StubClient};
use omgui_util_api::error::{Errc, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::{Notify, broadcast, mpsc};
use tokio::time::{Duration, timeout};
use serde_json::json;

static STUB: LazyLock<PathBuf> = LazyLock::new(|| {
    if let Some(stub) = std::env::var_os("OMGUI_SANDBOX_STUB") { return PathBuf::from(stub); }
    let output = std::process::Command::new(env!("CARGO"))
        .args(["build", "--quiet", "-p", "omgui-sandbox-stub", "--message-format=json"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stderr(std::process::Stdio::inherit())
        .output()
        .unwrap();
    assert!(output.status.success(), "building the stub");
    output.stdout.split(|byte| *byte == b'\n').filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .find_map(|message| {
            (message["reason"] == "compiler-artifact" && message["target"]["name"] == "omgui-sandbox-stub")
                .then(|| message["executable"].as_str().map(PathBuf::from)).flatten()
        })
        .expect("cargo reports the stub executable")
});

#[cfg(unix)]
mod shell {
    pub const BUSY_LOOP: &str = "while :; do :; done";
    pub const STDOUT_STDERR_EXIT_7: (&str, &[&str]) = ("printf \"$1\"; printf err >&2; exit 7", &["out"]);
    pub const CHANGE_FILES: &str = "rm gone.txt && mkdir new && echo new > new/file";
    pub const PRINT_HOST_KEY: &str = r#"printf '%s' "${HOST_API_KEY-unset}""#;
    pub const OVERWRITE_TRACKED: &str = r"printf 'changed\n' > tracked.txt";
}

#[cfg(windows)]
mod shell {
    pub const BUSY_LOOP: &str = "ping -n 60 127.0.0.1 > nul";
    pub const STDOUT_STDERR_EXIT_7: (&str, &[&str]) = ("<nul set /p =out& <nul 1>&2 set /p =err& exit 7", &[]);
    pub const CHANGE_FILES: &str = r"del gone.txt && mkdir new && echo new> new\file";
    pub const PRINT_HOST_KEY: &str = "if defined HOST_API_KEY (echo %HOST_API_KEY%) else (echo unset)";
    pub const OVERWRITE_TRACKED: &str = "echo changed> tracked.txt";
}

struct NoPersist;
impl Persist for NoPersist {
    fn append(&mut self, _: &Patch) -> Result<()> { Ok(()) }
}

fn service() -> SandboxService {
    let journal: OpenJournal = Arc::new(|id: &str| -> omgui_util_api::error::Result<Arc<SessionWriter>> {
        let key = NodeKey([1; 32]);
        Ok(Arc::new(SessionWriter::new(WriterConfig { session: SessionId::new(id), owner: key, local: key, dom: Dom::new(), persist: Box::new(NoPersist), authorize: Arc::new(LocalOnly("unexpected remote request")) })))
    });
    SandboxService::new(omgui_settings::app::default_sandbox(), journal).with_stub(Some(STUB.clone()))
}

fn observed_service() -> (SandboxService, mpsc::UnboundedReceiver<SandboxEvent>) {
    let (tx, rx) = mpsc::unbounded_channel();
    (service().with_observer(Arc::new(move |event| tx.send(event).unwrap())), rx)
}

fn peer_service() -> SandboxService {
    let link = Arc::new(PeerLink {
        peers: Box::new(|| Some(vec![("peer-key".to_owned(), Some("test peer".to_owned()))])),
        open: Box::new(|_| Box::pin(async {
            let (host, peer) = tokio::io::duplex(64 << 10);
            let [host, peer] = [host, peer].map(|stream| {
                let (reader, writer) = tokio::io::split(stream);
                Channel { reader: Box::new(reader), writer: Box::new(writer) }
            });
            tokio::spawn(omgui_sandbox::serve_stub(peer, &STUB));
            Ok(host)
        })),
    });
    service().with_peers(link)
}

fn git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git").args(args).current_dir(dir).status().unwrap();
    assert!(status.success(), "git {args:?}");
}

fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    std::fs::write(dir.path().join("tracked.txt"), "original\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["-c", "user.name=Test", "-c", "user.email=t@example.org", "commit", "-qm", "baseline"]);
    dir
}

fn assert_checkout_removed(repo: &tempfile::TempDir) {
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap(), "original\n");
    let worktrees = std::process::Command::new("git").args(["worktree", "list"]).current_dir(repo.path()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&worktrees.stdout).lines().count(), 1, "the isolated worktree was removed");
}

type ToolCall = (&'static str, serde_json::Value);

fn read(path: &str) -> ToolCall {
    ("sandbox_read", json!({ "path": path }))
}

fn write(path: &str, content: &str) -> ToolCall {
    ("sandbox_write", json!({ "path": path, "content": content }))
}

#[derive(Default)]
struct ShutdownGate {
    entered: Notify,
    release: Notify,
    closed: AtomicBool,
}

#[derive(Clone, Default)]
struct Scripted {
    calls: Vec<ToolCall>,
    asks: bool,
    check: Option<fn(&SessionConfig)>,
    log: Arc<Mutex<Vec<String>>>,
    without_sandbox: bool,
    hang: bool,
    started: Arc<Notify>,
    called: Arc<Notify>,
    shutdown: Option<Arc<ShutdownGate>>,
    edit: Option<(PathBuf, &'static str)>,
}

struct Session {
    tools: Vec<ToolSpec>,
    id: String,
    sink: Arc<dyn PatchSink>,
    script: Scripted,
    answered: Notify,
}

impl Session {
    async fn call(&self) -> Result<()> {
        for (tool, args) in &self.script.calls {
            let output = call(&self.tools, CallCtx { session_id: self.id.clone(), ..Default::default() }, tool, args.clone()).await?;
            self.script.log.lock().unwrap().push(output.joined_text());
        }
        self.script.called.notify_one();
        Ok(())
    }
}

#[async_trait]
impl Adapter for Scripted {
    fn harness(&self) -> &'static str { "scripted" }
    fn capabilities(&self) -> Capabilities {
        Capabilities { host_tools: !self.without_sandbox, sandbox_only: !self.without_sandbox, ..Default::default() }
    }
    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        assert!(config.sandbox_only, "the worker's harness must launch sandbox-only");
        assert!(!config.host_tools.is_empty() && config.host_tools.iter().all(|tool| tool.name.starts_with("sandbox_") && tool.name != "sandbox_task"));
        self.check.inspect(|check| check(&config));
        self.started.notify_one();
        Ok(Box::new(Session { tools: config.host_tools, id: config.session_id, sink, script: self.clone(), answered: Notify::new() }))
    }
    async fn resume(&self, _: SessionConfig, _: &Dom, _: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        Err(omgui_util_api::error::err(Errc::Unsupported, "unexpected resume"))
    }
}

#[async_trait]
impl HarnessSession for Session {
    async fn send(&self, _: Prompt) -> Result<()> {
        if !self.script.asks {
            self.call().await?;
            if let Some((path, content)) = &self.script.edit {
                std::fs::write(path, content)?;
            }
            return Ok(());
        }
        let session_attrs = [(attr::ID, Value::Str(self.id.clone())), (attr::HARNESS, Value::Str("scripted".into())), (attr::NODE, Value::Str("host".into())), (attr::CREATED, Value::Int(0))];
        let session = self.sink.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, session_attrs, "")).unwrap();
        let attrs = [(attr::KIND, Value::Str("approval".into())), (attr::STATUS, Value::Str("waiting".into()))];
        self.sink.commit(Draft::insert(session.node, ElementKind::Decision, attrs, "Allow tool: sandbox_write")).unwrap();
        Ok(())
    }
    async fn interrupt(&self) -> Result<()> { Ok(()) }
    async fn answer(&self, _: NodeId, answer: Answer) -> Result<()> {
        self.script.log.lock().unwrap().push(format!("{} by {}", answer.values.join(","), answer.by));
        self.answered.notify_one();
        Ok(())
    }
    fn harness(&self) -> &'static str { "scripted" }
    fn state(&self) -> SessionState { SessionState::Idle }
    async fn wait_idle(&self) -> Result<()> {
        if self.script.hang { std::future::pending::<()>().await; }
        if self.script.asks {
            self.answered.notified().await;
            self.call().await?;
        }
        Ok(())
    }
    async fn shutdown(&self) -> Result<()> {
        if let Some(gate) = &self.script.shutdown {
            gate.entered.notify_one();
            gate.release.notified().await;
            gate.closed.store(true, Ordering::Release);
        }
        Ok(())
    }
}

fn parent(workspace: &tempfile::TempDir) -> SessionConfig {
    SessionConfig { session_id: "parent".into(), node: "host".into(), cwd: workspace.path().into(), ..SessionConfig::default() }
}

fn admission() -> Admission {
    Admission { kinds: Some(vec![SandboxKind::Local]), lock_options: true, approvals: Approvals::Deny, check: None, cancel: None }
}

#[tokio::test]
async fn selective_probes_and_offers_only_consult_admitted_providers() {
    use SandboxKind::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let link = Arc::new(PeerLink {
        peers: Box::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
            Some(vec![("peer-key".into(), Some("test peer".into()))])
        }),
        open: Box::new(|_| panic!("discovery must not start a worker")),
    });
    let mut config = omgui_settings::app::default_sandbox();
    config.ssh_hosts = vec!["build-box".into()];
    config.docker_image.clear();
    let service = SandboxService::new(config, Arc::new(|_| panic!("no run expected")))
        .with_stub(Some(STUB.clone())).with_peers(link);
    assert_eq!(service.probe_kind(Local).await.unwrap().availability, Availability::Ready);
    for kind in [Firecracker, Vm] {
        assert_eq!(service.probe_kind(kind).await.is_some(), cfg!(feature = "vm"));
    }

    let offer = |kinds| service.host_tool_admitted(Arc::new(Scripted::default()), &SessionConfig::default(), Admission { kinds, ..admission() });
    assert!(offer(Some(vec![])).is_none());
    let local = offer(Some(vec![Local])).unwrap();
    assert_eq!(local.input_schema["properties"]["kind"]["enum"], json!(["local"]));
    assert!(!local.description.contains("test peer"));
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    let both = offer(Some(vec![Peer, Local])).unwrap();
    assert_eq!(both.input_schema["properties"]["kind"]["enum"], json!(["local", "peer"]));
    assert!(both.description.contains("test peer"));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let all = offer(None).unwrap();
    assert!(all.description.contains("test peer"));
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    let ssh = service.probe_kind(Ssh).await.unwrap();
    if !cfg!(windows) && omgui_exec::program::which("ssh").is_some() {
        assert_eq!(ssh.availability, Availability::Ready);
        assert!(ssh.detail.contains("build-box"));
        assert!(offer(Some(vec![Ssh])).unwrap().description.contains("build-box"));
        assert!(all.description.contains("build-box"));
    }
    let peer = service.probe_kind(Peer).await.unwrap();
    assert_eq!(peer.availability, Availability::Ready);
    assert_eq!(peer.detail, "test peer");
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    let statuses = tokio::spawn(service.probe()).await.unwrap();
    assert!(statuses.ends_with(&[ssh, peer]));
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    let missing = service.with_stub(None);
    assert_eq!(missing.probe_kind(Local).await.unwrap().availability, Availability::Unavailable);
}

fn scripted_tool(service: &SandboxService, workspace: &tempfile::TempDir, calls: Vec<ToolCall>) -> (ToolSpec, Arc<Scripted>) {
    let adapter = Arc::new(Scripted { calls, ..Scripted::default() });
    (service.host_tool(adapter.clone(), &parent(workspace)).unwrap(), adapter)
}

async fn run_task(spec: ToolSpec, args: serde_json::Value) -> Result<SandboxTaskResult> {
    let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
    let run = call(std::slice::from_ref(&spec), ctx, "sandbox_task", args);
    let output = timeout(Duration::from_secs(30), run).await.expect("the worker finishes")?;
    Ok(serde_json::from_str(&output.joined_text())?)
}

async fn isolated_patch(spec: ToolSpec, args: serde_json::Value, mut events: broadcast::Receiver<SandboxEvent>) -> String {
    let result = run_task(spec, args).await.unwrap();
    let patch = result.patch.expect("isolated runs return a patch");
    let SandboxEvent::Started(run) = events.recv().await.unwrap() else { panic!("a start first") };
    assert_eq!((run.parent.as_str(), run.kind, run.isolated, run.worker.as_str()), ("parent", SandboxKind::Local, true, result.session_id.as_str()));
    let SandboxEvent::Finished { run: finished, patch: Some(sent), .. } = events.recv().await.unwrap() else { panic!("the finish with its patch") };
    assert_eq!((finished, &sent), (run.run, &patch));
    patch
}

async fn cancel_worker(
    workspace: &tempfile::TempDir, service: SandboxService, adapter: &Arc<Scripted>, ready: &Notify,
    mut admission: Admission, args: serde_json::Value,
) {
    let mut events = service.subscribe();
    let (cancel, trigger) = omgui_sandbox::Cancel::pair();
    admission.cancel = Some(cancel);
    let gate = adapter.shutdown.as_ref().expect("shutdown gate").clone();
    let spec = service.host_tool_admitted(adapter.clone(), &parent(workspace), admission).unwrap();
    let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
    let specs = [spec];
    let run = call(&specs, ctx, "sandbox_task", args);
    tokio::pin!(run);
    timeout(Duration::from_secs(30), async {
        tokio::select! {
            biased;
            result = &mut run => panic!("the run returned before reaching the cancellation point: {result:?}"),
            () = ready.notified() => {}
        }
        let SandboxEvent::Started(started) = events.try_recv().unwrap() else { panic!("expected started event") };
        trigger.cancel();
        tokio::select! {
            biased;
            result = &mut run => panic!("the run returned while worker shutdown was blocked: {result:?}"),
            () = gate.entered.notified() => {}
        }
        tokio::select! {
            biased;
            result = &mut run => panic!("the run returned while worker shutdown was blocked: {result:?}"),
            () = tokio::task::yield_now() => {}
        }
        assert!(matches!(events.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
        assert!(!gate.closed.load(Ordering::Acquire));
        gate.release.notify_one();
        let error = run.await.unwrap_err();
        assert_eq!(error.code, Errc::Cancelled, "{}", error.message);
        assert!(gate.closed.load(Ordering::Acquire), "worker shutdown must finish before the call returns");
        let event = events.try_recv().unwrap();
        assert!(matches!(event, SandboxEvent::Failed { run: failed, .. } if failed == started.run), "a cancelled run reports failure, not a finished patch: {event:?}");
    }).await.expect("the cancelled sandbox run tears down");
}

#[tokio::test]
async fn cancellation_reaches_existing_and_late_listeners_when_the_admitter_closes() {
    let (mut cancel, trigger) = omgui_sandbox::Cancel::pair();
    let mut late = cancel.clone();
    assert!(!cancel.is_cancelled());
    drop(trigger);
    timeout(Duration::from_secs(1), cancel.cancelled()).await.unwrap();
    assert!(late.is_cancelled());
    timeout(Duration::from_secs(1), late.cancelled()).await.unwrap();
}

#[test]
fn protocol_frames_prefix_the_postcard_body_with_a_little_endian_length() {
    let response = proto::Response::Stdout { id: 257, data: vec![42; 512] };
    let frame = proto::frame(&response);
    let body = postcard::to_stdvec(&response).unwrap();
    assert_eq!(&frame[..4], &(body.len() as u32).to_le_bytes());
    assert_eq!(frame[4..], body);
}

async fn connect(root: &Path) -> (StubClient, Sandbox) {
    let spec = SandboxSpec { name: "protocol-test".into(), workspace: root.into(), env: Vec::new(), options: Default::default() };
    let machine = Machine { config: omgui_settings::app::default_sandbox(), stub: Some(STUB.clone()), peers: None };
    let mut sandbox = omgui_sandbox::start(&machine, SandboxKind::Local, spec).await.unwrap();
    let client = StubClient::connect(sandbox.channel.take().unwrap()).await.unwrap();
    (client, sandbox)
}

#[tokio::test]
async fn the_stub_streams_output_and_reports_the_exit_status() {
    let root = tempfile::tempdir().unwrap();
    let (client, sandbox) = connect(root.path()).await;
    let (script, args) = shell::STDOUT_STDERR_EXIT_7;
    let output = client.exec(ExecRequest::shell(script, args)).await.unwrap();
    assert_eq!((output.stdout.as_slice(), output.stderr.as_slice(), output.status.code), (&b"out"[..], &b"err"[..], Some(7)));
    let error = client.run(ExecRequest { argv: vec!["missing-program".into()], ..ExecRequest::default() }).await.unwrap_err();
    assert!(error.to_string().contains("spawn"), "{error}");
    let output = client.exec(ExecRequest { timeout_ms: Some(30), ..ExecRequest::shell(shell::BUSY_LOOP, &[]) }).await.unwrap();
    assert!(output.status.timed_out && !output.status.success());
    client.shutdown().await.unwrap();
    sandbox.stop().await.unwrap();
}

#[tokio::test]
async fn copied_workspaces_go_in_and_come_back_without_git_data() {
    let (workspace, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir_all(workspace.path().join(".git")).unwrap();
    std::fs::write(workspace.path().join("kept.txt"), "kept").unwrap();
    std::fs::write(workspace.path().join("gone.txt"), "gone").unwrap();
    let (client, sandbox) = connect(root.path()).await;
    let base = omgui_sandbox::copy_in(&client, workspace.path()).await.unwrap();
    assert!(!root.path().join(".git").exists() && root.path().join("kept.txt").exists());
    client.run(ExecRequest::shell(shell::CHANGE_FILES, &[])).await.unwrap();
    omgui_sandbox::copy_out(&client, workspace.path(), &base).await.unwrap();
    let mut names: Vec<_> = std::fs::read_dir(workspace.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, [".git", "kept.txt", "new"]);
    assert_eq!(std::fs::read_to_string(workspace.path().join("new/file")).unwrap().replace("\r\n", "\n"), "new\n");
    client.shutdown().await.unwrap();
    sandbox.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_isolated_run_keeps_secrets_on_the_host_and_returns_the_patch() {
    let repo = repository();
    let service = service();
    let events = service.subscribe();
    let mut template = parent(&repo);
    template.env.insert("HOST_API_KEY".into(), "host-only-value".into());
    let adapter = Arc::new(Scripted {
        calls: vec![
            ("sandbox_bash", json!({ "command": shell::PRINT_HOST_KEY })),
            write("notes/hello.txt", "from the sandbox\n"),
            ("sandbox_bash", json!({ "command": shell::OVERWRITE_TRACKED })),
            ("sandbox_list", json!({ "path": "notes" })),
            ("sandbox_read", json!({ "path": "notes/hello.txt", "limit": 4 })),
        ],
        asks: true,
        check: Some(|config| {
            assert_eq!(config.env.get("HOST_API_KEY").map(String::as_str), Some("host-only-value"));
            assert!(config.mcp_servers.is_empty() && config.sandbox_only, "the worker's harness may load no host configuration");
            assert!(!config.cwd.join("tracked.txt").exists(), "the harness cwd shows the workspace");
        }),
        ..Scripted::default()
    });
    let spec = service.host_tool(adapter.clone(), &template).expect("the local provider is available");
    assert_eq!(spec.name, "sandbox_task");
    let properties = &spec.input_schema["properties"];
    assert!(properties["isolation"]["description"].as_str().unwrap().contains("Set `isolation: false` explicitly"));
    let kinds = properties["kind"]["enum"].as_array().unwrap();
    assert!(kinds.contains(&"local".into()) && !kinds.contains(&"firecracker".into()), "{kinds:?}");

    let args = json!({"task": "Write the notes", "kind": "local", "isolation": true});
    let patch = isolated_patch(spec, args, events).await;
    let log = adapter.log.lock().unwrap();
    assert_eq!(log[0], "allow_once by host", "the worker answers its one approval");
    assert!(log[1].contains("unset"), "the sandbox inherited the host environment: {}", log[1]);
    assert!(log[4].contains("hello.txt") && log[5] == "from" && log.len() == 6, "{log:?}");

    assert!(patch.contains("+from the sandbox") && patch.contains("-original") && patch.contains("+changed"), "{patch}");
    let files: Vec<_> = patch_files(&patch).into_iter().map(|file| file.path).collect();
    assert_eq!(files, ["notes/hello.txt", "tracked.txt"]);
    assert!(!repo.path().join("notes").exists());
    assert_checkout_removed(&repo);

    apply_patch(repo.path(), patch.as_bytes()).unwrap();
    assert_eq!(std::fs::read_to_string(repo.path().join("notes/hello.txt")).unwrap().replace("\r\n", "\n"), "from the sandbox\n");
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap().replace("\r\n", "\n"), "changed\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admitted_run_is_rechecked_before_any_provider_starts() {
    let repo = repository();
    let (service, seen) = observed_service();
    let service = service.with_stub(Some(std::env::temp_dir().join("omgui-missing-sandbox-stub")));
    let mut events = service.subscribe();
    let template = SessionConfig { session_id: "parent".into(), cwd: repo.path().into(), ..SessionConfig::default() };
    let admission = Admission {
        check: Some(Arc::new(|ctx: &omgui_tools_api::CallCtx| {
            if ctx.session_id == "parent" { Ok(()) } else { Err(omgui_util_api::error::err(Errc::PermissionDenied, "the caller is not admitted")) }
        })),
        ..admission()
    };
    let spec = service.host_tool_admitted(Arc::new(Scripted::default()), &template, admission).expect("the local provider is offered");
    assert!(spec.input_schema["properties"].get("options").is_none(), "a locked tool advertises no options");

    for (caller, args, message) in [
        ("delegate", json!({"task": "x", "kind": "local"}), "the caller is not admitted"),
        ("parent", json!({"task": "x", "kind": "local", "options": {"network": true}}),
            "sandbox_task options aren't available in this session; the saved sandbox settings decide its access"),
    ] {
        let error = (spec.run)(CallCtx { session_id: caller.into(), ..Default::default() }, args).await.unwrap_err();
        assert_eq!(error.code, Errc::PermissionDenied, "{caller}");
        assert_eq!(error.message, message);
        assert!(events.try_recv().is_err(), "a refused request by {caller} emits no run");
        assert!(seen.is_empty(), "a refused request by {caller} never reaches the run lifecycle");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_stops_the_worker_and_waits_for_its_teardown() {
    let repo = repository();
    let adapter = Arc::new(Scripted { hang: true, shutdown: Some(Arc::default()), ..Scripted::default() });
    let args = json!({"task": "keep working", "kind": "local"});
    cancel_worker(&repo, service(), &adapter, &adapter.started, admission(), args).await;
    assert_checkout_removed(&repo);
}

#[tokio::test(flavor = "multi_thread")]
async fn denied_worker_approvals_are_refused_and_observed_natively() {
    let workspace = tempfile::tempdir().unwrap();
    let (service, mut seen) = observed_service();
    let adapter = Arc::new(Scripted {
        asks: true,
        check: Some(|config| assert!(config.allowed_tools.is_empty() && config.session_events.is_none(), "an admitted worker inherits no exemptions or event sinks")),
        ..Scripted::default()
    });
    let (events, _) = mpsc::unbounded_channel();
    let template = SessionConfig {
        allowed_tools: vec!["Bash".into()], session_events: Some(events), ..parent(&workspace)
    };
    let spec = service.host_tool_admitted(adapter.clone(), &template, admission()).unwrap();
    let args = json!({"task": "Write the notes", "kind": "local", "isolation": false});
    run_task(spec, args).await.unwrap();
    assert_eq!(adapter.log.lock().unwrap().as_slice(), ["deny by host"], "a worker approval is refused, never blanket-allowed");
    assert!(matches!(seen.try_recv(), Ok(SandboxEvent::Started(_))));
    assert!(matches!(seen.try_recv(), Ok(SandboxEvent::Finished { .. })));
    assert!(seen.is_empty(), "a native observer sees exactly one run without a subscriber");
}

#[test]
fn an_adapter_without_verified_sandbox_launch_is_not_offered_a_worker() {
    let workspace = tempfile::tempdir().unwrap();
    let service = service();
    let template = SessionConfig { session_id: "parent".into(), cwd: workspace.path().into(), ..SessionConfig::default() };
    let unsupported = || Arc::new(Scripted { without_sandbox: true, ..Scripted::default() });
    assert!(service.host_tool(unsupported(), &template).is_none(), "a harness that can't launch sandbox-only must not be offered a worker");
    assert!(service.host_tool_admitted(unsupported(), &template, admission()).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_run_is_reported() {
    let plain = tempfile::tempdir().unwrap();
    let service = service();
    let mut events = service.subscribe();
    let template = SessionConfig { session_id: "parent".into(), cwd: plain.path().into(), ..SessionConfig::default() };
    let spec = service.host_tool(Arc::new(Scripted::default()), &template).unwrap();
    let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
    let error = (spec.run)(ctx.clone(), json!({"task": "x", "kind": "local", "isolation": true})).await.unwrap_err();
    assert!(error.message.contains("isolation") && error.message.contains("false"), "{error}");
    assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Started(_)));
    assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Failed { error: reported, .. } if error.message.contains(&reported)));
    let error = (spec.run)(ctx, json!({"task": "x", "kind": "firecracker"})).await.unwrap_err();
    assert!(error.message.contains("firecracker"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn omitted_isolation_uses_a_git_checkout_and_preserves_existing_edits() {
    let repo = repository();
    std::fs::write(repo.path().join("tracked.txt"), "host draft\n").unwrap();
    std::fs::write(repo.path().join("draft.txt"), "untracked host\n").unwrap();
    let service = service();
    let events = service.subscribe();
    let (spec, adapter) = scripted_tool(&service, &repo, vec![
        read("tracked.txt"),
        read("draft.txt"),
        write("tracked.txt", "worker edit\n"),
        write("new.txt", "worker file\n"),
    ]);
    assert_eq!(spec.input_schema["properties"]["isolation"]["default"], true);
    let args = json!({"task": "Edit the notes", "kind": "local"});
    let patch = isolated_patch(spec, args, events).await;
    let log = adapter.log.lock().unwrap();
    assert_eq!(log[0], "host draft\n");
    assert_eq!(log[1], "untracked host\n");
    assert!(patch.contains("-host draft") && patch.contains("+worker edit") && patch.contains("+worker file"), "{patch}");
    assert!(!patch.contains("draft.txt"), "{patch}");
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap(), "host draft\n");
    assert_eq!(std::fs::read_to_string(repo.path().join("draft.txt")).unwrap(), "untracked host\n");
    assert!(!repo.path().join("new.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_direct_writes_change_git_and_non_git_workspaces_without_a_patch() {
    let repo = repository();
    let service = service();
    let (spec, _) = scripted_tool(&service, &repo, vec![write("tracked.txt", "direct\n")]);
    let result = run_task(spec, json!({"task": "Direct", "kind": "local", "isolation": false})).await.unwrap();
    assert!(result.patch.is_none());
    assert_eq!(std::fs::read_to_string(repo.path().join("tracked.txt")).unwrap().replace("\r\n", "\n"), "direct\n");

    let args = json!({"task": "Direct plain", "kind": "local", "isolation": false});
    direct_workspace(&service, "existing.txt", "keep\n", "new\n", args).await;
}

async fn direct_workspace(service: &SandboxService, path: &str, original: &str, content: &str, args: serde_json::Value) {
    let workspace = tempfile::tempdir().unwrap();
    let existing = omgui_fs::testing::fixture_file(workspace.path().join(path), original);
    let (spec, adapter) = scripted_tool(service, &workspace, vec![read(path), write("new.txt", content)]);
    let result = run_task(spec, args).await.unwrap();
    assert!(result.patch.is_none());
    assert_eq!(adapter.log.lock().unwrap()[0], original);
    assert_eq!(std::fs::read_to_string(existing).unwrap(), original);
    assert_eq!(std::fs::read_to_string(workspace.path().join("new.txt")).unwrap().replace("\r\n", "\n"), content);
}

#[tokio::test(flavor = "multi_thread")]
async fn omitted_isolation_refuses_non_git_workspaces_without_writing() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("kept.txt"), "kept\n").unwrap();
    for args in [
        json!({"task": "x", "kind": "local"}),
        json!({"task": "x", "kind": "local", "isolation": true}),
    ] {
        let service = service();
        let mut events = service.subscribe();
        let (spec, adapter) = scripted_tool(&service, &workspace, vec![write("kept.txt", "changed\n")]);
        let error = run_task(spec, args).await.unwrap_err();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.message.contains("isolation") && error.message.contains("false") && error.message.contains("OS containment"), "{}", error.message);
        assert!(adapter.log.lock().unwrap().is_empty());
        assert_eq!(std::fs::read_to_string(workspace.path().join("kept.txt")).unwrap(), "kept\n");
        assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Started(run) if run.isolated));
        assert!(matches!(events.recv().await.unwrap(), SandboxEvent::Failed { .. }));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn copied_sandboxes_copy_back_only_explicit_direct_changes() {
    let args = json!({"task": "Copy back", "kind": "peer", "isolation": false, "options": {"peer": "peer-key"}});
    direct_workspace(&peer_service(), "kept.txt", "host\n", "from peer\n", args).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn copied_sandboxes_refuse_partial_copy_back_on_host_edits() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("tracked.txt"), "original\n").unwrap();
    let service = peer_service();
    let adapter = Arc::new(Scripted {
        calls: vec![write("tracked.txt", "sandbox\n"), write("other.txt", "other\n")],
        edit: Some((workspace.path().join("tracked.txt"), "host edit\n")),
        ..Scripted::default()
    });
    let spec = service.host_tool(adapter, &parent(&workspace)).unwrap();
    let error = run_task(spec, json!({"task": "Conflict", "kind": "peer", "isolation": false, "options": {"peer": "peer-key"}})).await.unwrap_err();
    assert_eq!(error.code, Errc::Conflict, "{}", error.message);
    assert!(error.message.contains("tracked.txt changed on this machine during the run"), "{}", error.message);
    assert_eq!(std::fs::read_to_string(workspace.path().join("tracked.txt")).unwrap(), "host edit\n");
    assert!(!workspace.path().join("other.txt").exists(), "copy-back must not apply other files after a conflict");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancellation_does_not_copy_back_a_copied_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("kept.txt"), "host\n").unwrap();
    let adapter = Arc::new(Scripted {
        calls: vec![write("guest.txt", "guest\n")],
        hang: true,
        shutdown: Some(Arc::default()),
        ..Scripted::default()
    });
    let admission = Admission { kinds: Some(vec![SandboxKind::Peer]), lock_options: false, ..admission() };
    let args = json!({"task": "Cancel", "kind": "peer", "isolation": false, "options": {"peer": "peer-key"}});
    cancel_worker(&workspace, peer_service(), &adapter, &adapter.called, admission, args).await;
    assert!(!workspace.path().join("guest.txt").exists(), "a cancelled run must not copy back");
    assert_eq!(std::fs::read_to_string(workspace.path().join("kept.txt")).unwrap(), "host\n");
}
