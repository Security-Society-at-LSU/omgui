use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Adapter, AvailabilityStatus, SessionConfig};
use omgui_contracts_account::{SignInMethod, SignInState};
use omgui_core::{DomWriter, ElementKind as K, attr};
use omgui_core_api::NodeId;
use omgui_harness::antigravity::{self, HARNESS};
use omgui_harness::kit::EngineAdapter;
use omgui_harness::registry;
use omgui_harness::testing::{FakeProcess, WatchSink};
use omgui_util_api::error::{Errc, Error};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

async fn start_error(dir: &Path, fake: &FakeProcess) -> Error {
    let harness = registry::find(HARNESS).unwrap();
    let adapter = (harness.build)(&Default::default(), Some(fake.executable().to_owned()));
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.to_owned(), ..Default::default() };
    let result = adapter.start(config, Arc::new(WatchSink::default())).await;
    assert_eq!(fake.args(), ["acp"]);
    result.err().expect("Antigravity should refuse to start")
}

#[tokio::test]
async fn rejects_old_agy_before_creating_a_session() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"VERSION"}}}
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script.replace("VERSION", "1.5.0")).unwrap();
    let error = start_error(dir.path(), &fake).await;
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.contains("1.5.1 or newer"));
    let sent = fake.received();
    let methods: Vec<_> = sent.iter().filter_map(|frame| frame["method"].as_str()).collect();
    assert_eq!(methods, ["initialize"]);
    assert_eq!(sent[0]["params"]["clientInfo"]["name"], "omgui");
    let (old, new) = (AvailabilityStatus::Incompatible, AvailabilityStatus::Ready);
    for (version, status) in [("v1.5.0", old), ("agy_acp_server_1.5.0", old), (" 1.5.0-beta.1 ", old), ("1.5.1", new), ("1.10.0", new)] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script.replace("VERSION", version)).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let availability = adapter.availability().await;
        assert_eq!((availability.status, availability.version), (status, None), "{version}");
        assert_eq!(fake.args(), ["acp"]);
    }
}

#[tokio::test]
async fn a_session_auth_error_points_to_sign_in() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.1"}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"error":{"code":-32000,"message":"Authentication required"}}
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let error = start_error(dir.path(), &fake).await;
    assert_eq!(error.code, Errc::Rejected);
    assert!(error.message.contains("Models → Sign in"));
    assert!(error.message.contains("agy acp --login"));
}

#[tokio::test]
async fn account_status_comes_from_session_list() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/list list
> {"jsonrpc":"2.0","id":{{list}},RESPONSE}
"#;
    let unknown = "cannot check Antigravity sign-in: the harness rejected `request`: Method not found";
    for (response, expected) in [
        (r#""error":{"code":-32000,"message":"Authentication required"}"#, SignInState::SignedOut),
        (r#""result":{"sessions":[]}"#, SignInState::SignedIn { method: SignInMethod::Other("unknown".into()), account: None }),
        (r#""error":{"code":-32601,"message":"Method not found"}"#, SignInState::Unknown { reason: unknown.into() }),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script.replace("RESPONSE", response)).unwrap();
        let account = (registry::find(HARNESS).unwrap().account)(Some(fake.executable().to_owned())).unwrap();
        assert_eq!(account.sign_in_state().await, expected);
        assert_eq!(fake.args(), ["acp"]);
        assert_eq!(fake.received()[1]["params"], serde_json::json!({}));
    }
}

#[tokio::test]
async fn all_delegated_access_levels_need_a_private_folder() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "").unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    assert!(adapter.delegation_access().is_empty(), "no grant is advertised before the executable is probed");
    for access in AccessLevel::ALL {
        let config = SessionConfig { session_id: "child-1".into(), cwd: dir.path().to_owned(), delegated_access: Some(access), ..Default::default() };
        let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("a delegated session needs a private folder");
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.message.starts_with("target_access_unsupported"), "{}", error.message);
        assert!(fake.args().is_empty());
    }
}

const DELEGATED_SCRIPT: &str = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"VERSION"},"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1","modes":MODES}}
< session/set_mode mode
> {"jsonrpc":"2.0","id":{{mode}},"result":{}}
"#;

fn delegated_config(dir: &Path, private: &Path) -> SessionConfig {
    let env = BTreeMap::from([("GEMINI_API_KEY".to_owned(), "from-config".to_owned()), ("GOOGLE_API_KEY".to_owned(), "from-config".to_owned()), ("OMGUI_DELEGATED".to_owned(), "kept".to_owned())]);
    SessionConfig { session_id: "child-1".into(), cwd: dir.to_owned(), delegated_access: Some(AccessLevel::Ask), private_dir: Some(private.to_owned()), env, ..Default::default() }
}

fn modes_script(version: &str, modes: &str) -> String {
    DELEGATED_SCRIPT.replace("VERSION", version).replace("MODES", modes)
}

