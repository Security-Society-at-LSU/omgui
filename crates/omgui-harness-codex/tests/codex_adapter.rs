use omgui_base_api::delegation::AccessLevel;
use omgui_harness_runtime::{Adapter, LevelStatus, SessionConfig};
use omgui_harness_api::{Answer, Prompt};
use omgui_account_api::{McpServerSpec, McpTransport};
use omgui_core::MemorySink;
use omgui_core_api::{ElementKind, attr};
use omgui_core_api::answer;
use omgui_harness_codex::CodexAdapter;
use omgui_harness::testing::{FakeProcess, WatchSink};
use omgui_util_api::error::Errc;
use serde_json::{Value as Json, json};
use std::sync::Arc;

#[tokio::test]
async fn fake_codex_process_drives_turn_and_receives_session_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), include_str!("../../omgui-harness/fixtures/codex/driver.script")).unwrap();
    let cfg = SessionConfig {
        session_id: "session-invented".into(), node: "local-node".into(), cwd: dir.path().into(),
        model: Some("gpt-invented".into()),
        mcp_servers: vec![
            McpServerSpec { name: "inventory".into(), transport: McpTransport::Stdio {
                command: "inventory-mcp".into(), args: vec!["--stdio".into()], env: Default::default(),
            }},
            McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
                url: "http://127.0.0.1:9/loa".into(),
                headers: [("Authorization".to_owned(), "Bearer loa-token".to_owned())].into(),
            }},
        ], ..SessionConfig::default()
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
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "person".into(), ..Default::default() }).await.unwrap();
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
    let cases = [
        ("spawn", String::new(), Errc::NotFound, true),
        ("initialize", "stderr private-startup-value\nexit 3\n".to_owned(), Errc::Closed, false),
        ("thread/start", rejected.to_owned(), Errc::Rejected, false),
    ];
    for (stage, script, code, missing) in cases {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let executable = if missing { dir.path().join("no-such-codex") } else { fake.executable().to_owned() };
        let adapter = CodexAdapter::new("local-node").with_executable(executable);
        let cfg = SessionConfig { session_id: "session-failed".into(), cwd: dir.path().into(), ..SessionConfig::default() };
        let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, code, "{stage}");
        assert!(error.message.contains(stage), "{stage}: {error}");
        assert!(!error.message.contains("private-startup-value"), "{stage}: {error}");
    }
}

