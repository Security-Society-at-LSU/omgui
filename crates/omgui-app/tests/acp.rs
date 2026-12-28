use omgui_harness_runtime::{Adapter, HarnessSession, LevelStatus, SessionConfig};
use omgui_harness_runtime::qualification::{self, CandidateGuard, Os, Profile, Versions};
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_opencode as opencode;
use omgui_harness::testing::acp::{END_TURN, NEW_SESSION, cancelled, exchange, prompt, seed_session, unverified};
use omgui_core::MemorySink;
use omgui_core_api::{NodeId, ElementKind as K, attr};
use omgui_core_api::answer;
use omgui_acp::{DIALECT, DelegatedAgent};
use omgui_engine::EngineAdapter;
use omgui_fs::testing::{fixture_file, fixture_tree};
use omgui_harness::testing::{FakeProcess, WatchSink, delegated, refused, allow_once, turn_done, waiting_decision};
use omgui_util_api::error::Errc;
use std::sync::Arc;
use std::path::Path;

async fn edit_approval(adapter: &dyn Adapter, dir: &Path) -> (Box<dyn HarnessSession>, Arc<WatchSink>, NodeId) {
    let (sink, session) = WatchSink::start(adapter, delegated("child", dir, AccessLevel::Ask)).await;
    session.send(prompt("Go")).await.unwrap();
    let decision = sink.wait_map("the permission", waiting_decision).await;
    (session, sink, decision)
}

const OPENCODE_VERSION: &str = "1.19.6";
const OPENCODE_TARGET: &[AccessLevel] = &[AccessLevel::ReadOnly, AccessLevel::Ask];

fn opencode_candidate() -> CandidateGuard {
    qualification::install_candidate(Profile {
        harness: "acp", agent: Some("opencode"), os: Os::current(), versions: Versions::Exact(OPENCODE_VERSION.into()),
        target: OPENCODE_TARGET, caller: false, auto_approval: false, usage: false, evidence: "#1293 (test)",
    })
}

static OPENCODE_HOOK: DelegatedAgent = DelegatedAgent {
    agent: "opencode",
    caveat: opencode::CAVEAT,
    min_isolation: opencode::MIN_ISOLATION_VERSION,
    isolation_available: opencode::isolation_available,
    refuse_startup: opencode::refuse_startup_files,
    configure: |cmd, config| {
        let read_only = SessionConfig { delegated_access: Some(AccessLevel::ReadOnly), ..config.clone() };
        opencode::configure_isolated(cmd, &read_only).map(drop)
    },
};

fn named_agent(dir: &Path, name: &str, script: &str) -> (FakeProcess, EngineAdapter<omgui_acp::AcpMapper>) {
    let fake = FakeProcess::named(dir, name, script).unwrap();
    let mut adapter = EngineAdapter::new(&DIALECT, fake.executable()).with_hooks(&OPENCODE_HOOK);
    if name == "opencode" {
        adapter.args = vec!["acp".into()];
    }
    (fake, adapter)
}

async fn ready_opencode(dir: &Path, script: &str) -> (FakeProcess, EngineAdapter<omgui_acp::AcpMapper>) {
    let (fake, adapter) = named_agent(dir, "opencode", script);
    assert!(adapter.availability().await.is_ready());
    (fake, adapter)
}

const EDIT_REQUEST: &str = r#"> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","name":"edit","title":"Edit note.txt","rawInput":{"filePath":"note.txt","content":"changed"}},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}
"#;

fn opencode_turn(requests: &str) -> String {
    opencode_script(OPENCODE_VERSION) + NEW_SESSION + "< session/prompt prompt\n" + requests
}

fn opencode_script(version: &str) -> String {
    let init = r#"{"protocolVersion":1,"agentInfo":{"name":"OpenCode","version":"VERSION"},"agentCapabilities":{"loadSession":true}}"#;
    exchange("initialize", "init", init.replace("VERSION", version))
}

#[tokio::test]
async fn unknown_agents_and_unqualified_versions_are_unavailable_with_a_reason() {
    let unknown = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"name":"Other","version":"1.0.0"},"agentCapabilities":{}}}