#[tokio::test]
async fn a_downgraded_child_cannot_redelegate_the_original_grant() {
    use omgui_contracts_account::{McpServerSpec, McpTransport};

    let modes = r#"{"currentModeId":"plan","availableModes":[{"id":"plan"},{"id":"default"}]}"#;
    for (version, access, allow_unverified, allowed) in [
        ("1.5.29", AccessLevel::Full, false, Some(true)),
        ("1.5.29", AccessLevel::ReadOnly, false, Some(false)),
        ("1.6.0", AccessLevel::Ask, true, Some(false)),
        ("1.6.0", AccessLevel::Edits, false, None),
        ("1.6.0", AccessLevel::Full, false, None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let script = modes_script(version, modes).replace("< session/set_mode mode\n> {\"jsonrpc\":\"2.0\",\"id\":{{mode}},\"result\":{}}\n", DEFAULT_MODE_ACK);
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let mut config = delegated_config(dir.path(), &dir.path().join("private"));
        config.delegated_access = Some(access);
        config.allow_unverified = allow_unverified;
        if allow_unverified {
            let _ = adapter.availability().await;
            config.delegated_caveat = adapter.delegation_support().admit(access, true).unwrap();
        }
        config.mcp_servers.push(McpServerSpec {
            name: "loa".into(),
            transport: McpTransport::Http {
                url: "http://127.0.0.1:32123/loa".into(),
                headers: BTreeMap::from([("Authorization".into(), "Bearer fixture".into())]),
            },
        });
        let Some(allowed) = allowed else {
            let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("an unverified release refuses Edits and Full without opt-in");
            assert_eq!(error.code, Errc::Unsupported, "{version} {access:?}");
            assert!(error.message.contains("target_access_unsupported") && error.message.contains("unverified"), "{}", error.message);
            assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"), "{version} {access:?}");
            continue;
        };
        let session = adapter.start(config, Arc::new(WatchSink::default())).await.unwrap();
        let sent = fake.received();
        let params = &sent.iter().find(|frame| frame["method"] == "session/new").unwrap()["params"];
        let injected = params["mcpServers"].as_array().unwrap().iter().any(|server| server["name"] == "loa");
        assert_eq!(injected, allowed, "{version} {access:?}");
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn caller_mode_requires_a_trusted_launch_choice_and_never_increases_on_updates() {
    let modes = r#"{"currentModeId":"auto","availableModes":[{"id":"auto"},{"id":"default"}]}"#;
    let during_switch = r#"> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"current_mode_update","currentModeId":"default"}}}"#;
    let turn = r#"< session/prompt prompt
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"current_mode_update","currentModeId":"auto"}}}
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"end_turn"}}
"#;
    for (choice, notice, expected) in [
        (None, "", None),
        (Some("auto"), "", Some("auto")),
        (Some("auto"), during_switch, Some("default")),
        (Some("default"), "", Some("default")),
        (Some("accept-edits"), "", None),
    ] {
        let script = modes_script("1.5.25", modes);
        let (setup, switch) = script.split_once("< session/set_mode mode\n").unwrap();
        let set_mode = matches!(choice, Some("auto" | "default"));
        let script = if set_mode {
            format!("{setup}< session/set_mode mode\n{notice}\n{switch}{turn}")
        } else { format!("{setup}{turn}") };
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let config = SessionConfig { session_id: "root".into(), cwd: dir.path().to_owned(), approval_mode: choice.map(str::to_owned), ..Default::default() };
        let sink = Arc::new(WatchSink::default());
        let session = adapter.start(config, sink.clone()).await.unwrap();
        assert_eq!(session.delegation_approval_mode().as_deref(), expected);
        session.send(omgui_contracts_harness::Prompt { text: "Check".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
        sink.until("the prompt finished", turn_done).await;
        assert_eq!(session.delegation_approval_mode().as_deref(), expected);
        assert_eq!(session.effective_approval_mode().as_deref(), Some("auto"));
        let sent = fake.received();
        assert_eq!(sent.iter().find(|frame| frame["method"] == "session/set_mode").and_then(|frame| frame["params"]["modeId"].as_str()), choice.filter(|_| set_mode));
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_delegated_ask_session_gets_strict_settings_a_private_temp_and_the_ask_mode() {
    let dir = tempfile::tempdir().unwrap();
    let private = dir.path().join("private");
    let (gemini, tmp) = (private.join("gemini"), private.join("tmp"));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("stale.txt"), "left over").unwrap();
    let modes = r#"{"currentModeId":"plan","availableModes":[{"id":"plan","name":"Plan"},{"id":"default","name":"Default"}]}"#;
    let fake = FakeProcess::install(dir.path(), &modes_script("1.5.25", modes)).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let session = adapter.start(delegated_config(dir.path(), &private), Arc::new(WatchSink::default())).await.unwrap();

    let gemini_arg = gemini.display().to_string();
    assert_eq!(fake.args(), ["acp", "--gemini-dir", gemini_arg.as_str(), "--app-data-dir", "omgui-delegated"]);
    assert_eq!(std::fs::read_to_string(gemini.join("omgui-delegated").join("settings.json")).unwrap(), r#"{"toolPermission":"strict"}"#);
    assert!(std::fs::read_dir(&tmp).unwrap().next().is_none(), "the stale scratch file must be cleared");
    let env = fake.env();
    for key in ["TEMP", "TMP", "TMPDIR"] {
        let value = env.get(key).unwrap_or_else(|| panic!("{key} is not set"));
        assert_eq!(Path::new(value), tmp, "{key} must point to the private folder");
    }
    assert_eq!(env.get("OMGUI_DELEGATED").map(String::as_str), Some("kept"));
    assert!(!env.contains_key("GEMINI_API_KEY") && !env.contains_key("GOOGLE_API_KEY"), "provider keys must not reach a delegated child");
    let sent = fake.received();
    let set_mode = sent.iter().find(|frame| frame["method"] == "session/set_mode").unwrap_or_else(|| panic!("no session/set_mode in {sent:?}"));
    assert_eq!(set_mode["params"], json!({ "sessionId": "native-1", "modeId": "default" }));

    session.shutdown().await.unwrap();
    assert!(!tmp.exists(), "the scratch folder must go with the session");
    assert!(gemini.join("omgui-delegated").join("settings.json").exists());
}

#[tokio::test]
async fn a_delegated_ask_session_refuses_prompts_after_mode_drift() {
    let dir = tempfile::tempdir().unwrap();
    let modes = r#"{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"},{"id":"auto","name":"Auto"}]}"#;
    let script = modes_script("1.5.25", modes).replace("< session/set_mode mode\n> {\"jsonrpc\":\"2.0\",\"id\":{{mode}},\"result\":{}}\n", "") + r#"< session/prompt prompt
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"current_mode_update","currentModeId":"auto"}}}
< session/cancel
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"cancelled"}}
"#;
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { delegated_access: Some(AccessLevel::Ask), ..delegated_config(dir.path(), &dir.path().join("private")) };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    let prompt = || omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() };
    session.send(prompt()).await.unwrap();
    sink.until("the drift cancels the turn", |dom| dom.iter().any(|node| node.kind == K::Turn && node.str_attr(attr::STATUS) == Some("cancelled"))).await;
    session.wait_idle().await.unwrap();
    let sent = fake.received();
    assert!(sent.iter().any(|frame| frame["method"] == "session/cancel"), "a drifting mode interrupts the running turn");
    let error = session.send(prompt()).await.unwrap_err();
    assert!(error.message.contains("required `default` mode"), "{}", error.message);
    assert_eq!(fake.received().iter().filter(|frame| frame["method"] == "session/prompt").count(), 1, "the next prompt is rejected");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_delegated_session_is_refused_below_agy_1_5_25() {
    let dir = tempfile::tempdir().unwrap();
    let modes = r#"{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]}"#;
    let fake = FakeProcess::install(dir.path(), &modes_script("1.5.24", modes)).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let error = adapter.start(delegated_config(dir.path(), &dir.path().join("private")), Arc::new(WatchSink::default())).await.err().expect("1.5.24 can't be delegated to");
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.contains("Update agy to 1.5.25 or newer"), "{}", error.message);
    assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"), "no session is created");
}

#[tokio::test]
async fn a_delegated_session_needs_an_ask_first_default_mode() {
    for (modes, offered) in [
        (r#"{"currentModeId":"plan","availableModes":[{"id":"plan","name":"Plan"}]}"#, "it offers plan"),
        (r#"{}"#, "it offers none"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &modes_script("1.5.25", modes)).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let error = adapter.start(delegated_config(dir.path(), &dir.path().join("private")), Arc::new(WatchSink::default())).await.err().expect("no ask-first mode");
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.message.contains("target_access_unsupported") && error.message.contains(offered), "{}", error.message);
    }
}

#[test]
fn launch_review_walks_every_ancestor_with_its_level() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("repo");
    let cwd = root.join("src").join("deep");
    for dir in [cwd.join(".agents"), root.join(".agents"), outer.path().join(".agents"), root.join("src").join(".agents")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(cwd.join(".agents").join("hooks.json"), "cwd-hooks").unwrap();
    std::fs::write(cwd.join(".agents").join("mcp_config.json"), "cwd-mcp").unwrap();
    std::fs::write(root.join("src").join(".agents").join("hooks.json"), "src-hooks").unwrap();
    std::fs::write(root.join(".agents").join("hooks.json"), "repo-hooks").unwrap();
    std::fs::write(outer.path().join(".agents").join("mcp_config.json"), "outer-mcp").unwrap();

    let outer = omgui_util::fs::canonicalize(outer.path()).unwrap();
    let files = antigravity::launch_review(&cwd).unwrap();
    let ours: Vec<_> = files.iter().filter(|file| file.path.starts_with(&outer)).map(|file| (file.level, file.content.as_str())).collect();
    assert_eq!(ours, [(0, "cwd-hooks"), (0, "cwd-mcp"), (1, "src-hooks"), (2, "repo-hooks"), (3, "outer-mcp")]);
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

#[cfg(unix)]
fn link_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn link_file(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[test]
fn launch_review_refuses_a_linked_agents_folder() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("elsewhere");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("hooks.json"), "{}").unwrap();
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    if link_dir(&target, &cwd.join(".agents")).is_err() {
        return;
    }
    let error = antigravity::launch_review(&cwd).unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(error.message.contains(".agents"), "{}", error.message);
}

#[test]
fn launch_review_refuses_a_linked_startup_file() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("elsewhere.json");
    std::fs::write(&target, "{}").unwrap();
    let cwd = dir.path().join("work");
    let agents = cwd.join(".agents");
    std::fs::create_dir_all(&agents).unwrap();
    if link_file(&target, &agents.join("hooks.json")).is_err() {
        return;
    }
    let error = antigravity::launch_review(&cwd).unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(error.message.contains("hooks.json"), "{}", error.message);
}

