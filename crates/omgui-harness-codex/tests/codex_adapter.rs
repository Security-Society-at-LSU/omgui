use omgui_base_api::delegation::AccessLevel;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
#[cfg(any(target_os = "linux", windows))]
use omgui_harness_runtime::LevelStatus;
#[cfg(any(target_os = "linux", windows))]
use omgui_harness::testing::delegated;
use omgui_harness_api::Prompt;
use omgui_account_api::{McpServerSpec, McpTransport};
use omgui_core::MemorySink;
use omgui_core_api::{ElementKind, attr};
use omgui_core_api::answer;
use omgui_harness_codex::CodexAdapter;
use omgui_fs::testing::{fixture_dir, fixture_file, fixture_tree, temporary_path};
use omgui_harness::testing::{FakeProcess, WatchSink, startup_failures, vote};
use omgui_util_api::error::Errc;
use serde_json::{Value as Json, json};
use std::{path::Path, sync::Arc};

const DRIVER: &str = include_str!("../../omgui-harness/fixtures/codex/driver.script");

#[tokio::test]
async fn fake_codex_process_drives_turn_and_receives_session_overrides() {
    let fake = FakeProcess::scripted(DRIVER);
    let cfg = SessionConfig {
        node: "local-node".into(),
        model: Some("gpt-invented".into()),
        mcp_servers: vec![
            McpServerSpec { name: "inventory".into(), transport: McpTransport::Stdio {
                command: "inventory-mcp".into(), args: vec!["--stdio".into()], env: Default::default(),
            }},
            McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
                url: "http://127.0.0.1:9/loa".into(),
                headers: [("Authorization".to_owned(), "Bearer loa-token".to_owned())].into(),
            }},
        ], ..fake.config("session-invented")
    };
    let adapter = CodexAdapter::new("local-node").with_executable(fake.executable());
    let sink = Arc::new(MemorySink::new());
    let session = adapter.start(cfg, sink.clone()).await.unwrap();
    let models = session.models().await.unwrap();
    let listed: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.efforts.iter().map(String::as_str).collect::<Vec<_>>())).collect();
    assert_eq!(listed, [("gpt-invented", "GPT Invented", vec!["low", "high"]), ("gpt-mini", "GPT Mini", vec![])]);
    session.set_effort("high".into()).await.unwrap();
    assert_eq!(sink.dom().root().and_then(|root| root.str_attr(attr::EFFORT)), Some("high"));
    session.send(Prompt { text: "Ask inventory".into(), by: "person".into(), ..Prompt::default() }).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    let dom = sink.dom();
    assert!(dom.iter().any(|n| n.kind == ElementKind::Message && n.text == "Invented answer"));
    assert_eq!(dom.iter().find(|n| n.kind == ElementKind::Turn).and_then(|n| n.str_attr(attr::STATUS)), Some("done"));
    let args = fake.args();
    assert!(args.iter().any(|a| a == "mcp_servers.inventory.command=\"inventory-mcp\""));
    assert!(args.iter().any(|a| a == "mcp_servers.loa.url=\"http://127.0.0.1:9/loa\""));
    assert!(args.iter().any(|a| a == "mcp_servers.loa.http_headers={\"Authorization\"=\"Bearer loa-token\"}"));
    assert!(args.iter().any(|a| a == "mcp_servers.loa.tool_timeout_sec=90"));
    assert!(args.windows(3).any(|w| w == ["app-server", "--listen", "stdio://"]));
    let sent = fake.received();
    assert_eq!(sent.iter().find(|line| line["method"] == "turn/start").unwrap()["params"]["effort"], "high");
    assert_eq!(sent.iter().filter(|line| line["method"] == "model/list").nth(1).unwrap()["params"]["cursor"], "page-2");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn interrupt_while_command_approval_is_waiting_cancels_call_and_clears_decision() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/start thread
> {"id":{{thread}},"result":{"thread":{"id":"thread-fake"},"model":"gpt-invented"}}
< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"turn-fake","status":"inProgress"}}}
> {"method":"item/started","params":{"threadId":"thread-fake","turnId":"turn-fake","item":{"id":"cmd-fake","type":"commandExecution","command":"sleep 60","cwd":"/tmp"}}}
> {"id":"approval-fake","method":"item/commandExecution/requestApproval","params":{"threadId":"thread-fake","turnId":"turn-fake","itemId":"cmd-fake","command":"sleep 60"}}
< turn/interrupt interrupt
> {"method":"item/completed","params":{"threadId":"thread-fake","turnId":"turn-fake","item":{"id":"cmd-fake","type":"commandExecution","command":"sleep 60","cwd":"/tmp","status":"failed","exitCode":null,"aggregatedOutput":null}}}
> {"id":{{interrupt}},"result":{}}
> {"method":"turn/completed","params":{"threadId":"thread-fake","turn":{"id":"turn-fake","status":"interrupted"}}}
exit 0
"#;
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let cfg = SessionConfig { session_id: "interrupt-approval".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let sink = Arc::<WatchSink>::default();
    let session = CodexAdapter::new("local-node").with_executable(fake.executable()).start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Run command".into(), by: "person".into(), ..Prompt::default() }).await.unwrap();
    sink.until("command approval", |dom| dom.iter().any(|n| n.kind == ElementKind::Decision && n.str_attr(attr::STATUS) == Some("waiting"))).await;
    session.interrupt().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_closed()).await.unwrap();
    let sent = fake.received();
    let interrupt = sent.iter().find(|line| line["method"] == "turn/interrupt").unwrap();
    assert_eq!(interrupt["params"]["threadId"], "thread-fake");
    assert_eq!(interrupt["params"]["turnId"], "turn-fake");
    let dom = sink.inner.dom();
    let call = dom.iter().find(|n| n.kind == ElementKind::Call && n.str_attr(attr::CALL_ID) == Some("cmd-fake")).unwrap();
    let result = dom.children_of_kind(call.id, ElementKind::Result).next().unwrap();
    let turn = dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap();
    let decision = dom.iter().find(|n| n.kind == ElementKind::Decision).unwrap();
    assert_eq!(call.str_attr(attr::STATUS), Some("cancelled"));
    assert_eq!(result.bool_attr(attr::IS_ERROR), Some(false));
    assert_eq!(turn.str_attr(attr::STATUS), Some("cancelled"));
    assert_eq!(decision.str_attr(attr::STATUS), Some("cancelled"));
}