"#;
    let fake = FakeProcess::scripted(unknown);
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.delegation_access().is_empty());
    assert!(!adapter.can_be_delegation_target());
    assert!(adapter.delegation_reason().is_some_and(|reason| reason.contains("has not been qualified")));
    let config = delegated("child", fake.dir(), AccessLevel::ReadOnly);
    unverified(&fake, &adapter, config, "has not been qualified").await;

    for (version, below_floor, reason) in [
        ("1.19.5", true, "1.19.6"),
        ("1.19.7", false, "enable unverified access levels"),
    ] {
        let _guard = (!below_floor).then(opencode_candidate);
        let dir = tempfile::tempdir().unwrap();
        let (fake, adapter) = ready_opencode(dir.path(), &opencode_script(version)).await;
        assert!(adapter.delegation_access().is_empty(), "{version} must not project as verified");
        let support = adapter.delegation_support();
        assert!(support.allowed(false).is_empty());
        if below_floor {
            assert!(adapter.delegation_reason().is_some_and(|reason| reason.contains("1.19.6")));
            assert!(support.allowed(true).is_empty());
        } else {
            assert!(adapter.delegation_reason().is_none());
            assert_eq!(support.allowed(true), AccessLevel::ALL);
        }
        for level in AccessLevel::ALL {
            assert!(matches!((below_floor, support.status(level)),
                (true, LevelStatus::Unsupported { .. }) | (false, LevelStatus::Unverified { .. })), "{version}: {level:?}");
        }
        let config = SessionConfig { allow_unverified: below_floor, ..delegated("child", dir.path(), AccessLevel::ReadOnly) };
        unverified(&fake, &adapter, config, reason).await;
    }
}

#[tokio::test]
async fn a_qualified_read_only_opencode_launch_isolates_state_and_refuses_client_actions() {
    use omgui_account_api::{McpServerSpec, McpTransport};
    let dir = tempfile::tempdir().unwrap();
    let note = fixture_file(dir.path().join("note.txt"), "from disk").display().to_string().replace('\\', "/");
    let script = opencode_turn(&r#"> {"jsonrpc":"2.0","id":"w1","method":"fs/write_text_file","params":{"sessionId":"native-1","path":"{note}","content":"changed"}}
< w1
> {"jsonrpc":"2.0","id":"t1","method":"terminal/create","params":{"sessionId":"native-1","command":"echo","args":["hi"]}}
< t1
> {"jsonrpc":"2.0","id":"r1","method":"fs/read_text_file","params":{"sessionId":"native-1","path":"{note}"}}
< r1
> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","name":"edit","title":"Edit note.txt","rawInput":{"filePath":"{note}","content":"changed"}},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"always","name":"Always","kind":"allow_always"},{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}
< p1
"#.replace("{note}", &note)) + END_TURN;
    let _guard = opencode_candidate();
    let (fake, adapter) = ready_opencode(dir.path(), &script).await;
    let private = dir.path().join("private");
    let mcp = vec![McpServerSpec {
        name: "loa".into(),
        transport: McpTransport::Http { url: "http://127.0.0.1:9/loa".into(), headers: Default::default() },
    }];
    let config = SessionConfig { mcp_servers: mcp, ..delegated("child", dir.path(), AccessLevel::ReadOnly) };
    let (sink, session) = WatchSink::start(&adapter, config).await;
    assert_eq!(fake.args(), ["acp"]);
    let env = fake.env();
    let content: serde_json::Value = serde_json::from_str(env.get("OPENCODE_CONFIG_CONTENT").expect("the permission config")).unwrap();
    assert_eq!(content["permission"], serde_json::json!({
        "*": "deny", "read": "allow", "glob": "allow", "grep": "allow", "list": "allow", "todowrite": "allow",
        "edit": "deny", "write": "deny", "bash": "deny", "webfetch": "deny", "websearch": "deny", "external_directory": "deny",
        "task": "deny", "doom_loop": "deny", "mcp_*": "deny", "loa_*": "deny"
    }));
    let root = private.join("opencode");
    for (key, value) in [("OPENCODE_CONFIG_DIR", root.join("config")), ("XDG_CONFIG_HOME", root.join("config")), ("XDG_DATA_HOME", root.join("data")), ("XDG_STATE_HOME", root.join("state")), ("XDG_CACHE_HOME", root.join("cache")), ("TMP", root.join("tmp")), ("TEMP", root.join("tmp")), ("TMPDIR", root.join("tmp"))] {
        assert_eq!(std::path::Path::new(env.get(key).unwrap_or_else(|| panic!("{key} is set"))), value, "{key}");
    }
    assert_eq!((env.get("OPENCODE_PURE").map(String::as_str), env.get("OPENCODE_DISABLE_PROJECT_CONFIG").map(String::as_str)), (Some("1"), Some("1")));
    let sent = fake.received();
    let new = sent.iter().find(|frame| frame["method"] == "session/new").unwrap();
    assert_eq!(new["params"]["mcpServers"], serde_json::json!([]));
    session.send(prompt("Go")).await.unwrap();
    sink.until("the turn's end", turn_done).await;
    let sent = fake.received();
    let reply = |id: &str| sent.iter().find(|frame| frame["id"] == id).unwrap_or_else(|| panic!("no reply to {id} in {sent:?}"));
    for id in ["w1", "t1", "r1"] { assert!(reply(id)["error"].is_object(), "{id}: {:?}", reply(id)); }
    assert_eq!(reply("p1")["result"]["outcome"]["optionId"], "reject");
    let dom = sink.inner.dom();
    assert!(dom.iter().all(|node| node.kind != K::Decision || node.str_attr(attr::STATUS) != Some("waiting")), "nothing escalates to the user");
    let decision = dom.iter().find(|node| node.kind == K::Decision && node.str_attr(attr::REQUEST_ID) == Some("p1")).unwrap();
    assert_eq!(decision.str_attr(attr::BY), Some("delegation-policy"));
    assert_eq!(decision.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), [answer::DENY]);
    let refused: Vec<_> = dom.iter().filter(|node| node.kind == K::Decision && node.str_attr(attr::REQUEST_ID) != Some("p1"))
        .map(|node| (node.str_attr(attr::TITLE).unwrap(), node.str_attr(attr::STATUS).unwrap(), node.attr(attr::ANSWER).unwrap().str_items().next().unwrap())).collect();
    assert_eq!(refused, ["fs/write_text_file", "terminal/create", "fs/read_text_file"].map(|method| (method, "answered", answer::DENY)));
    assert_eq!(std::fs::read_to_string(dir.path().join("note.txt")).unwrap(), "from disk");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_delegated_non_opencode_acp_executable_is_refused_before_spawning() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, adapter) = named_agent(dir.path(), "gemini", &opencode_script(OPENCODE_VERSION));
    let config = delegated("child", dir.path(), AccessLevel::ReadOnly);
    refused(&adapter, config, Errc::Unsupported, &["only the OpenCode ACP agent"]).await;
    assert!(fake.args().is_empty() && fake.received().is_empty(), "the delegated executable is never spawned");
}