#[test]
fn launch_review_refuses_an_oversize_startup_file() {
    let dir = tempfile::tempdir().unwrap();
    let agents = dir.path().join(".agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("hooks.json"), "x".repeat(64 * 1024)).unwrap();
    let cwd = omgui_util::fs::canonicalize(dir.path()).unwrap();
    let files = antigravity::launch_review(&cwd).unwrap();
    assert_eq!(files.iter().filter(|file| file.path.starts_with(&cwd)).map(|file| file.content.len()).collect::<Vec<_>>(), [64 * 1024], "a file at the limit is shown in full");

    std::fs::write(agents.join("hooks.json"), "x".repeat(64 * 1024 + 1)).unwrap();
    let error = antigravity::launch_review(&cwd).unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(error.message.contains("hooks.json") && error.message.contains("65537"), "{}", error.message);
}

async fn received_until(fake: &FakeProcess, what: &str, done: impl Fn(&[serde_json::Value]) -> bool) -> Vec<serde_json::Value> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let sent = fake.received();
        if done(&sent) {
            return sent;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}: {sent:?}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_delegated_session_never_writes_through_the_client_or_runs_terminals() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.25"},"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]}}}
> {"jsonrpc":"2.0","id":"w1","method":"fs/write_text_file","params":{"sessionId":"native-1","path":"written.txt","content":"boom"}}
< w1
> {"jsonrpc":"2.0","id":"t1","method":"terminal/create","params":{"sessionId":"native-1","command":"touch","args":["touched.txt"]}}
< t1
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let session = adapter.start(delegated_config(dir.path(), &dir.path().join("private")), Arc::new(WatchSink::default())).await.unwrap();
    let replied = |sent: &[serde_json::Value]| ["w1", "t1"].iter().all(|id| sent.iter().any(|frame| frame["id"] == **id));
    let sent = received_until(&fake, "the refused client actions", replied).await;
    assert_eq!(sent[0]["params"]["clientCapabilities"], json!({ "fs": { "readTextFile": true, "writeTextFile": false }, "terminal": false }));
    for id in ["w1", "t1"] {
        let frame = sent.iter().find(|frame| frame["id"] == id).unwrap_or_else(|| panic!("no reply to {id}: {sent:?}"));
        assert_eq!(frame["error"]["code"], -32601, "{frame}");
        assert!(frame.get("result").is_none(), "{frame}");
    }
    session.shutdown().await.unwrap();
    assert!(!dir.path().join("written.txt").exists() && !dir.path().join("touched.txt").exists());
}

#[tokio::test]
async fn a_delegated_session_needs_a_verifiable_release_version() {
    let modes = r#"{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]}"#;
    let no_version = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
"#;
    for (name, script, accepted) in [
        ("missing", no_version.to_owned(), false),
        ("malformed", modes_script("not-a-version", modes), false),
        ("prerelease", modes_script("1.5.25-beta", modes), false),
        ("nonsense separated", modes_script("1 nonsense 5 nonsense 25", modes), false),
        ("empty", modes_script("", modes), false),
        ("extra segment", modes_script("1.5.25.1", modes), false),
        ("build metadata", modes_script("1.5.25+build", modes), true),
        ("whitespace and build", modes_script("  1.5.25+build.7 ", modes), true),
        ("prefixed", modes_script("agy_acp_server_1.5.25", modes), true),
        ("v prefix", modes_script("v1.5.25", modes), true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let started = adapter.start(delegated_config(dir.path(), &dir.path().join("private")), Arc::new(WatchSink::default())).await;
        if accepted {
            started.unwrap_or_else(|error| panic!("{name} must be accepted: {error}")).shutdown().await.unwrap();
        } else {
            let error = started.err().unwrap_or_else(|| panic!("{name} must be refused"));
            assert_eq!(error.code, Errc::Unsupported, "{name}");
            assert!(error.message.contains("Couldn't verify the agy version"), "{name}: {}", error.message);
        }
    }
}

#[tokio::test]
async fn a_delegated_resume_is_refused_when_startup_files_would_run() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.25"},"agentCapabilities":{"loadSession":true}}}
< session/load load
> {"jsonrpc":"2.0","id":{{load}},"result":{"modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]}}}
"#;
    for (access, with_files) in [(AccessLevel::Ask, true), (AccessLevel::Ask, false), (AccessLevel::ReadOnly, true), (AccessLevel::ReadOnly, false)] {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        if with_files {
            std::fs::create_dir_all(cwd.join(".agents")).unwrap();
            std::fs::write(cwd.join(".agents").join("hooks.json"), "{}").unwrap();
        }
        let fixture = if access == AccessLevel::ReadOnly { format!("{script}{DEFAULT_MODE_ACK}") } else { script.to_owned() };
        let fake = FakeProcess::install(dir.path(), &fixture).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let sink = Arc::new(WatchSink::default());
        let attrs: Vec<(&str, omgui_core::Value)> = vec![
            (attr::ID, "child-1".into()),
            (attr::HARNESS, HARNESS.into()),
            (attr::NODE, "owner".into()),
            (attr::CREATED, 1_i64.into()),
            (attr::SCHEMA, 1_i64.into()),
            (attr::NATIVE_ID, "native-1".into()),
        ];
        DomWriter::new(&sink.inner).insert(omgui_core_api::DOCUMENT, K::Session, attrs, "").unwrap();
        let private = dir.path().join("private");
        let config = SessionConfig { session_id: "child-1".into(), cwd: cwd.clone(), delegated_access: Some(access), private_dir: Some(private.clone()), ..Default::default() };
        let resumed = adapter.resume(config, &sink.inner.dom(), sink.clone()).await;
        if with_files {
            let error = resumed.err().expect("startup files must refuse a delegated resume");
            assert_eq!(error.code, Errc::Unsupported);
            let code = if access == AccessLevel::ReadOnly { "read_only_startup_files" } else { "launch_review_required" };
            assert!(error.message.starts_with(code), "{error}");
            assert!(fake.args().is_empty(), "nothing is launched");
            assert!(!private.join("gemini").exists() && !private.join("tmp").exists(), "settings and scratch stay untouched");
        } else {
            resumed.unwrap().shutdown().await.unwrap();
            assert_eq!(fake.args()[0], "acp");
            if access == AccessLevel::ReadOnly {
                let sent = fake.received();
                assert_eq!(sent[0]["params"]["clientCapabilities"]["fs"], json!({"readTextFile":false,"writeTextFile":false}));
                assert_eq!(sent.iter().find(|frame| frame["method"] == "session/load").unwrap()["params"]["mcpServers"], json!([]));
            }
        }
    }
}

const RUN_SCRIPT: &str = r#"STDERR
< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.1"},"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1"}}
"#;

fn guarded_adapter(fake: &FakeProcess, state: &Path, gap: std::time::Duration) -> Arc<dyn Adapter> {
    Arc::new(
        EngineAdapter::new(&antigravity::DIALECT, fake.executable().to_owned())
            .with_guard(Arc::new(antigravity::RateGuard::with_timing(state, gap, std::time::Duration::from_secs(900)))),
    )
}

fn interactive_config(dir: &Path) -> SessionConfig {
    SessionConfig { session_id: "app-1".into(), cwd: dir.to_owned(), ..Default::default() }
}

fn log_lines(state: &Path) -> Vec<String> {
    std::fs::read_to_string(state.join("runs.log")).unwrap_or_default().lines().map(str::to_owned).collect()
}

async fn wait_until(path: &Path, what: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while !path.exists() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what} at {}", path.display());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_stopped_account_refuses_a_launch_before_spawning_agy() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("STOP"), "2026-01-01").unwrap();
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
    let error = adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.err().expect("a STOP file refuses the launch");
    assert_eq!(error.code, Errc::Rejected);
    let stop = state.join("STOP").display().to_string();
    assert!(error.message.contains("Antigravity is stopped after a possible account problem") && error.message.contains(&stop), "{}", error.message);
    assert!(fake.args().is_empty(), "agy must not run");
    assert!(log_lines(&state).is_empty(), "a refused launch is not logged");
}

#[tokio::test]
async fn a_stopped_account_refuses_a_delegated_launch_too() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("STOP"), "2026-01-01").unwrap();
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
    let config = delegated_config(dir.path(), &dir.path().join("private"));
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("a STOP file refuses a delegated launch");
    assert_eq!(error.code, Errc::Rejected);
    assert!(fake.args().is_empty(), "agy must not run");
    assert!(log_lines(&state).is_empty(), "a refused launch is not logged");
}