#[tokio::test]
async fn interrupt_while_approved_command_is_running_cancels_call_and_turn() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/start thread
> {"id":{{thread}},"result":{"thread":{"id":"thread-fake"},"model":"gpt-invented"}}
< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"turn-fake","status":"inProgress"}}}
> {"method":"item/started","params":{"threadId":"thread-fake","turnId":"turn-fake","item":{"id":"cmd-fake","type":"commandExecution","command":"sleep 60","cwd":"/tmp"}}}
> {"id":"approval-fake","method":"item/commandExecution/requestApproval","params":{"threadId":"thread-fake","turnId":"turn-fake","itemId":"cmd-fake","command":"sleep 60"}}
< approval-fake
> {"method":"item/commandExecution/outputDelta","params":{"threadId":"thread-fake","turnId":"turn-fake","itemId":"cmd-fake","delta":"starting\n"}}
< turn/interrupt interrupt
> {"method":"item/completed","params":{"threadId":"thread-fake","turnId":"turn-fake","item":{"id":"cmd-fake","type":"commandExecution","command":"sleep 60","cwd":"/tmp","status":"failed","exitCode":null,"aggregatedOutput":null}}}
> {"id":{{interrupt}},"result":{}}
> {"method":"turn/completed","params":{"threadId":"thread-fake","turn":{"id":"turn-fake","status":"interrupted"}}}
exit 0
"#;
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let cfg = SessionConfig { session_id: "interrupt-running".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let sink = Arc::<WatchSink>::default();
    let session = CodexAdapter::new("local-node").with_executable(fake.executable()).start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Run command".into(), by: "person".into(), ..Prompt::default() }).await.unwrap();
    sink.until("command approval", |dom| dom.iter().any(|n| n.kind == ElementKind::Decision && n.str_attr(attr::STATUS) == Some("waiting"))).await;
    let decision = sink.inner.dom().iter().find(|n| n.kind == ElementKind::Decision).unwrap().id;
    session.answer(decision, vote("person", answer::ALLOW_ONCE)).await.unwrap();
    sink.until("command running", |dom| {
        dom.get(decision).and_then(|n| n.str_attr(attr::STATUS)) == Some("answered")
            && dom.iter().any(|n| n.kind == ElementKind::Turn && n.str_attr(attr::STATUS) == Some("running"))
            && dom.iter().any(|n| n.kind == ElementKind::Result && n.text == "starting\n")
    }).await;
    session.interrupt().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_closed()).await.unwrap();
    let sent = fake.received();
    let interrupt = sent.iter().find(|line| line["method"] == "turn/interrupt").unwrap();
    assert_eq!(interrupt["params"]["threadId"], "thread-fake");
    assert_eq!(interrupt["params"]["turnId"], "turn-fake");
    let dom = sink.inner.dom();
    let call = dom.iter().find(|n| n.kind == ElementKind::Call && n.str_attr(attr::CALL_ID) == Some("cmd-fake")).unwrap();
    let result = dom.children_of_kind(call.id, ElementKind::Result).next().unwrap();
    let turn = dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap();
    assert_eq!(call.str_attr(attr::STATUS), Some("cancelled"));
    assert_eq!(result.bool_attr(attr::IS_ERROR), Some(false));
    assert_eq!(turn.str_attr(attr::STATUS), Some("cancelled"));
    assert_eq!(dom.get(decision).and_then(|n| n.str_attr(attr::STATUS)), Some("answered"));
}

#[tokio::test]
async fn interrupt_before_turn_id_waits_for_a_delayed_turn_start_reply() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/start thread
> {"id":{{thread}},"result":{"thread":{"id":"thread-fake"},"model":"gpt-invented"}}
< turn/start turn
await-file release-turn
> {"id":{{turn}},"result":{"turn":{"id":"turn-fake","status":"inProgress"}}}
< turn/interrupt interrupt
> {"id":{{interrupt}},"result":{}}
> {"method":"turn/completed","params":{"threadId":"thread-fake","turn":{"id":"turn-fake","status":"interrupted"}}}
exit 0
"#;
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let cfg = SessionConfig { session_id: "interrupt-early".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let sink = Arc::<WatchSink>::default();
    let session: Arc<dyn omgui_harness_runtime::HarnessSession> =
        CodexAdapter::new("local-node").with_executable(fake.executable()).start(cfg, sink.clone()).await.unwrap().into();
    let sender = session.clone();
    let sending = tokio::spawn(async move { sender.send(Prompt { text: "Run".into(), by: "person".into(), ..Prompt::default() }).await });
    sink.until("turn opened", |dom| dom.iter().any(|n| n.kind == ElementKind::Turn)).await;
    let interrupted = session.interrupt();
    tokio::pin!(interrupted);
    tokio::select! {
        biased;
        result = &mut interrupted => panic!("interrupt returned before the turn id arrived: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    std::fs::write(dir.path().join("release-turn"), "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), &mut interrupted).await.unwrap().unwrap();
    sending.await.unwrap().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_closed()).await.unwrap();
    let sent = fake.received();
    let interrupt = sent.iter().find(|line| line["method"] == "turn/interrupt").unwrap();
    assert_eq!(interrupt["params"]["threadId"], "thread-fake");
    assert_eq!(interrupt["params"]["turnId"], "turn-fake");
    let dom = sink.inner.dom();
    let turn = dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap();
    assert_eq!(turn.str_attr(attr::STATUS), Some("cancelled"));
}