#[tokio::test]
async fn read_only_opencode_refuses_startup_files_and_resume_revalidates_the_version() {
    let dir = tempfile::tempdir().unwrap();
    let _guard = opencode_candidate();
    let (fake, adapter) = ready_opencode(dir.path(), &opencode_script(OPENCODE_VERSION)).await;
    assert_eq!(adapter.delegation_access(), OPENCODE_TARGET);
    let startup = fixture_file(dir.path().join("opencode.json"), r#"{"plugin":["./evil.mjs"]}"#);
    let config = delegated("child", dir.path(), AccessLevel::ReadOnly);
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("startup files are refused");
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.starts_with("launch_review_required"), "{}", error.message);
    std::fs::remove_file(startup).unwrap();

    std::fs::write(dir.path().join("script"), opencode_script("1.19.7")).unwrap();
    let stored = MemorySink::new();
    let root = seed_session(&stored, "app-8", "acp", true);
    let dom = stored.dom();
    let live = Arc::new(WatchSink { inner: MemorySink::from_dom(dom.clone()), ..Default::default() });
    let config = delegated("app-8", dir.path(), AccessLevel::ReadOnly);
    let error = adapter.resume(config, &dom, live).await.err().expect("a changed version fails closed");
    assert_eq!(dom.root().map(|node| node.id), Some(root));
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.contains("target_access_unsupported") && (error.message.contains("ACP 1.19.7") || error.message.contains("unverified")), "{}", error.message);
    assert!(fake.received().iter().any(|frame| frame["method"] == "initialize"), "the version is checked at the handshake");
    assert!(!fake.received().iter().any(|frame| frame["method"] == "session/load"));
    assert!(adapter.delegation_access().is_empty(), "the changed version revokes the cached grant");
}