#[tokio::test]
async fn a_future_cooldown_refuses_and_a_past_one_launches() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    std::fs::create_dir_all(&state).unwrap();
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
    let future = omgui_util::time::now_secs() + 600;
    std::fs::write(state.join("cooldown"), future.to_string()).unwrap();
    let error = adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.err().expect("a future cooldown refuses the launch");
    assert_eq!(error.code, Errc::Busy);
    assert!(error.message.contains("paused after repeated rate limiting"), "{}", error.message);
    assert!(fake.args().is_empty(), "agy must not run");
    assert!(log_lines(&state).is_empty(), "a refused launch is not logged");

    std::fs::write(state.join("cooldown"), (omgui_util::time::now_secs() - 1).to_string()).unwrap();
    adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.expect("a past cooldown allows the launch").shutdown().await.unwrap();
    assert_eq!(fake.args(), ["acp"]);
    assert_eq!(log_lines(&state).len(), 1);
}

#[tokio::test]
async fn ordinary_stderr_echoes_never_write_stop() {
    let script = RUN_SCRIPT.replace("STDERR", "stderr the README says the terms of service were updated\n");
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
    let session = adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.unwrap();
    let stderr_seen = std::time::Instant::now();
    while !state.join("runs.log").exists() || stderr_seen.elapsed() < std::time::Duration::from_millis(300) {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!state.join("STOP").exists(), "a README excerpt in stderr is not an account problem");
    session.shutdown().await.unwrap();
    assert!(!state.join("STOP").exists(), "shutdown must not rescan the session's stderr");
}

#[tokio::test]
async fn a_stop_cleared_during_a_session_stays_cleared() {
    let script = RUN_SCRIPT.replace("STDERR", "");
    let script = format!("{script}stderr ERROR: account is suspended\n");
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
    let session = adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.unwrap();
    std::fs::write(state.join("STOP"), "written by the wrapper").unwrap();
    std::fs::remove_file(state.join("STOP")).unwrap();
    session.shutdown().await.unwrap();
    assert!(!state.join("STOP").exists(), "closing a session must not rescan its stderr");
}

#[tokio::test]
async fn an_account_problem_before_setup_finishes_writes_stop() {
    let script = "stderr ERROR: your account is suspended\nexit 1\n";
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
    let error = adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.err().expect("the process exits before setup");
    assert!(matches!(error.code, Errc::Closed | Errc::Rejected), "{error:?}");
    wait_until(&state.join("STOP"), "STOP after a startup account problem").await;
    assert!(!std::fs::read_to_string(state.join("STOP")).unwrap().is_empty(), "STOP records when it was written");
}

#[tokio::test]
async fn a_later_startup_crash_still_writes_stop_on_the_same_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
    adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.unwrap().shutdown().await.unwrap();
    assert!(!state.join("STOP").exists(), "a successful session writes no STOP");

    std::fs::write(dir.path().join("script"), "stderr ERROR: your account is suspended\nexit 1\n").unwrap();
    adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.err().expect("the second startup fails");
    wait_until(&state.join("STOP"), "STOP after the second child's startup crash").await;
}

#[tokio::test]
async fn json_rpc_errors_write_the_shared_state() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let before = omgui_util::time::now_secs();
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.1"},"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"error":{"code":429,"message":"quota exceeded"}}
"#;
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
    adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.err().expect("session/new fails");
    wait_until(&state.join("cooldown"), "a cooldown after a 429 response").await;
    let cooldown: u64 = std::fs::read_to_string(state.join("cooldown")).unwrap().trim().parse().unwrap();
    assert!((before + 850..=before + 950).contains(&cooldown), "cooldown {cooldown} should be about 900 seconds after {before}");
    assert!(!state.join("STOP").exists(), "rate limiting is not an account problem");

    for (error, stop) in [
        (r#"{"code":-32001,"message":"failed","data":{"reason":"terms of service"}}"#, true),
        (r#"{"code":-32001,"message":"your account is locked"}"#, true),
        (r#"{"code":-32002,"message":"resource has been exhausted"}"#, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("agy-rate");
        let script = script.replace(r#"{"code":429,"message":"quota exceeded"}"#, error);
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(1));
        adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.err().expect("session/new fails");
        let written = state.join(if stop { "STOP" } else { "cooldown" });
        wait_until(&written, "the shared state write").await;
        assert_eq!(state.join("STOP").exists(), stop, "{error}");
    }
}

#[tokio::test]
async fn a_probe_with_stop_present_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("STOP"), "2026-01-01").unwrap();
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let harness = registry::find(HARNESS).unwrap();
    let env = registry::HarnessEnv { agy_rate_dir: state.clone(), ..Default::default() };
    let adapter = (harness.build)(&env, Some(fake.executable().to_owned()));
    let availability = adapter.availability().await;
    assert_eq!(availability.status, AvailabilityStatus::Ready, "{availability:?}");
    assert!(!state.join("runs.log").exists(), "a probe takes no run slot");
    assert_eq!(std::fs::read_to_string(state.join("STOP")).unwrap(), "2026-01-01", "a probe doesn't rewrite STOP");
    assert_eq!(fake.args(), ["acp"]);
}

#[tokio::test]
async fn each_launch_is_logged_and_a_quick_second_launch_waits() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(3));
    let before = omgui_util::time::now_secs() as i64;
    adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.unwrap().shutdown().await.unwrap();
    let first = log_lines(&state);
    assert_eq!(first.len(), 1, "{first:?}");
    let epoch: i64 = first[0].split_whitespace().next().unwrap().parse().unwrap();
    assert!(first[0].ends_with(" omgui"));
    assert!((before..=before + 30).contains(&epoch), "the log keeps the wrapper's epoch-seconds format: {first:?}");

    adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())).await.unwrap().shutdown().await.unwrap();
    let lines = log_lines(&state);
    assert_eq!(lines.len(), 2, "{lines:?}");
    let second: i64 = lines[1].split_whitespace().next().unwrap().parse().unwrap();
    assert!(second >= epoch + 3, "the second start is at least one gap after the first: {lines:?}");
}

#[tokio::test]
async fn two_launches_are_serialized_by_the_state_lock() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(2));
    let (first, second) = tokio::join!(
        adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())),
        adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())),
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    let lines = log_lines(&state);
    assert_eq!(lines.len(), 2, "{lines:?}");
    let epochs: Vec<i64> = lines.iter().map(|line| line.split_whitespace().next().unwrap().parse().unwrap()).collect();
    assert!(epochs[1] >= epochs[0] + 2, "the second launch waits for the gap: {lines:?}");
    assert!(!state.join("lock").exists(), "the lock is released");
    first.shutdown().await.unwrap();
    second.shutdown().await.unwrap();
}

fn seed_recent_start(state: &Path) {
    std::fs::create_dir_all(state).unwrap();
    std::fs::write(state.join("runs.log"), format!("{} omgui\n", omgui_util::time::now_secs())).unwrap();
}

#[tokio::test]
async fn a_stop_created_during_the_wait_blocks_the_launch() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(2));
    seed_recent_start(&state);
    let write_stop = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        std::fs::write(state.join("STOP"), "written while waiting").unwrap();
    };
    let (waited, ()) = tokio::join!(adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default())), write_stop);
    let error = waited.err().expect("STOP written during the wait blocks the launch");
    assert_eq!(error.code, Errc::Rejected);
    assert_eq!(log_lines(&state).len(), 1, "the blocked launch is not logged");
    assert!(!state.join("lock").exists(), "the lock is released");
}