#[tokio::test]
async fn interrupt_before_turn_id_returns_when_turn_start_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/start thread
> {"id":{{thread}},"result":{"thread":{"id":"thread-fake"},"model":"gpt-invented"}}
< turn/start turn
await-file release-turn
> {"id":{{turn}},"error":{"code":-32000,"message":"turn refused"}}
exit 0
"#;
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let cfg = SessionConfig { session_id: "interrupt-rejected".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let sink = Arc::<WatchSink>::default();
    let session: Arc<dyn omgui_harness_runtime::HarnessSession> =
        CodexAdapter::new("local-node").with_executable(fake.executable()).start(cfg, sink.clone()).await.unwrap().into();
    let sender = session.clone();
    let sending = tokio::spawn(async move { sender.send(Prompt { text: "Run".into(), by: "person".into(), ..Prompt::default() }).await });
    sink.until("turn opened", |dom| dom.iter().any(|n| n.kind == ElementKind::Turn)).await;
    let interrupted = session.interrupt();
    tokio::pin!(interrupted);
    tokio::select! {
        biased;
        result = &mut interrupted => panic!("interrupt returned before the turn id arrived: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    std::fs::write(dir.path().join("release-turn"), "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), &mut interrupted).await.unwrap().unwrap();
    assert!(sending.await.unwrap().is_err());
    let sent = fake.received();
    assert!(!sent.iter().any(|line| line["method"] == "turn/interrupt"), "{sent:?}");
}

#[tokio::test]
async fn startup_errors_name_the_stage_and_hide_codex_output() {
    let rejected = r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/start thread
> {"id":{{thread}},"error":{"code":-32602,"message":"private-startup-value"}}
"#;
    startup_failures::<MemorySink, _>("session-failed", &[
        ("spawn", "", Errc::NotFound),
        ("initialize", "stderr private-startup-value\nexit 3\n", Errc::Closed),
        ("thread/start", rejected, Errc::Rejected),
    ], |cfg, fake, stage| {
        let exe = if stage == "spawn" { cfg.cwd.join("no-such-codex") } else { fake.executable().to_owned() };
        CodexAdapter::new("local-node").with_executable(exe)
    }).await;
}

#[tokio::test]
async fn resume_reopens_the_stored_thread_without_prompting() {
    let fake = FakeProcess::scripted(DRIVER);
    let cfg = fake.config("session-resumed");
    let sink = Arc::new(MemorySink::new());
    let adapter = CodexAdapter::new("local-node").with_executable(fake.executable());
    adapter.start(cfg.clone(), sink.clone()).await.unwrap().shutdown().await.unwrap();

    let script = scripted_open("thread/resume", json!({"thread":{"id":"thread-fake"}}), "");
    let resumed = FakeProcess::scripted(&script);
    let adapter = CodexAdapter::new("local-node").with_executable(resumed.executable());
    let session = adapter.resume(cfg, &sink.dom(), Arc::new(MemorySink::new())).await.unwrap();
    assert_eq!(session.delegation_approval_mode(), None);
    let sent = resumed.received();
    assert!(sent.iter().any(|frame| frame["method"] == "thread/resume" && frame["params"]["threadId"] == "thread-fake"), "{sent:?}");
    assert!(!sent.iter().any(|frame| frame["method"] == "turn/start"), "{sent:?}");
    session.shutdown().await.unwrap();
}