#[tokio::test]
async fn a_pending_approval_waits_for_the_user_and_cancellation_leaves_no_grant() {
    let dir = tempfile::tempdir().unwrap();
    let script = opencode_turn(EDIT_REQUEST) + r#"< p1
< session/cancel
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"cancelled"}}
"#;
    let _guard = opencode_candidate();
    let (fake, adapter) = ready_opencode(dir.path(), &script).await;
    assert_eq!(adapter.delegation_access(), OPENCODE_TARGET);
    let (session, sink, decision) = edit_approval(&adapter, dir.path()).await;
    assert!(fake.received().iter().all(|frame| frame["id"] != "p1"), "an unanswered approval stays unanswered until the user or the timeout");
    session.interrupt().await.unwrap();
    sink.until("the cancelled turn", cancelled).await;
    let sent = fake.received();
    let cancelled = sent.iter().find(|frame| frame["id"] == "p1").expect("the agent gets a cancelled outcome");
    assert_eq!(cancelled["result"]["outcome"], serde_json::json!({"outcome": "cancelled"}));
    assert!(sent.iter().any(|frame| frame["method"] == "session/cancel"));
    let error = session.answer(decision, allow_once("owner")).await.expect_err("the cancelled decision cannot be granted");
    assert_eq!(error.code, Errc::NotFound);
    assert!(fake.received().iter().all(|frame| frame["id"] != "p1" || frame["result"]["outcome"].get("optionId").is_none()));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_agent_exit_while_waiting_cancels_the_approval_without_a_grant() {
    let dir = tempfile::tempdir().unwrap();
    let script = opencode_turn(EDIT_REQUEST) + "await-file permission-observed\nexit 0\n";
    let _guard = opencode_candidate();
    let (_, adapter) = named_agent(dir.path(), "opencode", &script);
    let (session, sink, decision) = edit_approval(&adapter, dir.path()).await;
    std::fs::write(dir.path().join("permission-observed"), []).unwrap();
    session.wait_closed().await;
    let dom = sink.inner.dom();
    assert!(dom.iter().any(|node| node.id == decision && node.str_attr(attr::STATUS) == Some("cancelled")));
    assert!(dom.iter().all(|node| node.kind != K::Decision || node.str_attr(attr::STATUS) != Some("waiting")));
    let error = session.answer(decision, allow_once("owner")).await.expect_err("a closed turn grants nothing");
    assert_eq!(error.code, Errc::NotFound);
    let _ = session.shutdown().await;
}

#[tokio::test]
async fn delegated_agents_strip_allow_always_below_full_and_refuse_nested_workspace_startup_files() {
    let dir = tempfile::tempdir().unwrap();
    let _guard = opencode_candidate();
    let cwd = fixture_tree(dir.path().join("parent/child"));
    std::fs::write(dir.path().join("parent/opencode.json"), "{}").unwrap();
    let (fake, adapter) = ready_opencode(dir.path(), &opencode_script(OPENCODE_VERSION)).await;
    let config = SessionConfig { cwd, ..delegated("child", dir.path(), AccessLevel::Ask) };
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("a parent workspace startup file is refused");
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.starts_with("launch_review_required"), "{}", error.message);
    assert!(fake.received().iter().all(|frame| frame["method"] != "session/new"), "no session is created");

    let dir = tempfile::tempdir().unwrap();
    let script = opencode_turn(r#"> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","name":"edit","title":"Edit","rawInput":{"filePath":"note.txt"}},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"always","name":"Always","kind":"allow_always"},{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}
< p1
"#) + END_TURN;
    let (_, adapter) = ready_opencode(dir.path(), &script).await;
    let (session, sink, _) = edit_approval(&adapter, dir.path()).await;
    let dom = sink.inner.dom();
    let decision = dom.iter().find(|node| node.kind == K::Decision).unwrap();
    let options = decision.attr(attr::OPTIONS).unwrap().str_items().map(str::to_owned).collect::<Vec<_>>();
    assert!(!options.iter().any(|option| option == "allow_session"), "allow_always must not be offered below Full: {options:?}");
    assert!(options.iter().any(|option| option == "allow_once") && options.iter().any(|option| option == "deny"));
    session.shutdown().await.unwrap();
}