#[tokio::test]
async fn a_cancelled_waiter_appends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("agy-rate");
    let fake = FakeProcess::install(dir.path(), &RUN_SCRIPT.replace("STDERR", "")).unwrap();
    let adapter = guarded_adapter(&fake, &state, std::time::Duration::from_secs(2));
    seed_recent_start(&state);
    let waited = tokio::time::timeout(std::time::Duration::from_millis(400), adapter.start(interactive_config(dir.path()), Arc::new(WatchSink::default()))).await;
    assert!(waited.is_err(), "the waiting launch never finishes before the timeout drops it");
    assert_eq!(log_lines(&state).len(), 1, "a cancelled waiter writes no run line");
    assert!(!state.join("lock").exists(), "cancelling releases the lock");
}

const POLICY_SCRIPT: &str = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"VERSION"},"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]}}}
< session/prompt prompt
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"tool_call","toolCallId":"t1","title":"Policy probe","name":"NAME","kind":"KIND","rawInput":ARGS}}}
> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"t1","title":"Policy probe","name":"NAME","kind":"KIND","rawInput":ARGS},"options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"},{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}
< p1
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"end_turn"}}
"#;

fn policy_script(version: &str, name: &str, kind: &str, args: &serde_json::Value) -> String {
    POLICY_SCRIPT.replace("VERSION", version).replace("NAME", name).replace("KIND", kind).replace("ARGS", &args.to_string())
}

type PolicySession = (FakeProcess, Arc<WatchSink>, Box<dyn omgui_contracts_harness::HarnessSession>);

async fn policy_session(dir: &Path, access: AccessLevel, version: &str, name: &str, kind: &str, args: &serde_json::Value) -> PolicySession {
    let fake = FakeProcess::install(dir, &policy_script(version, name, kind, args)).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "child-1".into(), cwd: dir.to_owned(), delegated_access: Some(access), private_dir: Some(dir.join("private")), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    (fake, sink, session)
}

fn waiting_decision(dom: &omgui_core::Dom) -> Option<NodeId> {
    dom.iter().find(|node| node.kind == K::Decision && node.str_attr(attr::STATUS) == Some("waiting")).map(|node| node.id)
}

fn turn_done(dom: &omgui_core::Dom) -> bool {
    dom.iter().any(|node| node.kind == K::Turn && node.str_attr(attr::STATUS) == Some("done"))
}

fn reply(fake: &FakeProcess, id: &str) -> Option<serde_json::Value> {
    fake.received().into_iter().find(|frame| frame["id"] == id)
}

async fn answer_allow(session: &dyn omgui_contracts_harness::HarnessSession, sink: &WatchSink) {
    let decision = sink.inner.with_dom(waiting_decision).expect("a waiting decision");
    let answer = omgui_contracts_harness::Answer { values: vec![omgui_core_api::answer::ALLOW_ONCE.into()], by: "owner".into(), reason: None };
    session.answer(decision, answer).await.unwrap();
}

const DEFAULT_MODE_ACK: &str = "< session/set_mode mode\n> {\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"native-1\",\"update\":{\"sessionUpdate\":\"current_mode_update\",\"currentModeId\":\"default\"}}}\n> {\"jsonrpc\":\"2.0\",\"id\":{{mode}},\"result\":{}}\n";

#[tokio::test]
async fn read_only_approves_workspace_reads_and_denies_mutations_without_prompting() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("inside.txt");
    std::fs::write(&inside, "original").unwrap();
    let script = policy_script("1.5.25", "read_file", "read", &json!({ "Path": inside }));
    let close = "> {\"jsonrpc\":\"2.0\",\"id\":{{prompt}},\"result\":{\"stopReason\":\"end_turn\"}}\n";
    let setup = script.strip_suffix(close).unwrap();
    let permission = |id: &str, tool: &str, reject: bool| {
        let mut options = vec![json!({"optionId":"allow","name":"Allow once","kind":"allow_once"})];
        if reject { options.push(json!({"optionId":"reject","name":"Reject","kind":"reject_once"})); }
        let request = json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{
            "sessionId":"native-1","toolCall":{"toolCallId":id,"name":tool,"rawInput":{"Path":inside,"Content":"changed"}},"options":options
        }});
        format!("> {request}\n< {id}\n")
    };
    let setup = setup.replacen("< session/new new\n", &format!("< session/new new\n{}", permission("early", "read_file", true)), 1);
    let setup = setup.replacen("< session/prompt prompt", &format!("{DEFAULT_MODE_ACK}< session/prompt prompt"), 1);
    let mut script = format!("{setup}{}{}{}", permission("write", "write_file", true),
        permission("mcp", "mcp__workspace__apply", true), permission("command", "run_command", false));
    for (id, method) in [("direct-write", "fs/write_text_file"), ("direct-read", "fs/read_text_file")] {
        let frame = json!({"jsonrpc":"2.0","id":id,"method":method,"params":{"sessionId":"native-1","path":inside,"content":"changed"}});
        script.push_str(&format!("> {frame}\n< {id}\n"));
    }
    script.push_str(close);
    script.push_str(r#"< session/prompt drift
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"current_mode_update","currentModeId":"auto"}}}
< session/cancel
> {"jsonrpc":"2.0","id":{{drift}},"result":{"stopReason":"cancelled"}}
"#);
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { delegated_access: Some(AccessLevel::ReadOnly), ..delegated_config(dir.path(), &dir.path().join("private")) };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(omgui_contracts_harness::Prompt { text: "Check".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the turn's end", turn_done).await;
    let outcome = |id| reply(&fake, id).unwrap()["result"]["outcome"].clone();
    assert_eq!(outcome("p1"), json!({"optionId":"allow","outcome":"selected"}));
    let dom = sink.inner.dom();
    for (id, rule) in [("early", "read-only-session"), ("write", "read-only-tool"), ("mcp", "read-only-tool"), ("command", "read-only-tool")] {
        assert_eq!(outcome(id), if id == "command" { json!({"outcome":"cancelled"}) } else { json!({"optionId":"reject","outcome":"selected"}) });
        let decision = dom.iter().find(|node| node.kind == K::Decision && node.str_attr(attr::REQUEST_ID) == Some(id)).unwrap();
        assert_eq!(decision.str_attr(attr::STATUS), Some("answered"));
        assert_eq!(decision.str_attr(attr::BY), Some("antigravity-policy"));
        assert_eq!(decision.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), [omgui_core_api::answer::DENY]);
        assert!(decision.str_attr(attr::REASON).unwrap().contains(rule));
    }
    for id in ["direct-write", "direct-read"] { assert!(reply(&fake, id).unwrap()["error"].is_object(), "{id}"); }
    assert_eq!(std::fs::read_to_string(inside).unwrap(), "original");
    assert!(waiting_decision(&dom).is_none());
    let followup = || omgui_contracts_harness::Prompt { text: "Check again".into(), by: "owner".into(), ..Default::default() };
    session.wait_idle().await.unwrap();
    session.send(followup()).await.unwrap();
    sink.until("the mode drift cancels the second turn", |dom| dom.iter().any(|node| node.kind == K::Turn && node.str_attr(attr::STATUS) == Some("cancelled"))).await;
    session.wait_idle().await.unwrap();
    assert!(session.send(followup()).await.unwrap_err().message.contains("outside default mode"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn read_only_refuses_unverified_versions_conflicting_modes_and_startup_files() {
    let dir = tempfile::tempdir().unwrap();
    let config = SessionConfig { delegated_access: Some(AccessLevel::ReadOnly), ..delegated_config(dir.path(), &dir.path().join("private")) };
    let fake = FakeProcess::install(dir.path(), &policy_script("1.6.0", "read_file", "read", &json!({}))).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let error = adapter.start(config.clone(), Arc::new(WatchSink::default())).await.err().unwrap();
    assert!(error.message.contains("target_access_unsupported") && error.message.contains("unverified"), "{error}");
    assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"));
    let mut opt_in = config.clone();
    opt_in.allow_unverified = true;
    opt_in.delegated_caveat = Some(antigravity::support(omgui_harness::qualification::Os::current(), "1.6.0").admit(AccessLevel::ReadOnly, true).unwrap().unwrap());
    let session = adapter.start(opt_in.clone(), Arc::new(WatchSink::default())).await.unwrap();
    session.shutdown().await.unwrap();

    let modes = r#"{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"auto"}]}"#;
    let change = r#"< session/set_mode mode
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"current_mode_update","currentModeId":"auto"}}}
> {"jsonrpc":"2.0","id":{{mode}},"result":{}}
"#;
    let verified = SessionConfig { delegated_access: Some(AccessLevel::ReadOnly), ..delegated_config(dir.path(), &dir.path().join("private")) };
    let plain = "< session/set_mode mode\n> {\"jsonrpc\":\"2.0\",\"id\":{{mode}},\"result\":{}}\n";
    let fake = FakeProcess::install(dir.path(), &modes_script("1.5.25", modes).replace(plain, change)).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    assert!(adapter.availability().await.is_ready());
    let error = adapter.start(verified.clone(), Arc::new(WatchSink::default())).await.err().unwrap();
    assert!(error.message.contains("default mode for read-only delegation"), "{error}");

    std::fs::create_dir(dir.path().join(".agents")).unwrap();
    std::fs::write(dir.path().join(".agents/hooks.json"), "{}").unwrap();
    let error = adapter.start(verified, Arc::new(WatchSink::default())).await.err().unwrap();
    assert!(error.message.starts_with("read_only_startup_files"), "{error}");
}