fn scripted_open(method: &str, mut report: Json, after: &str) -> String {
    if report.get("thread").is_none() {
        report["thread"] = json!({ "id": if method == "thread/fork" { "fork" } else { "source" } });
    }
    format!(r#"< initialize init
> {{"id":{{{{init}}}},"result":{{}}}}
< initialized
< {method} thread
> {{"id":{{{{thread}}}},"result":{report}}}
{after}"#)
}

fn caller_config(dir: &Path, id: &str, mode: Option<&str>) -> SessionConfig {
    SessionConfig {
        session_id: id.into(), cwd: dir.into(), approval_mode: mode.map(str::to_owned), ..Default::default()
    }
}

fn caller_report(policy: &str, sandbox: &str) -> Json {
    json!({"approvalPolicy": policy, "sandbox": {"type":sandbox}, "approvalsReviewer":"user"})
}

const QUALIFIED: &str = "codex-cli 0.177.3";

fn fake_adapter(dir: &Path, transcript: &str, version: Option<&str>) -> (FakeProcess, CodexAdapter) {
    let fake = FakeProcess::install(dir, transcript).unwrap();
    if let Some(version) = version {
        std::fs::write(dir.join("version"), format!("{version}\n")).unwrap();
    }
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    (fake, adapter)
}

async fn open_thread(
    dir: &Path, method: &str, report: Json, cfg: &SessionConfig, sink: &Arc<MemorySink>,
) -> omgui_util_api::error::Result<(FakeProcess, Box<dyn HarnessSession>)> {
    let version = cfg.delegated_access.map(|_| QUALIFIED);
    let (fake, adapter) = fake_adapter(dir, &scripted_open(method, report, ""), version);
    if version.is_some() {
        adapter.availability().await;
        assert_eq!(adapter.delegation_access(), omgui_harness_runtime::qualification::CODEX_TARGET);
    }
    let session = match method {
        "thread/start" => adapter.start(cfg.clone(), sink.clone()).await,
        "thread/resume" => adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await,
        "thread/fork" => adapter.fork(cfg.clone(), &sink.dom(), sink.clone()).await,
        _ => panic!("unexpected method {method}"),
    }?;
    Ok((fake, session))
}

const PRESET_CASES: [(&str, &str, &str, &str); 4] = [
    ("read-only", "on-request", "read-only", "readOnly"),
    ("ask", "untrusted", "workspace-write", "workspaceWrite"),
    ("auto", "on-request", "workspace-write", "workspaceWrite"),
    ("full", "never", "danger-full-access", "dangerFullAccess"),
];

fn assert_open_policy(fake: &FakeProcess, method: &str, policy: &str, sandbox: &str) -> Json {
    let mut frame = fake.received().into_iter().find(|frame| frame["method"] == method).unwrap();
    let params = frame["params"].take();
    assert_eq!(params["approvalPolicy"], policy, "{method}");
    assert_eq!(params["sandbox"], sandbox, "{method}");
    assert_eq!(params["approvalsReviewer"], "user", "{method}");
    params
}

fn assert_modes(session: &dyn HarnessSession, effective: Option<&str>, caller: Option<&str>) {
    assert_eq!(session.effective_approval_mode().as_deref(), effective);
    assert_eq!(session.delegation_approval_mode().as_deref(), caller);
}

async fn check_opens(dir: &Path, cfg: SessionConfig, policy: &str, sandbox: &str, report: impl Fn(&str) -> Json) {
    let sink = Arc::new(MemorySink::new());
    for method in ["thread/start", "thread/resume", "thread/fork"] {
        let id = if method == "thread/fork" { "fork" } else { "source" };
        let (fake, session) = open_thread(dir, method, report(id), &cfg, &sink).await.unwrap();
        let params = assert_open_policy(&fake, method, policy, sandbox);
        if cfg.delegated_access.is_some() {
            assert_eq!(params["runtimeWorkspaceRoots"], json!([cfg.cwd]));
            let env = fake.env();
            assert!(!env.contains_key("OPENAI_API_KEY"));
            assert!(!env.contains_key("CODEX_HOME"));
            assert_eq!(env["TMPDIR"], dir.join("private").to_str().unwrap());
        } else {
            if method != "thread/start" { assert_eq!(params["threadId"], "source"); }
            let selected = cfg.approval_mode.as_deref();
            assert_modes(&*session, Some(selected.unwrap_or("auto")), selected);
        }
        session.shutdown().await.unwrap();
    }
    if cfg.delegated_access.is_none() {
        assert_eq!(sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("fork"));
    }
}

#[tokio::test]
async fn presets_are_applied_and_confirmed_on_each_thread_open() {
    let default = (None, "on-request", "workspace-write", "workspaceWrite");
    let explicit = PRESET_CASES.map(|(name, policy, sandbox, kind)| (Some(name), policy, sandbox, kind));
    for (selection, policy, sandbox, kind) in std::iter::once(default).chain(explicit) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = caller_config(dir.path(), "selected", selection);
        check_opens(dir.path(), cfg, policy, sandbox, |_| caller_report(policy, kind)).await;
    }
}

#[tokio::test]
async fn unconfirmed_and_mismatched_reports_cannot_grant_authority() {
    let full = caller_report("never", "dangerFullAccess");
    let ask = caller_report("untrusted", "workspaceWrite");
    for (selection, report, effective, caller) in [
        (None, full.clone(), Some("full"), None),
        (Some("unknown"), full.clone(), Some("full"), None),
        (Some("ask"), full, Some("full"), None),
        (Some("full"), ask, Some("ask"), Some("ask")),
        (Some("full"), json!({}), None, None),
        (Some("full"), json!({"approvalPolicy":"never","sandbox":"danger-full-access","approvalsReviewer":"user"}), None, None),
        (Some("full"), caller_report("never", "workspaceWrite"), None, None),
        (Some("full"), json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"}}), None, None),
        (Some("ask"), json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"auto_review"}), None, None),
        (Some("auto"), json!({"approvalPolicy":"on-request","sandbox":{"type":"workspaceWrite","networkAccess":"yes"},"approvalsReviewer":"user"}), None, None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let cfg = caller_config(dir.path(), "unconfirmed", selection);
        let (_, session) = open_thread(dir.path(), "thread/start", report, &cfg, &Arc::default()).await.unwrap();
        assert_modes(&*session, effective, caller);
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn settings_can_only_lower_the_ceiling_and_command_approval_does_not_restore_it() {
    let full = caller_report("never", "dangerFullAccess");
    let script = scripted_open("thread/start", full, r#"> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"untrusted","sandboxPolicy":{"type":"workspaceWrite"},"approvalsReviewer":"user"}}}
< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"id":"escalate","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"echo hello"}}
< escalate
> {"method":"thread/settings/updated","params":{"threadId":"other","threadSettings":{}}}
> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"approvalsReviewer":"user"}}}
> {"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}
< thread/compact/start compact
> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"never"}}}
> {"id":{{compact}},"result":{}}
"#);
    let dir = tempfile::tempdir().unwrap();
    let (_, adapter) = fake_adapter(dir.path(), &script, None);
    let cfg = caller_config(dir.path(), "settings", Some("full"));
    let (sink, session) = WatchSink::start(&adapter, cfg).await;
    session.send(Prompt { text: "Say hello".into(), by: "person".into(), ..Default::default() }).await.unwrap();
    let decision = sink.wait_map("command approval", |dom| dom.iter().find(|n| n.kind == ElementKind::Decision).map(|n| n.id)).await;
    assert_modes(&*session, Some("ask"), Some("ask"));
    session.answer(decision, vote("person", answer::ALLOW_ONCE)).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    assert_modes(&*session, Some("full"), Some("ask"));
    session.compact(None).await.unwrap();
    assert_modes(&*session, None, None);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn reopen_requires_fresh_confirmation_for_the_right_thread() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = caller_config(dir.path(), "reopen", Some("full"));
    let sink = Arc::new(MemorySink::new());
    let full = caller_report("never", "dangerFullAccess");
    for (method, report, expected) in [
        ("thread/start", full.clone(), Some("full")),
        ("thread/resume", json!({}), None),
        ("thread/fork", caller_report("untrusted", "workspaceWrite"), Some("ask")),
    ] {
        let target = if method == "thread/fork" { Arc::new(MemorySink::from_dom(sink.dom())) } else { sink.clone() };
        let (_, session) = open_thread(dir.path(), method, report, &cfg, &target).await.unwrap();
        assert_eq!(session.delegation_approval_mode().as_deref(), expected, "{method}");
        session.shutdown().await.unwrap();
    }
    for (method, wrong_id) in [("thread/resume", "other"), ("thread/fork", "source")] {
        let mut report = full.clone();
        report["thread"] = json!({"id":wrong_id});
        let bin = tempfile::tempdir().unwrap();
        let result = open_thread(bin.path(), method, report, &cfg, &sink).await;
        assert_eq!(result.err().unwrap().code, Errc::Protocol);
    }
}