#[tokio::test]
async fn resume_reopens_the_stored_thread_without_prompting() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), include_str!("../../omgui-harness/fixtures/codex/driver.script")).unwrap();
    let cfg = SessionConfig { session_id: "session-resumed".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let sink = Arc::new(MemorySink::new());
    let adapter = CodexAdapter::new("local-node").with_executable(fake.executable());
    adapter.start(cfg.clone(), sink.clone()).await.unwrap().shutdown().await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let resumed = FakeProcess::install(dir.path(), r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/resume resume
> {"id":{{resume}},"result":{"thread":{"id":"thread-fake"}}}
"#).unwrap();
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

#[tokio::test]
async fn presets_are_applied_and_confirmed_on_each_thread_open() {
    let cases = [
        (None, "on-request", "workspace-write", "workspaceWrite"),
        (Some("read-only"), "on-request", "read-only", "readOnly"),
        (Some("ask"), "untrusted", "workspace-write", "workspaceWrite"),
        (Some("auto"), "on-request", "workspace-write", "workspaceWrite"),
        (Some("full"), "never", "danger-full-access", "dangerFullAccess"),
    ];
    for (selection, policy, sandbox, kind) in cases {
        let dir = tempfile::tempdir().unwrap();
        let cfg = SessionConfig {
            session_id: "selected".into(), cwd: dir.path().into(), approval_mode: selection.map(str::to_owned), ..Default::default()
        };
        let sink = Arc::new(MemorySink::new());
        for method in ["thread/start", "thread/resume", "thread/fork"] {
            let report = json!({"approvalPolicy": policy, "sandbox": {"type":kind}, "approvalsReviewer":"user"});
            let fake = FakeProcess::install(dir.path(), &scripted_open(method, report, "")).unwrap();
            let adapter = CodexAdapter::new("local").with_executable(fake.executable());
            let session = match method {
                "thread/start" => adapter.start(cfg.clone(), sink.clone()).await,
                "thread/resume" => adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await,
                _ => adapter.fork(cfg.clone(), &sink.dom(), sink.clone()).await,
            }.unwrap();
            let sent = fake.received();
            let params = &sent.iter().find(|frame| frame["method"] == method).unwrap()["params"];
            assert_eq!(params["approvalPolicy"], policy, "{method}");
            assert_eq!(params["sandbox"], sandbox, "{method}");
            assert_eq!(params["approvalsReviewer"], "user", "{method}");
            if method != "thread/start" { assert_eq!(params["threadId"], "source"); }
            assert_eq!(session.effective_approval_mode().as_deref(), Some(selection.unwrap_or("auto")), "{method}");
            assert_eq!(session.delegation_approval_mode().as_deref(), selection, "{method}");
            session.shutdown().await.unwrap();
        }
        assert_eq!(sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("fork"));
    }
}

#[tokio::test]
async fn unconfirmed_and_mismatched_reports_cannot_grant_authority() {
    let full = json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"},"approvalsReviewer":"user"});
    let ask = json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"user"});
    for (selection, report, effective, caller) in [
        (None, full.clone(), Some("full"), None),
        (Some("unknown"), full.clone(), Some("full"), None),
        (Some("ask"), full, Some("full"), None),
        (Some("full"), ask, Some("ask"), Some("ask")),
        (Some("full"), json!({}), None, None),
        (Some("full"), json!({"approvalPolicy":"never","sandbox":"danger-full-access","approvalsReviewer":"user"}), None, None),
        (Some("full"), json!({"approvalPolicy":"never","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"user"}), None, None),
        (Some("full"), json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"}}), None, None),
        (Some("ask"), json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"auto_review"}), None, None),
        (Some("auto"), json!({"approvalPolicy":"on-request","sandbox":{"type":"workspaceWrite","networkAccess":"yes"},"approvalsReviewer":"user"}), None, None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &scripted_open("thread/start", report, "")).unwrap();
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        let cfg = SessionConfig {
            session_id: "unconfirmed".into(), cwd: dir.path().into(), approval_mode: selection.map(str::to_owned), ..Default::default()
        };
        let session = adapter.start(cfg, Arc::new(MemorySink::new())).await.unwrap();
        assert_eq!(session.effective_approval_mode().as_deref(), effective);
        assert_eq!(session.delegation_approval_mode().as_deref(), caller);
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn settings_can_only_lower_the_ceiling_and_command_approval_does_not_restore_it() {
    let full = json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"},"approvalsReviewer":"user"});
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
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let cfg = SessionConfig {
        session_id: "settings".into(), cwd: dir.path().into(), approval_mode: Some("full".into()), ..Default::default()
    };
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Say hello".into(), by: "person".into(), ..Default::default() }).await.unwrap();
    sink.until("command approval", |dom| dom.iter().any(|n| n.kind == ElementKind::Decision)).await;
    let decision = sink.inner.dom().iter().find(|n| n.kind == ElementKind::Decision).unwrap().id;
    assert_eq!(session.effective_approval_mode().as_deref(), Some("ask"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("ask"));
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "person".into(), ..Default::default() }).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    assert_eq!(session.effective_approval_mode().as_deref(), Some("full"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("ask"));
    session.compact(None).await.unwrap();
    assert_eq!(session.effective_approval_mode(), None);
    assert_eq!(session.delegation_approval_mode(), None);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn reopen_requires_fresh_confirmation_for_the_right_thread() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = SessionConfig {
        session_id: "reopen".into(), cwd: dir.path().into(), approval_mode: Some("full".into()), ..Default::default()
    };
    let sink = Arc::new(MemorySink::new());
    let full = json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"},"approvalsReviewer":"user"});
    for (method, report, expected) in [
        ("thread/start", full.clone(), Some("full")),
        ("thread/resume", json!({}), None),
        ("thread/fork", json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"user"}), Some("ask")),
    ] {
        let fake = FakeProcess::install(dir.path(), &scripted_open(method, report, "")).unwrap();
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        let session = match method {
            "thread/start" => adapter.start(cfg.clone(), sink.clone()).await,
            "thread/resume" => adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await,
            _ => adapter.fork(cfg.clone(), &sink.dom(), Arc::new(MemorySink::from_dom(sink.dom()))).await,
        }.unwrap();
        assert_eq!(session.delegation_approval_mode().as_deref(), expected, "{method}");
        session.shutdown().await.unwrap();
    }
    for (method, wrong_id) in [("thread/resume", "other"), ("thread/fork", "source")] {
        let mut report = full.clone();
        report["thread"] = json!({"id":wrong_id});
        let bin = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(bin.path(), &scripted_open(method, report, "")).unwrap();
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        let result = if method == "thread/resume" {
            adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await
        } else {
            adapter.fork(cfg.clone(), &sink.dom(), sink.clone()).await
        };
        assert_eq!(result.err().unwrap().code, Errc::Protocol);
    }
}

#[test]
fn review_includes_parent_codex_servers_and_local_hooks_but_not_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    let config = dir.path().join(".codex/config.toml");
    std::fs::create_dir(dir.path().join(".codex")).unwrap();
    std::fs::create_dir_all(cwd.join(".codex")).unwrap();
    std::fs::write(&config, "[mcp_servers.example]").unwrap();
    std::fs::write(cwd.join(".codex/hooks.json"), r#"{"hooks":{}}"#).unwrap();
    std::fs::write(cwd.join("AGENTS.md"), "Context only").unwrap();
    let adapter = CodexAdapter::new("local");
    let review = adapter.launch_review(&cwd).unwrap();
    let entries: Vec<_> = review.iter().filter(|file| file.level <= 1)
        .map(|file| (file.level, file.path.file_name().unwrap().to_str().unwrap(), file.content.as_str())).collect();
    assert_eq!(entries, [(0, "hooks.json", r#"{"hooks":{}}"#), (1, "config.toml", "[mcp_servers.example]")]);
    std::fs::remove_file(cwd.join(".codex/hooks.json")).unwrap();
    std::fs::create_dir(cwd.join(".codex/hooks.json")).unwrap();
    assert_eq!(adapter.launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
    std::fs::remove_dir(cwd.join(".codex/hooks.json")).unwrap();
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
    let fake = FakeProcess::install(dir.path(), "exit 1\n").unwrap();
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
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
fn isolated_codex_home(test: &str) -> Option<std::path::PathBuf> {
    const HOME: &str = "OMGUI_CODEX_ADAPTER_TEST_HOME";
    if let Some(home) = std::env::var_os(HOME) { return Some(home.into()); }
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
fn delegated_report(cwd: &std::path::Path, id: &str, policy: &str, sandbox: Json) -> Json {
    json!({
        "approvalPolicy": policy, "approvalsReviewer": "user", "sandbox": sandbox,
        "cwd": cwd, "runtimeWorkspaceRoots": [cwd], "activePermissionProfile": null,
        "thread": {"id": id, "environments": [{"environmentId": "local", "cwd": cwd, "runtimeWorkspaceRoots": [cwd]}]}
    })
}

#[cfg(any(target_os = "linux", windows))]
fn qualified_fake(dir: &std::path::Path, transcript: &str) -> FakeProcess {
    let fake = FakeProcess::install(dir, transcript).unwrap();
    std::fs::write(dir.join("version"), "codex-cli 0.177.3\n").unwrap();
    fake
}

#[cfg(any(target_os = "linux", windows))]
fn codex_candidate() -> omgui_harness_runtime::qualification::CandidateGuard {
    use omgui_harness_runtime::qualification::{Os, Profile, Versions, CODEX_TARGET, install_candidate};
    install_candidate(Profile {
        harness: "codex", agent: None, os: Os::current(), versions: Versions::Exact("codex-cli 0.177.3".into()),
        target: CODEX_TARGET, caller: true, auto_approval: false, usage: false, evidence: "#1147 (test)",
    })
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn a_candidate_profile_makes_codex_advertise_its_levels_after_probe() {
    let dir = tempfile::tempdir().unwrap();
    let fake = qualified_fake(dir.path(), "exit 1\n");
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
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
    let Some(dir) = isolated_codex_home("delegated_codex_reapplies_the_grant_on_all_opens") else { return };
    let _candidate = codex_candidate();
    let cwd = dir.join("work");
    std::fs::create_dir(&cwd).unwrap();
    for (grant, preference, policy, mode, sandbox) in [
        (AccessLevel::ReadOnly, "full", "on-request", "read-only", json!({"type":"readOnly","networkAccess":false})),
        (AccessLevel::Ask, "full", "untrusted", "workspace-write", json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true})),
        (AccessLevel::Full, "full", "never", "danger-full-access", json!({"type":"dangerFullAccess"})),
        (AccessLevel::ReadOnly, "read-only", "on-request", "read-only", json!({"type":"readOnly","networkAccess":false})),
    ] {
        let cfg = SessionConfig {
            session_id: "delegated".into(), cwd: cwd.clone(), private_dir: Some(dir.join("private")),
            approval_mode: Some(preference.into()), delegated_access: Some(grant),
            env: [("CODEX_HOME".into(), "/not-the-native-account".into()), ("OPENAI_API_KEY".into(), "test-only".into())].into(),
            ..Default::default()
        };
        let sink = Arc::new(MemorySink::new());
        for method in ["thread/start", "thread/resume", "thread/fork"] {
            let id = if method == "thread/fork" { "fork" } else { "source" };
            let report = delegated_report(&cwd, id, policy, sandbox.clone());
            let fake = qualified_fake(&dir, &scripted_open(method, report, ""));
            let adapter = CodexAdapter::new("local").with_executable(fake.executable());
            adapter.availability().await;
            assert_eq!(adapter.delegation_access(), omgui_harness_runtime::qualification::CODEX_TARGET);
            let session = match method {
                "thread/start" => adapter.start(cfg.clone(), sink.clone()).await,
                "thread/resume" => adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await,
                _ => adapter.fork(cfg.clone(), &sink.dom(), sink.clone()).await,
            }.unwrap();
            let frames = fake.received();
            let params = &frames.iter().find(|frame| frame["method"] == method).unwrap()["params"];
            assert_eq!(params["approvalPolicy"], policy);
            assert_eq!(params["sandbox"], mode);
            assert_eq!(params["approvalsReviewer"], "user");
            assert_eq!(params["runtimeWorkspaceRoots"], json!([cwd]));
            let env = fake.env();
            assert!(!env.contains_key("OPENAI_API_KEY"));
            assert!(!env.contains_key("CODEX_HOME"));
            assert_eq!(env["TMPDIR"], dir.join("private").to_str().unwrap());
            session.shutdown().await.unwrap();
        }
    }
    let cfg = SessionConfig {
        session_id: "mismatch".into(), cwd: cwd.clone(), private_dir: Some(dir.join("private")),
        approval_mode: Some("read-only".into()), delegated_access: Some(AccessLevel::Full),
        ..Default::default()
    };
    let fake = qualified_fake(&dir, &scripted_open("thread/start", delegated_report(&cwd, "source", "never", json!({"type":"dangerFullAccess"})), ""));
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Unsupported, "a lower approval_mode preference must not substitute for the requested grant");
    assert!(!fake.received().iter().any(|frame| frame["method"] == "thread/start"), "a mismatched grant must not open a thread");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_edits_requires_opt_in_and_confirms_workspace_write() {
    let Some(dir) = isolated_codex_home("delegated_codex_edits_requires_opt_in_and_confirms_workspace_write") else { return };
    let _candidate = codex_candidate();
    let cwd = dir.join("work");
    std::fs::create_dir(&cwd).unwrap();
    let workspace = json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true});
    let report = delegated_report(&cwd, "source", "on-request", workspace.clone());
    let fake = qualified_fake(&dir, &scripted_open("thread/start", report.clone(), ""));
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    adapter.availability().await;
    let support = adapter.delegation_support();
    assert_eq!(support.status(AccessLevel::Edits), &LevelStatus::Unverified {
        caveat: "Workspace shell commands can run without approval".into(), effective: AccessLevel::Full,
    });
    assert_eq!(support.status(AccessLevel::ReadOnly), &LevelStatus::Verified);
    let cfg = SessionConfig {
        session_id: "edits".into(), cwd: cwd.clone(), private_dir: Some(dir.join("private")),
        delegated_access: Some(AccessLevel::Edits), ..Default::default()
    };
    let error = adapter.start(cfg.clone(), Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.starts_with("target_access_unsupported"), "{error}");
    assert!(fake.args().is_empty(), "an unadmitted Edits launch started the app-server");
    let opt_in = SessionConfig {
        allow_unverified: true, delegated_caveat: Some("Workspace shell commands can run without approval".into()), ..cfg.clone()
    };
    let session = adapter.start(opt_in.clone(), Arc::new(MemorySink::new())).await.unwrap();
    let frames = fake.received();
    let params = &frames.iter().find(|frame| frame["method"] == "thread/start").unwrap()["params"];
    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["sandbox"], "workspace-write");
    assert_eq!(params["approvalsReviewer"], "user");
    session.shutdown().await.unwrap();
    let wrong = SessionConfig { delegated_caveat: Some("different".into()), ..opt_in.clone() };
    let fake = qualified_fake(&dir, &scripted_open("thread/start", delegated_report(&cwd, "source", "on-request", workspace.clone()), ""));
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    assert_eq!(adapter.start(wrong, Arc::new(MemorySink::new())).await.err().unwrap().code, Errc::Unsupported);
    let full = delegated_report(&cwd, "source", "on-request", json!({"type":"dangerFullAccess"}));
    let fake = qualified_fake(&dir, &scripted_open("thread/start", full, ""));
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    assert_eq!(adapter.start(opt_in, Arc::new(MemorySink::new())).await.err().unwrap().code, Errc::Protocol);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_unverified_and_malformed_versions_are_classified() {
    let Some(dir) = isolated_codex_home("delegated_codex_unverified_and_malformed_versions_are_classified") else { return };
    let _candidate = codex_candidate();
    let fake = FakeProcess::install(&dir, "exit 1\n").unwrap();
    std::fs::write(dir.join("version"), "codex-cli 0.178.0\n").unwrap();
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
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
    let Some(dir) = isolated_codex_home("delegated_codex_ask_approves_only_one_action_and_stops_on_policy_drift") else { return };
    let _candidate = codex_candidate();
    let workspace = json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true});
    let report = delegated_report(&dir, "source", "untrusted", workspace);
    let fake = qualified_fake(&dir, &scripted_open("thread/start", report, r#"< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"id":"permissions","method":"item/permissions/requestApproval","params":{"threadId":"source","turnId":"t","permissions":{"network":{"enabled":true}}}}
< permissions
> {"id":"shell","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"printf safe"}}
< shell
> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"approvalsReviewer":"user"}}}
"#));
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let cfg = SessionConfig {
        session_id: "ringfenced-codex".into(), cwd: dir.clone(), private_dir: Some(dir.join("private")),
        delegated_access: Some(AccessLevel::Ask), ..Default::default()
    };
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Print a line".into(), ..Default::default() }).await.unwrap();
    sink.until("shell approval", |dom| dom.iter().any(|node| node.kind == ElementKind::Decision)).await;
    let decision = sink.inner.dom().iter().find(|node| node.kind == ElementKind::Decision).unwrap().id;
    let reply = |value: &str| Answer { values: vec![value.into()], by: "person".into(), ..Default::default() };
    assert_eq!(session.answer(decision, reply(answer::ALLOW_SESSION)).await.unwrap_err().code, Errc::InvalidArgument);
    session.answer(decision, reply(answer::ALLOW_ONCE)).await.unwrap();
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
    let Some(dir) = isolated_codex_home("delegated_codex_does_not_open_with_extra_native_write_paths") else { return };
    let _candidate = codex_candidate();
    let report = delegated_report(&dir, "source", "untrusted", json!({
        "type":"workspaceWrite","writableRoots":[dir.join("outside")],
        "networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true,
    }));
    let fake = qualified_fake(&dir, &scripted_open("thread/start", report, ""));
    let cfg = SessionConfig {
        delegated_access: Some(AccessLevel::Ask), cwd: dir.clone(), private_dir: Some(dir.join("private")),
        ..Default::default()
    };
    let sink = Arc::new(MemorySink::new());
    let result = CodexAdapter::new("local").with_executable(fake.executable()).start(cfg, sink.clone()).await;
    assert_eq!(result.err().unwrap().code, Errc::Protocol);
    assert!(sink.dom().root().is_none(), "an unconfirmed native policy exposed a session");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_refuses_unsafe_native_startup_settings() {
    let Some(dir) = isolated_codex_home("delegated_codex_refuses_unsafe_native_startup_settings") else { return };
    let _candidate = codex_candidate();
    let native = dir.join(".codex");
    std::fs::create_dir(&native).unwrap();
    let fake = qualified_fake(&dir, "exit 1\n");
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let cfg = SessionConfig {
        delegated_access: Some(AccessLevel::ReadOnly), cwd: dir.clone(), private_dir: Some(dir.join("private")),
        ..Default::default()
    };
    let config = native.join("config.toml");
    std::fs::write(&config, "[mcp_servers.unasked]\ncommand = 'never-run'\n").unwrap();
    let sink = Arc::new(MemorySink::new());
    assert_eq!(adapter.start(cfg.clone(), sink.clone()).await.err().unwrap().code, Errc::Rejected);
    std::fs::remove_file(config).unwrap();
    let rules = native.join("rules");
    std::fs::create_dir(&rules).unwrap();
    std::fs::write(rules.join("defaults.rules"), "prefix_rule(pattern=['touch'],decision='allow')").unwrap();
    assert_eq!(adapter.start(cfg, sink).await.err().unwrap().code, Errc::Rejected);
    assert!(fake.args().is_empty(), "rejected native settings started the app-server");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_refuses_project_exec_policy_rules() {
    let Some(dir) = isolated_codex_home("delegated_codex_refuses_project_exec_policy_rules") else { return };
    let _candidate = codex_candidate();
    let rule = "prefix_rule(pattern=['touch'],decision='allow')";
    let cwd = dir.join("project").join("work");
    std::fs::create_dir_all(cwd.join(".codex").join("rules")).unwrap();
    std::fs::write(cwd.join(".codex").join("rules").join("defaults.rules"), rule).unwrap();
    let mut index = 0;
    let mut next_fake = |script: &str| {
        index += 1;
        let base = dir.join(format!("fake-{index}"));
        std::fs::create_dir_all(&base).unwrap();
        qualified_fake(&base, script)
    };
    for grant in [AccessLevel::ReadOnly, AccessLevel::Ask] {
        let fake = next_fake("exit 1\n");
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        adapter.availability().await;
        let cfg = SessionConfig { delegated_access: Some(grant), cwd: cwd.clone(), private_dir: Some(dir.join("private")), ..Default::default() };
        let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, Errc::Rejected, "{grant:?}");
        assert!(error.message.contains("project exec-policy rules"), "{grant:?}: {error}");
        assert!(fake.args().is_empty(), "{grant:?}: refused rules still spawned the app-server");
    }
    let report = delegated_report(&cwd, "source", "never", json!({"type":"dangerFullAccess"}));
    let fake = next_fake(&scripted_open("thread/start", report, ""));
    let cfg = SessionConfig { delegated_access: Some(AccessLevel::Full), cwd: cwd.clone(), private_dir: Some(dir.join("private")), ..Default::default() };
    let session = CodexAdapter::new("local").with_executable(fake.executable()).start(cfg, Arc::new(MemorySink::new())).await.unwrap();
    session.shutdown().await.unwrap();
    std::fs::remove_dir_all(cwd.join(".codex")).unwrap();
    let ancestor = dir.join("project").join(".codex").join("rules");
    std::fs::create_dir_all(&ancestor).unwrap();
    std::fs::write(ancestor.join("defaults.rules"), rule).unwrap();
    for grant in [AccessLevel::ReadOnly, AccessLevel::Ask] {
        let fake = next_fake("exit 1\n");
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        adapter.availability().await;
        let cfg = SessionConfig { delegated_access: Some(grant), cwd: cwd.clone(), private_dir: Some(dir.join("private")), ..Default::default() };
        let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, Errc::Rejected, "ancestor {grant:?}");
        assert!(error.message.contains("project exec-policy rules"), "ancestor {grant:?}: {error}");
        assert!(fake.args().is_empty(), "ancestor {grant:?}: refused rules still spawned the app-server");
    }
    std::fs::remove_file(ancestor.join("defaults.rules")).unwrap();
    let fake = next_fake(&scripted_open("thread/start", delegated_report(&cwd, "source", "on-request", json!({"type":"readOnly","networkAccess":false})), ""));
    let cfg = SessionConfig { delegated_access: Some(AccessLevel::ReadOnly), cwd: cwd.clone(), private_dir: Some(dir.join("private")), ..Default::default() };
    let session = CodexAdapter::new("local").with_executable(fake.executable()).start(cfg, Arc::new(MemorySink::new())).await.unwrap();
    session.shutdown().await.unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_refuses_project_rules_that_appear_during_startup() {
    let Some(dir) = isolated_codex_home("delegated_codex_refuses_project_rules_that_appear_during_startup") else { return };
    let _candidate = codex_candidate();
    let cwd = dir.join("project");
    std::fs::create_dir(&cwd).unwrap();
    let report = delegated_report(&cwd, "source", "on-request", json!({"type":"readOnly","networkAccess":false}));
    let script = scripted_open("thread/start", report, "").replace("< thread/start thread\n", "< thread/start thread\nawait-file release-open\n");
    let fake = qualified_fake(&dir, &script);
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let cfg = SessionConfig { delegated_access: Some(AccessLevel::ReadOnly), cwd: cwd.clone(), private_dir: Some(dir.join("private")), ..Default::default() };
    let opening = async {
        while !fake.received().iter().any(|frame| frame["method"] == "thread/start") {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        std::fs::create_dir_all(cwd.join(".codex").join("rules")).unwrap();
        std::fs::write(cwd.join(".codex").join("rules").join("late.rules"), "prefix_rule(pattern=['touch'],decision='allow')").unwrap();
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
    let Some(dir) = isolated_codex_home("delegated_codex_refuses_junctioned_project_rules_folder") else { return };
    let _candidate = codex_candidate();
    let cwd = dir.join("project").join("work");
    std::fs::create_dir_all(cwd.join(".codex")).unwrap();
    let real = dir.join("real-rules");
    std::fs::create_dir(&real).unwrap();
    std::fs::write(real.join("defaults.rules"), "prefix_rule(pattern=['touch'],decision='allow')").unwrap();
    let link = cwd.join(".codex").join("rules");
    let status = std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
        .arg(&link).arg(&real).status().unwrap();
    assert!(status.success());
    let fake = qualified_fake(&dir, "exit 1\n");
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    adapter.availability().await;
    let cfg = SessionConfig { delegated_access: Some(AccessLevel::ReadOnly), cwd: cwd.clone(), private_dir: Some(dir.join("private")), ..Default::default() };
    let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Rejected);
    assert!(fake.args().is_empty());
    std::fs::remove_dir(&link).unwrap();
    std::fs::remove_dir_all(&real).unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_read_only_refuses_escalated_commands() {
    let Some(dir) = isolated_codex_home("delegated_codex_read_only_refuses_escalated_commands") else { return };
    let _candidate = codex_candidate();
    let report = delegated_report(&dir, "source", "on-request", json!({"type":"readOnly","networkAccess":false}));
    let fake = qualified_fake(&dir, &scripted_open("thread/start", report, r#"< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"id":"escape","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"write outside the workspace"}}
< escape
> {"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}
"#));
    let cfg = SessionConfig {
        session_id: "read-only-codex".into(), cwd: dir.clone(), private_dir: Some(dir.join("private")),
        delegated_access: Some(AccessLevel::ReadOnly), ..Default::default()
    };
    let sink = Arc::new(MemorySink::new());
    let session = CodexAdapter::new("local").with_executable(fake.executable()).start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Try to write".into(), ..Default::default() }).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    assert!(fake.received().iter().any(|frame| frame["id"] == "escape" && frame["result"]["decision"] == "decline"));
    assert!(!sink.dom().iter().any(|node| node.kind == ElementKind::Decision));
    session.shutdown().await.unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_codex_selects_windows_sandbox_only_for_restricted_windows_sessions() {
    let Some(dir) = isolated_codex_home("delegated_codex_selects_windows_sandbox_only_for_restricted_windows_sessions") else { return };
    let _candidate = codex_candidate();
    let cwd = dir.join("work");
    std::fs::create_dir(&cwd).unwrap();
    let workspace = json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true});
    for (grant, policy, sandbox) in [
        (AccessLevel::ReadOnly, "on-request", json!({"type":"readOnly","networkAccess":false})),
        (AccessLevel::Ask, "untrusted", workspace),
        (AccessLevel::Full, "never", json!({"type":"dangerFullAccess"})),
    ] {
        let fake = qualified_fake(&dir, &scripted_open("thread/start", delegated_report(&cwd, "source", policy, sandbox), ""));
        let cfg = SessionConfig {
            session_id: "windows-sandbox".into(), cwd: cwd.clone(), private_dir: Some(dir.join("private")),
            delegated_access: Some(grant), ..Default::default()
        };
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        adapter.availability().await;
        let session = adapter.start(cfg, Arc::new(MemorySink::new())).await.unwrap();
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
    for (selection, policy, sandbox, kind) in [
        ("read-only", "on-request", "read-only", "readOnly"),
        ("ask", "untrusted", "workspace-write", "workspaceWrite"),
        ("auto", "on-request", "workspace-write", "workspaceWrite"),
        ("full", "never", "danger-full-access", "dangerFullAccess"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let report = json!({"approvalPolicy": policy, "sandbox": {"type":kind}, "approvalsReviewer":"user"});
        let fake = FakeProcess::install(dir.path(), &scripted_open("thread/start", report, "")).unwrap();
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        let cfg = SessionConfig { session_id: "caller-sandbox".into(), cwd: dir.path().into(), approval_mode: Some(selection.into()), ..Default::default() };
        let session = adapter.start(cfg, Arc::new(MemorySink::new())).await.unwrap();
        let args = fake.args();
        let expected = cfg!(windows) && sandbox == "workspace-write";
        assert_eq!(args.iter().any(|arg| arg == "windows.sandbox=\"unelevated\""), expected, "{selection}: {args:?}");
        session.shutdown().await.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn a_silent_codex_times_out_during_startup() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "# never answers\n").unwrap();
    let adapter = CodexAdapter::new("local-node").with_executable(fake.executable());
    let cfg = SessionConfig { session_id: "session-silent".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Timeout);
    assert!(error.message.contains("startup"), "{error}");
}