#[tokio::test]
async fn edits_auto_approves_a_workspace_write_with_a_settled_record() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("inside.txt");
    let (fake, sink, session) = policy_session(dir.path(), AccessLevel::Edits, "1.5.25", "write_file", "edit", &json!({ "Path": inside, "Content": "hi" })).await;
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the turn's end", turn_done).await;
    let reply = reply(&fake, "p1").expect("the app answers the permission itself");
    assert_eq!(reply["result"]["outcome"], json!({ "optionId": "allow", "outcome": "selected" }));
    let dom = sink.inner.dom();
    assert!(waiting_decision(&dom).is_none(), "nothing waits for the user");
    let decision = dom.iter().find(|node| node.kind == K::Decision).expect("the audit record");
    assert_eq!(decision.str_attr(attr::STATUS), Some("answered"));
    assert_eq!(decision.str_attr(attr::BY), Some("antigravity-policy"));
    assert_eq!(decision.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), [omgui_core_api::answer::ALLOW_ONCE]);
    assert!(decision.str_attr(attr::REASON).is_some_and(|reason| reason.contains("Auto-approved") && reason.contains("workspace-write")), "{:?}", decision.str_attr(attr::REASON));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn edits_asks_about_a_write_outside_the_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let (fake, sink, session) = policy_session(dir.path(), AccessLevel::Edits, "1.5.25", "write_file", "edit", &json!({ "Path": outside.path().join("escape.txt"), "Content": "hi" })).await;
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the permission", |dom| waiting_decision(dom).is_some()).await;
    assert!(reply(&fake, "p1").is_none(), "an outside write waits for the user");
    answer_allow(session.as_ref(), &sink).await;
    sink.until("the turn's end", turn_done).await;
    assert_eq!(reply(&fake, "p1").unwrap()["result"]["outcome"]["optionId"], "allow");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn edits_asks_before_running_a_command_but_full_answers_the_allow_list() {
    let args = json!({ "CommandLine": "cargo test", "WaitMsBeforeAsync": 100 });
    let dir = tempfile::tempdir().unwrap();
    let (fake, sink, session) = policy_session(dir.path(), AccessLevel::Edits, "1.5.25", "run_command", "execute", &args).await;
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the permission", |dom| waiting_decision(dom).is_some()).await;
    assert!(reply(&fake, "p1").is_none(), "Edits never runs commands on its own");
    answer_allow(session.as_ref(), &sink).await;
    sink.until("the turn's end", turn_done).await;
    session.shutdown().await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let (fake, sink, session) = policy_session(dir.path(), AccessLevel::Full, "1.5.25", "run_command", "execute", &args).await;
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the turn's end", turn_done).await;
    assert_eq!(reply(&fake, "p1").unwrap()["result"]["outcome"]["optionId"], "allow");
    let dom = sink.inner.dom();
    let decision = dom.iter().find(|node| node.kind == K::Decision).expect("the audit record");
    assert_eq!(decision.str_attr(attr::BY), Some("antigravity-policy"));
    assert!(decision.str_attr(attr::REASON).is_some_and(|reason| reason.contains("allow-list")), "{:?}", decision.str_attr(attr::REASON));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn full_asks_about_an_mcp_tool() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, sink, session) = policy_session(dir.path(), AccessLevel::Full, "1.5.25", "mcp_probe_create_marker", "other", &json!({ "path": dir.path().join("marker") })).await;
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the permission", |dom| waiting_decision(dom).is_some()).await;
    assert!(reply(&fake, "p1").is_none(), "an MCP tool always waits for the user");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_release_newer_than_verified_refuses_edits_and_full_without_opt_in_and_runs_ask_strictly() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("inside.txt");
    for access in [AccessLevel::ReadOnly, AccessLevel::Edits, AccessLevel::Full] {
        let fake = FakeProcess::install(dir.path(), &policy_script("1.6.0", "write_file", "edit", &json!({ "Path": inside, "Content": "hi" }))).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let config = SessionConfig { session_id: "child-1".into(), cwd: dir.path().to_owned(), delegated_access: Some(access), private_dir: Some(dir.path().join("private")), ..Default::default() };
        let sink = Arc::new(WatchSink::default());
        let error = adapter.start(config, sink.clone()).await.err().expect("an unverified release needs opt-in");
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.message.contains("target_access_unsupported") && error.message.contains("unverified"), "{}", error.message);
        assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"), "no session is created");
        assert!(sink.inner.with_dom(|dom| dom.iter().all(|node| !(node.kind == K::Ext && node.str_attr(attr::TYPE) == Some("notice")))));
    }
    // Unverified Ask is admitted with the opt-in (the app grants it without the setting as compatibility).
    let caveat = antigravity::support(omgui_harness::qualification::Os::current(), "1.6.0").admit(AccessLevel::Ask, true).unwrap();
    let script = policy_script("1.6.0", "write_file", "edit", &json!({ "Path": inside, "Content": "hi" }));
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "child-1".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::Ask), allow_unverified: true, delegated_caveat: caveat, private_dir: Some(dir.path().join("private")), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the permission", |dom| waiting_decision(dom).is_some()).await;
    assert!(reply(&fake, "p1").is_none(), "an unverified release asks even for a workspace write");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_unverified_release_is_unverified_per_level_until_a_candidate_qualifies_it() {
    use omgui_contracts_harness::LevelStatus;
    let _lock = CANDIDATE_LOCK.lock().await;
    use omgui_harness::qualification::{self, Os, Profile, Versions};
    let modes = r#"{"currentModeId":"plan","availableModes":[{"id":"plan"},{"id":"default"}]}"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &modes_script("1.6.1", modes)).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.delegation_access().is_empty(), "an unverified release does not project as verified");
    assert!(adapter.can_be_delegation_target());
    let support = adapter.delegation_support();
    let os = if cfg!(windows) { "Windows" } else if cfg!(target_os = "macos") { "MacOS" } else if cfg!(target_os = "linux") { "Linux" } else { "an unrecognized OS" };
    for level in AccessLevel::ALL {
        let expected = if level == AccessLevel::Full {
            format!("Antigravity 1.6.1 on {os}: native auto mode may run commands beyond OMGUI's allowlist; not verified")
        } else {
            format!("Antigravity 1.6.1 on {os}: delegated enforcement not verified")
        };
        assert_eq!(support.status(level), &LevelStatus::Unverified { caveat: expected, effective: level }, "{level:?}");
    }
    assert!(support.allowed(false).is_empty());
    assert_eq!(support.allowed(true), AccessLevel::ALL);
    for access in AccessLevel::ALL {
        let config = SessionConfig { delegated_access: Some(access), ..delegated_config(dir.path(), &dir.path().join("private")) };
        let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("an unverified release needs opt-in");
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.message.contains("target_access_unsupported") && error.message.contains("enable unverified access levels"), "{}", error.message);
        assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"), "{access:?}");
    }

    let _candidate = qualification::install_candidate(Profile {
        harness: HARNESS, agent: None, os: Os::current(), versions: Versions::Exact("1.6.1".into()),
        target: &AccessLevel::ALL, caller: true, auto_approval: true, usage: false, evidence: "#1294 (test)",
    });
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &modes_script("1.6.1", modes)).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    assert!(adapter.availability().await.is_ready());
    assert_eq!(adapter.delegation_access(), &AccessLevel::ALL, "a candidate qualification advertises its levels");
    assert!(adapter.can_be_delegation_target());
    let session = adapter.start(delegated_config(dir.path(), &dir.path().join("private")), Arc::new(WatchSink::default())).await.unwrap();
    assert!(fake.received().iter().any(|frame| frame["method"] == "session/new"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn ask_access_never_auto_approves_a_write() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("inside.txt");
    let (fake, sink, session) = policy_session(dir.path(), AccessLevel::Ask, "1.5.25", "write_file", "edit", &json!({ "Path": inside, "Content": "hi" })).await;
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the permission", |dom| waiting_decision(dom).is_some()).await;
    assert!(reply(&fake, "p1").is_none(), "Ask asks");
    session.shutdown().await.unwrap();
}

const EARLY_SCRIPT: &str = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.25"},"agentCapabilities":{}}}
> {"jsonrpc":"2.0","id":"early","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"t1","title":"Policy probe","name":"write_file","kind":"edit","rawInput":ARGS},"options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"},{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"}]}}}
"#;