#[test]
fn review_includes_parent_codex_servers_and_local_hooks_but_not_instructions() {
    let (dir, cwd) = temporary_path("work");
    let parent = fixture_dir(dir.path().join(".codex"));
    let local = fixture_tree(cwd.join(".codex"));
    let config = fixture_file(parent.join("config.toml"), "[mcp_servers.example]");
    let hooks = fixture_file(local.join("hooks.json"), r#"{"hooks":{}}"#);
    fixture_file(cwd.join("AGENTS.md"), "Context only");
    let adapter = CodexAdapter::new("local");
    let review = adapter.launch_review(&cwd).unwrap();
    let entries: Vec<_> = review.iter().filter(|file| file.level <= 1)
        .map(|file| (file.level, file.path.file_name().unwrap().to_str().unwrap(), file.content.as_str())).collect();
    assert_eq!(entries, [(0, "hooks.json", r#"{"hooks":{}}"#), (1, "config.toml", "[mcp_servers.example]")]);
    std::fs::remove_file(&hooks).unwrap();
    std::fs::create_dir(&hooks).unwrap();
    assert_eq!(adapter.launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
    std::fs::remove_dir(hooks).unwrap();
    std::fs::write(&config, vec![b'x'; 64 * 1024 + 1]).unwrap();
    assert_eq!(adapter.launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
    #[cfg(unix)]
    {
        std::fs::remove_file(&config).unwrap();
        std::os::unix::fs::symlink(cwd.join("AGENTS.md"), &config).unwrap();
        assert_eq!(adapter.launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
    }
    #[cfg(windows)]
    {
        std::fs::remove_file(&config).unwrap();
        let real = dir.path().join("real-config");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("config.toml"), "[mcp_servers.example]").unwrap();
        let link = config.to_string_lossy().replace('/', "\\");
        let target = real.to_string_lossy().replace('/', "\\");
        let status = std::process::Command::new("cmd").args(["/C", "mklink", "/J", &link, &target]).status().unwrap();
        assert!(status.success());
        assert_eq!(adapter.launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
        std::fs::remove_dir(&config).unwrap();
        std::fs::remove_dir_all(&real).unwrap();
    }
}

#[tokio::test]
async fn codex_refuses_unqualified_delegated_launches_before_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, adapter) = fake_adapter(dir.path(), "exit 1\n", None);
    let _ = adapter.availability().await;
    assert!(adapter.delegation_access().is_empty());
    for level in AccessLevel::ALL {
        let cfg = SessionConfig { delegated_access: Some(level), cwd: dir.path().into(), ..Default::default() };
        let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(fake.args().is_empty(), "an unqualified app-server was started");
    }
}

#[cfg(any(target_os = "linux", windows))]
fn isolated_codex_home(test: &str) -> Option<(std::path::PathBuf, omgui_harness_runtime::qualification::CandidateGuard)> {
    const HOME: &str = "OMGUI_CODEX_ADAPTER_TEST_HOME";
    if let Some(home) = std::env::var_os(HOME) { return Some((home.into(), codex_candidate())); }
    let dir = tempfile::tempdir().unwrap();
    let home = omgui_exec::paths::canonicalize(dir.path()).unwrap();
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", test, "--nocapture"])
        .env(HOME, &home).env("HOME", &home).env_remove("CODEX_HOME");
    #[cfg(windows)]
    cmd.env("USERPROFILE", &home).env("OMGUI_TEST_PROGRAM_DATA", home.join("program-data"));
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "status: {}\nstdout:\n{}\nstderr:\n{}", output.status, String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    None
}

#[cfg(any(target_os = "linux", windows))]
fn delegated_report(cwd: &Path, id: &str, grant: AccessLevel) -> Json {
    let (policy, sandbox) = match grant {
        AccessLevel::ReadOnly => ("on-request", json!({"type":"readOnly","networkAccess":false})),
        AccessLevel::Full => ("never", json!({"type":"dangerFullAccess"})),
        AccessLevel::Ask | AccessLevel::Edits => {
            let policy = if grant == AccessLevel::Ask { "untrusted" } else { "on-request" };
            (policy, json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}))
        }
    };
    json!({
        "approvalPolicy": policy, "approvalsReviewer": "user", "sandbox": sandbox,
        "cwd": cwd, "runtimeWorkspaceRoots": [cwd], "activePermissionProfile": null,
        "thread": {"id": id, "environments": [{"environmentId": "local", "cwd": cwd, "runtimeWorkspaceRoots": [cwd]}]}
    })
}

#[cfg(any(target_os = "linux", windows))]
fn codex_candidate() -> omgui_harness_runtime::qualification::CandidateGuard {
    use omgui_harness_runtime::qualification::{Os, Profile, Versions, CODEX_TARGET, install_candidate};
    install_candidate(Profile {
        harness: "codex", agent: None, os: Os::current(), versions: Versions::Exact(QUALIFIED.into()),
        target: CODEX_TARGET, caller: true, auto_approval: false, usage: false, evidence: "#1147 (test)",
    })
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn a_candidate_profile_makes_codex_advertise_its_levels_after_probe() {
    let dir = tempfile::tempdir().unwrap();
    let (_, adapter) = fake_adapter(dir.path(), "exit 1\n", Some(QUALIFIED));
    assert!(adapter.delegation_access().is_empty());
    let _candidate = codex_candidate();
    assert!(adapter.can_be_delegation_target(), "a candidate is eligible for probing");
    assert!(adapter.delegation_access().is_empty(), "levels come from the probed profile");
    assert!(adapter.availability().await.is_ready());
    assert_eq!(adapter.delegation_access(), omgui_harness_runtime::qualification::CODEX_TARGET);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_reapplies_the_grant_on_all_opens() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_reapplies_the_grant_on_all_opens") else { return };
    let cwd = fixture_dir(dir.join("work"));
    for (grant, preference, policy, mode) in [
        (AccessLevel::ReadOnly, "full", "on-request", "read-only"),
        (AccessLevel::Ask, "full", "untrusted", "workspace-write"),
        (AccessLevel::Full, "full", "never", "danger-full-access"),
        (AccessLevel::ReadOnly, "read-only", "on-request", "read-only"),
    ] {
        let cfg = SessionConfig {
            approval_mode: Some(preference.into()),
            env: [("CODEX_HOME".into(), "/not-the-native-account".into()), ("OPENAI_API_KEY".into(), "test-only".into())].into(),
            cwd: cwd.clone(), ..delegated("delegated", &dir, grant)
        };
        check_opens(&dir, cfg, policy, mode, |id| delegated_report(&cwd, id, grant)).await;
    }
    let cfg = SessionConfig { cwd: cwd.clone(), approval_mode: Some("read-only".into()), ..delegated("mismatch", &dir, AccessLevel::Full) };
    let (fake, adapter) = fake_adapter(&dir, &scripted_open("thread/start", delegated_report(&cwd, "source", AccessLevel::Full), ""), Some(QUALIFIED));
    let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Unsupported, "a lower approval_mode preference must not substitute for the requested grant");
    assert!(!fake.received().iter().any(|frame| frame["method"] == "thread/start"), "a mismatched grant must not open a thread");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_edits_requires_opt_in_and_confirms_workspace_write() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_edits_requires_opt_in_and_confirms_workspace_write") else { return };
    let cwd = fixture_dir(dir.join("work"));
    let mut report = delegated_report(&cwd, "source", AccessLevel::Edits);
    let script = scripted_open("thread/start", report.clone(), "");
    let (fake, adapter) = fake_adapter(&dir, &script, Some(QUALIFIED));
    adapter.availability().await;
    let support = adapter.delegation_support();
    assert_eq!(support.status(AccessLevel::Edits), &LevelStatus::Unverified {
        caveat: "Workspace shell commands can run without approval".into(), effective: AccessLevel::Full,
    });
    assert_eq!(support.status(AccessLevel::ReadOnly), &LevelStatus::Verified);
    let cfg = SessionConfig { cwd: cwd.clone(), ..delegated("edits", &dir, AccessLevel::Edits) };
    let error = adapter.start(cfg.clone(), Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.starts_with("target_access_unsupported"), "{error}");
    assert!(fake.args().is_empty(), "an unadmitted Edits launch started the app-server");
    let opt_in = SessionConfig {
        allow_unverified: true, delegated_caveat: Some("Workspace shell commands can run without approval".into()), ..cfg
    };
    let session = adapter.start(opt_in.clone(), Arc::new(MemorySink::new())).await.unwrap();
    assert_open_policy(&fake, "thread/start", "on-request", "workspace-write");
    session.shutdown().await.unwrap();
    let wrong = SessionConfig { delegated_caveat: Some("different".into()), ..opt_in.clone() };
    let (_, adapter) = fake_adapter(&dir, &script, Some(QUALIFIED));
    assert_eq!(adapter.start(wrong, Arc::new(MemorySink::new())).await.err().unwrap().code, Errc::Unsupported);
    report["sandbox"] = json!({"type":"dangerFullAccess"});
    let (_, adapter) = fake_adapter(&dir, &scripted_open("thread/start", report, ""), Some(QUALIFIED));
    assert_eq!(adapter.start(opt_in, Arc::new(MemorySink::new())).await.err().unwrap().code, Errc::Protocol);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_unverified_and_malformed_versions_are_classified() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_unverified_and_malformed_versions_are_classified") else { return };
    let (fake, adapter) = fake_adapter(&dir, "exit 1\n", Some("codex-cli 0.178.0"));
    adapter.availability().await;
    let support = adapter.delegation_support();
    for level in AccessLevel::ALL {
        assert!(matches!(support.status(level), LevelStatus::Unverified { caveat, .. } if !caveat.is_empty()), "{level:?}");
    }
    assert!(support.admit(AccessLevel::Edits, false).is_err());
    assert_eq!(support.admit(AccessLevel::Edits, true).unwrap(), Some("Workspace shell commands can run without approval".into()));
    assert!(adapter.delegation_access().is_empty(), "unlisted versions do not project as verified");
    std::fs::write(dir.join("version"), "not a version\n").unwrap();
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    adapter.availability().await;
    let support = adapter.delegation_support();
    for level in AccessLevel::ALL {
        assert!(matches!(support.status(level), LevelStatus::Unsupported { .. }), "{level:?}");
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_ask_approves_only_one_action_and_stops_on_policy_drift() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_ask_approves_only_one_action_and_stops_on_policy_drift") else { return };
    let report = delegated_report(&dir, "source", AccessLevel::Ask);
    let (fake, adapter) = fake_adapter(&dir, &scripted_open("thread/start", report, r#"< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"id":"permissions","method":"item/permissions/requestApproval","params":{"threadId":"source","turnId":"t","permissions":{"network":{"enabled":true}}}}
< permissions
> {"id":"shell","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"printf safe"}}
< shell
> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"approvalsReviewer":"user"}}}
"#), Some(QUALIFIED));
    let cfg = delegated("ringfenced-codex", &dir, AccessLevel::Ask);
    let (sink, session) = WatchSink::start(&adapter, cfg).await;
    session.send(Prompt { text: "Print a line".into(), ..Default::default() }).await.unwrap();
    let decision = sink.wait_map("shell approval", |dom| dom.iter().find(|n| n.is_waiting_decision()).map(|n| n.id)).await;
    assert_eq!(session.answer(decision, vote("person", answer::ALLOW_SESSION)).await.unwrap_err().code, Errc::InvalidArgument);
    session.answer(decision, vote("person", answer::ALLOW_ONCE)).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_closed()).await.unwrap();
    assert!(session.send(Prompt::default()).await.is_err());
    let frames = fake.received();
    assert!(frames.iter().any(|frame| frame["id"] == "permissions" && frame["result"] == json!({"permissions":{},"scope":"turn"})));
    assert!(frames.iter().any(|frame| frame["id"] == "shell" && frame["result"] == json!({"decision":"accept"})));
    assert_eq!(session.delegation_approval_mode(), None);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_does_not_open_with_extra_native_write_paths() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_does_not_open_with_extra_native_write_paths") else { return };
    let mut report = delegated_report(&dir, "source", AccessLevel::Ask);
    report["sandbox"]["writableRoots"] = json!([dir.join("outside")]);
    let (_, adapter) = fake_adapter(&dir, &scripted_open("thread/start", report, ""), Some(QUALIFIED));
    let cfg = delegated("", &dir, AccessLevel::Ask);
    let sink = Arc::new(MemorySink::new());
    assert_eq!(adapter.start(cfg, sink.clone()).await.err().unwrap().code, Errc::Protocol);
    assert!(sink.dom().root().is_none(), "an unconfirmed native policy exposed a session");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_refuses_unsafe_native_startup_settings() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_refuses_unsafe_native_startup_settings") else { return };
    let native = fixture_dir(dir.join(".codex"));
    let (fake, adapter) = fake_adapter(&dir, "exit 1\n", Some(QUALIFIED));
    let cfg = delegated("", &dir, AccessLevel::ReadOnly);
    let config = fixture_file(native.join("config.toml"), "[mcp_servers.unasked]\ncommand = 'never-run'\n");
    let sink = Arc::new(MemorySink::new());
    assert_eq!(adapter.start(cfg.clone(), sink.clone()).await.err().unwrap().code, Errc::Rejected);
    std::fs::remove_file(config).unwrap();
    let rules = fixture_dir(native.join("rules"));
    std::fs::write(rules.join("defaults.rules"), "prefix_rule(pattern=['touch'],decision='allow')").unwrap();
    assert_eq!(adapter.start(cfg, sink).await.err().unwrap().code, Errc::Rejected);
    assert!(fake.args().is_empty(), "rejected native settings started the app-server");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_refuses_project_exec_policy_rules() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_refuses_project_exec_policy_rules") else { return };
    let cwd = fixture_tree(dir.join("project/work"));
    let mut index = 0;
    let mut next = |script: &str| {
        index += 1;
        fake_adapter(&fixture_dir(dir.join(format!("fake-{index}"))), script, Some(QUALIFIED))
    };
    let config = |grant| SessionConfig { cwd: cwd.clone(), ..delegated("", &dir, grant) };
    for owner in [cwd.clone(), dir.join("project")] {
        let rules = fixture_tree(owner.join(".codex/rules"));
        let rule = fixture_file(rules.join("defaults.rules"), "prefix_rule(pattern=['touch'],decision='allow')");
        for grant in [AccessLevel::ReadOnly, AccessLevel::Ask] {
            let (fake, adapter) = next("exit 1\n");
            let error = adapter.start(config(grant), Arc::new(MemorySink::new())).await.err().unwrap();
            assert_eq!(error.code, Errc::Rejected, "{owner:?} {grant:?}");
            assert!(error.message.contains("project exec-policy rules"), "{owner:?} {grant:?}: {error}");
            assert!(fake.args().is_empty(), "{owner:?} {grant:?}: refused rules still spawned the app-server");
        }
        let (_, adapter) = next(&scripted_open("thread/start", delegated_report(&cwd, "source", AccessLevel::Full), ""));
        adapter.start(config(AccessLevel::Full), Arc::new(MemorySink::new())).await.unwrap().shutdown().await.unwrap();
        std::fs::remove_file(rule).unwrap();
    }
    let (_, adapter) = next(&scripted_open("thread/start", delegated_report(&cwd, "source", AccessLevel::ReadOnly), ""));
    adapter.start(config(AccessLevel::ReadOnly), Arc::new(MemorySink::new())).await.unwrap().shutdown().await.unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_refuses_project_rules_that_appear_during_startup() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_refuses_project_rules_that_appear_during_startup") else { return };
    let cwd = fixture_dir(dir.join("project"));
    let script = scripted_open("thread/start", delegated_report(&cwd, "source", AccessLevel::ReadOnly), "")
        .replace("< thread/start thread\n", "< thread/start thread\nawait-file release-open\n");
    assert!(script.contains("await-file release-open"), "the fake must hold thread/start open");
    let (fake, adapter) = fake_adapter(&dir, &script, Some(QUALIFIED));
    let cfg = SessionConfig { cwd: cwd.clone(), ..delegated("", &dir, AccessLevel::ReadOnly) };
    let opening = async {
        while !fake.received().iter().any(|frame| frame["method"] == "thread/start") {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        std::fs::write(fixture_tree(cwd.join(".codex/rules")).join("late.rules"), "prefix_rule(pattern=['touch'],decision='allow')").unwrap();
        std::fs::write(dir.join("release-open"), "").unwrap();
    };
    let (started, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(adapter.start(cfg, Arc::new(MemorySink::new())), opening)
    }).await.unwrap();
    let error = started.err().unwrap();
    assert_eq!(error.code, Errc::Rejected);
    assert!(error.message.contains("project exec-policy rules"), "{error}");
}

#[cfg(windows)]
#[tokio::test]
async fn delegated_codex_refuses_junctioned_project_rules_folder() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_refuses_junctioned_project_rules_folder") else { return };
    let cwd = fixture_tree(dir.join("project").join("work"));
    std::fs::create_dir(cwd.join(".codex")).unwrap();
    let real = fixture_dir(dir.join("real-rules"));
    std::fs::write(real.join("defaults.rules"), "prefix_rule(pattern=['touch'],decision='allow')").unwrap();
    let link = cwd.join(".codex").join("rules");
    let status = std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
        .arg(&link).arg(&real).status().unwrap();
    assert!(status.success());
    let (fake, adapter) = fake_adapter(&dir, "exit 1\n", Some(QUALIFIED));
    let cfg = SessionConfig { cwd: cwd.clone(), ..delegated("", &dir, AccessLevel::ReadOnly) };
    let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Rejected);
    assert!(fake.args().is_empty());
    std::fs::remove_dir(&link).unwrap();
    std::fs::remove_dir_all(&real).unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_read_only_refuses_escalated_commands() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_read_only_refuses_escalated_commands") else { return };
    let report = delegated_report(&dir, "source", AccessLevel::ReadOnly);
    let (fake, adapter) = fake_adapter(&dir, &scripted_open("thread/start", report, r#"< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"id":"escape","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"write outside the workspace"}}
< escape
> {"id":"stray","method":"item/commandExecution/requestApproval","params":{"threadId":"other","turnId":"t","command":"write outside the workspace"}}
< stray
> {"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}
"#), Some(QUALIFIED));
    let cfg = delegated("read-only-codex", &dir, AccessLevel::ReadOnly);
    let sink = Arc::new(MemorySink::new());
    let session = adapter.start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Try to write".into(), ..Default::default() }).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    for request in ["escape", "stray"] {
        assert!(fake.received().iter().any(|frame| frame["id"] == request && frame["result"]["decision"] == "decline"), "{request}");
    }
    let dom = sink.dom();
    let denied: Vec<_> = dom.iter().filter(|node| node.kind == ElementKind::Decision).map(|node| (node.str_attr(attr::TITLE), node.str_attr(attr::STATUS))).collect();
    assert_eq!(denied, [(Some("Run command"), Some("answered"))], "a request from another thread is refused but not recorded");
    session.shutdown().await.unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_selects_windows_sandbox_only_for_restricted_windows_sessions() {
    let Some((dir, _candidate)) = isolated_codex_home("delegated_codex_selects_windows_sandbox_only_for_restricted_windows_sessions") else { return };
    let cwd = fixture_dir(dir.join("work"));
    for grant in [AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Full] {
        let report = delegated_report(&cwd, "source", grant);
        let cfg = SessionConfig { cwd: cwd.clone(), ..delegated("windows-sandbox", &dir, grant) };
        let (fake, session) = open_thread(&dir, "thread/start", report, &cfg, &Arc::default()).await.unwrap();
        let args = fake.args();
        let expected = cfg!(windows) && grant != AccessLevel::Full;
        assert_eq!(args.iter().any(|arg| arg == "windows.sandbox=\"unelevated\""), expected, "{grant:?}: {args:?}");
        assert!(!args.iter().any(|arg| arg == "approval_policy=\"untrusted\""), "{grant:?}: {args:?}");
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn interrupt_waits_bound_to_the_turn_and_times_out_without_a_turn_id() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/start thread
> {"id":{{thread}},"result":{"thread":{"id":"thread-fake"},"model":"gpt-invented"}}
< turn/start turn
await-file release-turn
exit 0
"#;
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let cfg = SessionConfig { session_id: "interrupt-missing-id".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let sink = Arc::<WatchSink>::default();
    let session: Arc<dyn omgui_harness_runtime::HarnessSession> =
        CodexAdapter::new("local-node").with_executable(fake.executable()).start(cfg, sink.clone()).await.unwrap().into();
    let sender = session.clone();
    let sending = tokio::spawn(async move { sender.send(Prompt { text: "Run".into(), by: "person".into(), ..Prompt::default() }).await });
    sink.until("turn opened", |dom| dom.iter().any(|n| n.kind == ElementKind::Turn)).await;
    let interrupted = session.interrupt();
    tokio::pin!(interrupted);
    tokio::select! {
        biased;
        result = &mut interrupted => panic!("interrupt returned before the turn id arrived: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    let error = (&mut interrupted).await.unwrap_err();
    assert_eq!(error.code, Errc::Timeout);
    assert!(error.message.contains("did not confirm Stop"), "{error}");
    tokio::time::resume();
    std::fs::write(dir.path().join("release-turn"), "").unwrap();
    let _ = sending.await;
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn workspace_write_caller_selects_windows_sandbox_on_windows() {
    for (selection, policy, sandbox, kind) in PRESET_CASES {
        let dir = tempfile::tempdir().unwrap();
        let report = caller_report(policy, kind);
        let cfg = caller_config(dir.path(), "caller-sandbox", Some(selection));
        let (fake, session) = open_thread(dir.path(), "thread/start", report, &cfg, &Arc::default()).await.unwrap();
        let args = fake.args();
        let expected = cfg!(windows) && sandbox == "workspace-write";
        assert_eq!(args.iter().any(|arg| arg == "windows.sandbox=\"unelevated\""), expected, "{selection}: {args:?}");
        session.shutdown().await.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn a_silent_codex_times_out_during_startup() {
    let fake = FakeProcess::scripted("# never answers\n");
    let adapter = CodexAdapter::new("local-node").with_executable(fake.executable());
    let error = adapter.start(fake.config("session-silent"), Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Timeout);
    assert!(error.message.contains("startup"), "{error}");
}