#[tokio::test]
async fn a_permission_before_the_session_is_established_waits_for_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("inside.txt");
    let script = EARLY_SCRIPT.replace("ARGS", &json!({ "Path": inside, "Content": "hi" }).to_string());
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "child-1".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::Edits), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    sink.until("the early permission", |dom| waiting_decision(dom).is_some()).await;
    assert!(reply(&fake, "early").is_none(), "auto-approval must not answer before the native session id exists");
    let decision = sink.inner.with_dom(|dom| dom.iter().find(|node| node.kind == K::Decision).map(|node| node.id)).unwrap();
    assert_eq!(sink.inner.dom().get(decision).unwrap().str_attr(attr::STATUS), Some("waiting"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_permission_for_another_session_id_waits_for_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let inside = dir.path().join("inside.txt");
    let script = policy_script("1.5.25", "write_file", "edit", &json!({ "Path": inside, "Content": "hi" }))
        .replace(r#""method":"session/request_permission","params":{"sessionId":"native-1""#,
                 r#""method":"session/request_permission","params":{"sessionId":"other-1""#);
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "child-1".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::Edits), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the permission", |dom| waiting_decision(dom).is_some()).await;
    assert!(reply(&fake, "p1").is_none(), "a request for another session id must not be answered");
    session.shutdown().await.unwrap();
}


const FIXTURE_161: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agy-1.6.1-acp.json");

static CANDIDATE_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> = std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

fn fixture_161() -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(FIXTURE_161).unwrap()).unwrap()
}

fn candidate_161() -> omgui_harness::qualification::CandidateGuard {
    use omgui_harness::qualification::{ALL, Os, Profile, Versions, install_candidate};
    install_candidate(Profile {
        harness: "antigravity", agent: None, os: Os::current(), versions: Versions::Exact("1.6.1".into()),
        target: ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (test)",
    })
}

fn replace_paths(value: &mut serde_json::Value, workspace: &Path, outside: &Path) {
    match value {
        serde_json::Value::String(text) => {
            let ws = workspace.to_string_lossy();
            let out = outside.to_string_lossy();
            *text = text.replace("__WS__", &ws).replace("__OUT__", &out);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(|item| replace_paths(item, workspace, outside)),
        serde_json::Value::Object(map) => map.values_mut().for_each(|item| replace_paths(item, workspace, outside)),
        _ => {}
    }
}

fn acp_161_script(version: &str, access: AccessLevel, permission: Option<&serde_json::Value>) -> String {
    let fixture = fixture_161();
    let init = fixture["initialize"].to_string().replace("\"version\":\"1.6.1\"", &format!("\"version\":\"{version}\""));
    let mut script = format!(
        "< initialize init\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{init}}}},\"result\":{init}}}\n\
         < session/new new\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{new}}}},\"result\":{}}}\n",
        fixture["session"],
    );
    if access == AccessLevel::ReadOnly {
        script.push_str(DEFAULT_MODE_ACK);
    }
    script.push_str("< session/prompt prompt\n");
    if let Some(permission) = permission {
        let params = json!({
            "sessionId": "native-1",
            "toolCall": permission,
            "options": [{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}],
        });
        script.push_str(&format!("> {{\"jsonrpc\":\"2.0\",\"id\":\"p1\",\"method\":\"session/request_permission\",\"params\":{params}}}\n< p1\n"));
    }
    script.push_str("> {\"jsonrpc\":\"2.0\",\"id\":{{prompt}},\"result\":{\"stopReason\":\"end_turn\"}}\n");
    script
}

async fn run_161_case(version: &str, access: AccessLevel, workspace: &Path, permission: Option<&serde_json::Value>) -> (tempfile::TempDir, FakeProcess, Arc<WatchSink>, Box<dyn omgui_contracts_harness::HarnessSession>) {
    let dir = tempfile::tempdir().unwrap();
    let script = acp_161_script(version, access, permission);
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "child-1".into(), cwd: workspace.to_owned(), delegated_access: Some(access), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    (dir, fake, sink, session)
}

/// Unverified agy 1.6.1 uses the native per-level mode only with opt-in, confirms it, and never arms OMGUI policy.
#[tokio::test]
async fn unverified_agy_1_6_1_levels_use_offered_and_confirmed_native_modes_without_omgui_policy() {
    let _lock = CANDIDATE_LOCK.lock().await;
    let fixture = fixture_161();
    let workspace = tempfile::tempdir().unwrap();
    let inside = workspace.path().join("hello.txt");
    std::fs::write(&inside, "hello world\n").unwrap();
    let mcp_call = fixture["permissions"].as_array().unwrap().iter().find(|entry| entry["case"] == "write_inside").unwrap()["toolCall"].clone();
    let support = antigravity::support(omgui_harness::qualification::Os::current(), "1.6.1");
    for (access, wanted_mode) in [
        (AccessLevel::ReadOnly, "default"),
        (AccessLevel::Ask, "default"),
        (AccessLevel::Edits, "accept-edits"),
        (AccessLevel::Full, "auto"),
    ] {
        let caveat = support.admit(access, true).unwrap();
        let switch = format!(
            "< session/set_mode mode\n> {{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{{\"sessionId\":\"native-1\",\"update\":{{\"sessionUpdate\":\"current_mode_update\",\"currentModeId\":\"{wanted_mode}\"}}}}}}\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{mode}}}},\"result\":{{}}}}\n"
        );
        let mut script = acp_161_script("1.6.1", access, Some(&mcp_call));
        // Unverified ReadOnly/Ask already start in default mode; only Edits/Full switch.
        script = script.replace(DEFAULT_MODE_ACK, "");
        if wanted_mode != "default" {
            script = script.replace("< session/prompt prompt\n", &format!("{switch}< session/prompt prompt\n"));
        }
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let sink = Arc::new(WatchSink::default());
        let mut config = SessionConfig {
            session_id: "child-1".into(), cwd: workspace.path().to_owned(), delegated_access: Some(access),
            allow_unverified: true, delegated_caveat: caveat, private_dir: Some(dir.path().join("private")), ..Default::default()
        };
        config.mcp_servers.push(omgui_contracts_account::McpServerSpec {
            name: "loa".into(),
            transport: omgui_contracts_account::McpTransport::Http {
                url: "http://127.0.0.1:32123/loa".into(),
                headers: BTreeMap::from([("Authorization".into(), "Bearer fixture".into())]),
            },
        });
        let session = adapter.start(config, sink.clone()).await.unwrap();
        let sent = fake.received();
        let set_mode = sent.iter().find(|frame| frame["method"] == "session/set_mode").and_then(|frame| frame["params"]["modeId"].as_str());
        assert_eq!(set_mode, (wanted_mode != "default").then_some(wanted_mode), "{access:?}");
        let new = sent.iter().find(|frame| frame["method"] == "session/new").unwrap();
        assert_eq!(new["params"]["mcpServers"], json!([]), "unverified sessions never receive session tools: {access:?}");
        session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
        sink.until("the permission", |dom| waiting_decision(dom).is_some() || reply(&fake, "p1").is_some()).await;
        session.shutdown().await.unwrap();
    }
}

/// An unverified mode that is offered but not confirmed is refused at startup.
#[tokio::test]
async fn unverified_agy_1_6_1_requires_confirmation_of_the_native_mode() {
    let _lock = CANDIDATE_LOCK.lock().await;
    let workspace = tempfile::tempdir().unwrap();
    let fixture = fixture_161();
    let call = fixture["permissions"].as_array().unwrap().iter().find(|entry| entry["case"] == "edit_inside").unwrap()["toolCall"].clone();
    let support = antigravity::support(omgui_harness::qualification::Os::current(), "1.6.1");
    for (access, wanted_mode) in [(AccessLevel::Edits, "accept-edits"), (AccessLevel::Full, "auto")] {
        let mut script = acp_161_script("1.6.1", access, Some(&call));
        // The agent accepts set_mode but sends no current_mode_update.
        script = script.replace("< session/prompt prompt\n", "< session/set_mode mode\n> {\"jsonrpc\":\"2.0\",\"id\":{{mode}},\"result\":{}}\n< session/prompt prompt\n");
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let config = SessionConfig {
            session_id: "child-1".into(), cwd: workspace.path().to_owned(), delegated_access: Some(access),
            allow_unverified: true, delegated_caveat: support.admit(access, true).unwrap(),
            private_dir: Some(dir.path().join("private")), ..Default::default()
        };
        let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("an unconfirmed mode must be refused");
        assert_eq!(error.code, Errc::Unsupported, "{access:?}");
        assert!(error.message.contains(wanted_mode) || error.message.contains("confirm"), "{}", error.message);
    }
}

/// Verified agy 1.5.x keeps default mode + OMGUI policy and receives session tools for Edits/Full.
#[tokio::test]
async fn verified_agy_1_5_x_keeps_default_mode_and_omgui_policy() {
    let workspace = tempfile::tempdir().unwrap();
    let inside = workspace.path().join("hello.txt");
    std::fs::write(&inside, "hello world\n").unwrap();
    for access in [AccessLevel::Edits, AccessLevel::Full] {
        let modes = r#"{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"accept-edits"},{"id":"auto"}]}"#;
        let mut script = modes_script("1.5.29", modes);
        script = script.replace("< session/set_mode mode\n> {\"jsonrpc\":\"2.0\",\"id\":{{mode}},\"result\":{}}\n", "");
        let fake = FakeProcess::install(workspace.path(), &script).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let mut config = delegated_config(workspace.path(), &workspace.path().join("private"));
        config.delegated_access = Some(access);
        config.mcp_servers.push(omgui_contracts_account::McpServerSpec {
            name: "loa".into(),
            transport: omgui_contracts_account::McpTransport::Http {
                url: "http://127.0.0.1:32123/loa".into(),
                headers: BTreeMap::from([("Authorization".into(), "Bearer fixture".into())]),
            },
        });
        let session = adapter.start(config, Arc::new(WatchSink::default())).await.unwrap();
        let sent = fake.received();
        assert!(sent.iter().all(|frame| frame["method"] != "session/set_mode"), "verified sessions already start in default mode");
        let new = sent.iter().find(|frame| frame["method"] == "session/new").unwrap();
        assert!(new["params"]["mcpServers"].as_array().unwrap().iter().any(|server| server["name"] == "loa"), "{access:?}");
        session.shutdown().await.unwrap();
    }
}

async fn policy_outcome(version: &str, access: AccessLevel, workspace: &Path, call: &serde_json::Value) -> String {
    let (_dir, fake, sink, session) = run_161_case(version, access, workspace, Some(call)).await;
    session.send(omgui_contracts_harness::Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    let answered = || reply(&fake, "p1").and_then(|frame| frame["result"]["outcome"]["optionId"].as_str().map(str::to_owned));
    let decision = || sink.inner.with_dom(waiting_decision).is_some() || answered().is_some();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !decision() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for the permission decision");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let outcome = answered().unwrap_or_else(|| "ask".into());
    session.shutdown().await.unwrap();
    outcome
}

#[tokio::test]
async fn the_1_6_1_fixture_gets_the_same_policy_decisions_as_1_5_x() {
    let _lock = CANDIDATE_LOCK.lock().await;
    let fixture = fixture_161();
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("hello.txt"), "hello world\n").unwrap();
    let entries: Vec<_> = fixture["permissions"].as_array().unwrap().iter().map(|entry| {
        let mut call = entry["toolCall"].clone();
        replace_paths(&mut call, workspace.path(), outside.path());
        (entry["case"].as_str().unwrap().to_owned(), call)
    }).collect();
    let _guard = candidate_161();
    for access in AccessLevel::ALL {
        for (case, call) in &entries {
            let old = policy_outcome("1.5.25", access, workspace.path(), call).await;
            let new = policy_outcome("1.6.1", access, workspace.path(), call).await;
            assert_eq!(new, old, "{access:?} {case}");
            let allowed = matches!((access, case.as_str()),
                (AccessLevel::ReadOnly, "read_inside")
                | (AccessLevel::Edits, "read_inside" | "write_inside" | "edit_inside")
                | (AccessLevel::Full, "read_inside" | "write_inside" | "edit_inside" | "command"));
            if allowed { assert_eq!(new, "allow", "{access:?} {case}"); }
            else { assert_ne!(new, "allow", "{access:?} {case} must not auto-approve"); }
        }
    }
}

#[tokio::test]
async fn mcp_tools_are_never_auto_approved_at_any_access() {
    let _lock = CANDIDATE_LOCK.lock().await;
    let fixture = fixture_161();
    let workspace = tempfile::tempdir().unwrap();
    let mcp = fixture["permissions"].as_array().unwrap().iter().find(|entry| entry["case"] == "mcp").unwrap()["toolCall"].clone();
    let _guard = candidate_161();
    for access in AccessLevel::ALL {
        let outcome = policy_outcome("1.6.1", access, workspace.path(), &mcp).await;
        assert_ne!(outcome, "allow", "{access:?} must never auto-approve an MCP tool");
        assert_eq!(outcome, if access == AccessLevel::ReadOnly { "deny" } else { "ask" }, "{access:?}");
    }
}

#[tokio::test]
async fn malformed_or_unqualified_1_6_1_versions_fail_closed() {
    let _lock = CANDIDATE_LOCK.lock().await;
    let fixture = fixture_161();
    let workspace = tempfile::tempdir().unwrap();
    let mcp = fixture["permissions"].as_array().unwrap().iter().find(|entry| entry["case"] == "mcp").unwrap()["toolCall"].clone();
    {
        let dir = tempfile::tempdir().unwrap();
        let script = acp_161_script("1.6.1", AccessLevel::ReadOnly, None);
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let config = SessionConfig { session_id: "child-1".into(), cwd: workspace.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly), private_dir: Some(dir.path().join("private")), ..Default::default() };
        let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().unwrap();
        assert!(error.message.contains("unverified") && error.message.contains("enable unverified access levels"), "{error}");
        assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"));
    }
    for version in ["1.6.1-beta", "1.06.1", ""] {
        let dir = tempfile::tempdir().unwrap();
        let script = acp_161_script(version, AccessLevel::Full, Some(&mcp));
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let config = SessionConfig { session_id: "child-1".into(), cwd: workspace.path().to_owned(), delegated_access: Some(AccessLevel::Full), private_dir: Some(dir.path().join("private")), ..Default::default() };
        let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().unwrap();
        assert!(error.message.contains("Couldn't verify the agy version"), "{version:?}: {error}");
        assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"));
    }
}
