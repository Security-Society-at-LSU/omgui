use omgui_harness_runtime::{Adapter, LevelStatus, SessionConfig};
use omgui_harness_runtime::qualification::{self, CandidateGuard, Os, Profile, Versions};
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_api::{Answer, ModelSelection, ModelSwitch, Prompt};
use omgui_core_api::writer::DomWriter;
use omgui_core::MemorySink;
use omgui_core_api::{ElementKind as K, attr};
use omgui_core_api::answer;
use omgui_acp::{DIALECT, DelegatedAgent};
use omgui_engine::{Dialect, EngineAdapter, Probe};
use omgui_harness::testing::{FakeProcess, WatchSink};
use omgui_util_api::error::Errc;
use std::sync::Arc;

const SCRIPT: &str = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1"}}
< session/prompt prompt
> {"jsonrpc":"2.0","id":"r1","method":"fs/read_text_file","params":{"sessionId":"native-1","path":"note.txt"}}
< r1
> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","title":"Run ls"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Deny","kind":"reject_once"}]}}
< p1
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello"}}}}
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"end_turn"}}
"#;

#[tokio::test]
async fn a_turn_reads_a_file_waits_on_a_permission_and_ends() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "from disk").unwrap();
    let fake = FakeProcess::install(dir.path(), SCRIPT).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Say hello".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    let waiting = |dom: &omgui_core_api::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
    sink.until("the permission", |dom| waiting(dom).is_some()).await;
    let decision = sink.inner.with_dom(waiting).unwrap();
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "owner".into() }).await.unwrap();
    sink.until("the turn's end", |dom| dom.iter().any(|n| n.kind == K::Turn && n.str_attr(attr::STATUS) == Some("done"))).await;
    session.shutdown().await.unwrap();

    let dom = sink.inner.dom();
    assert_eq!(dom.root().unwrap().str_attr(attr::NATIVE_ID), Some("native-1"));
    assert!(dom.iter().any(|n| n.kind == K::Message && n.text == "Hello"));
    let sent = fake.received();
    let methods: Vec<_> = sent.iter().filter_map(|frame| frame["method"].as_str()).collect();
    assert_eq!(methods, ["initialize", "session/new", "session/prompt"]);
    assert_eq!((&sent[2]["params"]["sessionId"], &sent[2]["params"]["prompt"][0]["text"]), (&"native-1".into(), &"Say hello".into()));
    let reply = |id: &str| sent.iter().find(|frame| frame["id"] == id).unwrap_or_else(|| panic!("no answer to {id} in {sent:?}"));
    assert_eq!(reply("r1")["result"]["content"], "from disk");
    assert_eq!(reply("p1")["result"]["outcome"]["optionId"], "yes");
}

#[tokio::test]
async fn canonical_answer_matches_kind_before_option_id() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1"}}
< session/prompt prompt
> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","title":"Run ls"},"options":[{"optionId":"allow_once","name":"Always","kind":"allow_always"},{"optionId":"once","name":"Once","kind":"allow_once"}]}}
< p1
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"end_turn"}}
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-2".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Run".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    let waiting = |dom: &omgui_core_api::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
    sink.until("the permission", |dom| waiting(dom).is_some()).await;
    let decision = sink.inner.with_dom(waiting).unwrap();
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "owner".into() }).await.unwrap();
    sink.until("the turn's end", |dom| dom.iter().any(|n| n.kind == K::Turn && n.str_attr(attr::STATUS) == Some("done"))).await;
    session.shutdown().await.unwrap();

    let sent = fake.received();
    let reply = sent.iter().find(|frame| frame["id"] == "p1").unwrap();
    assert_eq!(reply["result"]["outcome"]["optionId"], "once");
}

#[tokio::test]
async fn config_options_drive_model_and_effort() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1","configOptions":[@models@,"currentValue":"quick"},@efforts@,"currentValue":"low"}]}}
< session/set_config_option start
> {"jsonrpc":"2.0","id":{{start}},"result":{"configOptions":[@models@,"currentValue":"smart"},@efforts@,"currentValue":"low"}]}}
< session/set_config_option start_effort
> {"jsonrpc":"2.0","id":{{start_effort}},"result":{"configOptions":[@models@,"currentValue":"smart"},@efforts@,"currentValue":"high"}]}}
< session/set_config_option model
> {"jsonrpc":"2.0","id":{{model}},"result":{"configOptions":[@models@,"currentValue":"quick"},@efforts@,"currentValue":"low"}]}}
< session/set_config_option effort
> {"jsonrpc":"2.0","id":{{effort}},"result":{"configOptions":[@models@,"currentValue":"quick"},@efforts@,"currentValue":"high"}]}}
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"config_option_update","configOptions":[{"id":"model","name":"Model","type":"select","currentValue":"smart","options":[{"value":"smart","name":"Smart"}]},{"id":"reasoning","name":"Reasoning","type":"select","category":"thought_level","currentValue":"high","options":[{"value":"high","name":"High"}]}]}}}
"#
    .replace("@models@", r#"{"id":"engine","name":"Model","type":"select","category":"model","options":[{"group":"default","name":"Default","options":[{"value":"quick","name":"Quick"}]},{"group":"advanced","name":"Advanced","options":[{"value":"smart","name":"Smart"}]}]"#)
    .replace("@efforts@", r#"{"id":"reasoning","name":"Reasoning","type":"select","category":"thought_level","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = EngineAdapter::new(const { &Dialect { harness: "test-acp", probe: Probe::Handshake, ..DIALECT } }, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-3".into(), cwd: dir.path().to_owned(), model: Some("smart".into()), effort: Some("high".into()), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();

    let caps = adapter.capabilities();
    assert_eq!(caps.model_switch, ModelSwitch::PerTurn);
    assert!(caps.effort);
    let models = session.models().await.unwrap();
    assert_eq!(models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.provider.as_str())).collect::<Vec<_>>(), [("quick", "Quick", session.harness()), ("smart", "Smart", session.harness())]);
    assert!(models[0].efforts.is_empty());
    assert_eq!(models[1].efforts, ["low", "high"]);
    let settings = |model, effort| sink.inner.with_dom(|dom| {
        let root = dom.root().unwrap();
        assert_eq!(root.str_attr(attr::MODEL), Some(model));
        assert_eq!(root.str_attr(attr::EFFORT), Some(effort));
    });
    settings("smart", "high");
    session.set_model(ModelSelection { model: "quick".into(), role: None }).await.unwrap();
    settings("quick", "low");
    session.set_effort("high".into()).await.unwrap();
    sink.until("the config option update", |dom| dom.root().unwrap().str_attr(attr::MODEL) == Some("smart")).await;
    settings("smart", "high");
    let models = session.models().await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "smart");
    assert_eq!(models[0].efforts, ["high"]);
    session.shutdown().await.unwrap();

    let sent = fake.received();
    let params: Vec<_> = sent.iter().filter(|f| f["method"] == "session/set_config_option").map(|f| &f["params"]).collect();
    assert_eq!(params.len(), 4);
    for (params, (id, value)) in params.into_iter().zip([("engine", "smart"), ("reasoning", "high"), ("engine", "quick"), ("reasoning", "high")]) {
        assert_eq!(params, &serde_json::json!({ "sessionId": "native-1", "configId": id, "value": value }));
    }
}

fn select(id: &str, category: &str, current: &str, choices: &[(&str, &str)]) -> String {
    let choices: Vec<_> = choices.iter().map(|(value, name)| serde_json::json!({ "value": value, "name": name })).collect();
    serde_json::json!({ "id": id, "name": id, "type": "select", "category": category, "currentValue": current, "options": choices }).to_string()
}

fn options(model: &str, effort: &str) -> String {
    let models = select("engine", "model", model, &[("g-flash", "Gemini 3.8 Flash"), ("g-pro", "Gemini 3.8 Pro")]);
    let efforts = select("reasoning", "thought_level", effort, &[("low", "Low"), ("high", "High")]);
    format!("[{models},{efforts}]")
}

fn config_script(created: &str, replies: &[String]) -> String {
    let mut script = format!(
        "< initialize init\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{init}}}},\"result\":{{\"protocolVersion\":1,\"agentCapabilities\":{{}}}}}}\n< session/new new\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{new}}}},\"result\":{{\"sessionId\":\"native-1\",\"configOptions\":{created}}}}}\n"
    );
    for (n, reply) in replies.iter().enumerate() {
        script += &format!("< session/set_config_option set{n}\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{set{n}}}}},\"result\":{{\"configOptions\":{reply}}}}}\n");
    }
    script
}

fn set_params(fake: &FakeProcess) -> Vec<serde_json::Value> {
    fake.received().iter().filter(|f| f["method"] == "session/set_config_option").map(|f| f["params"].clone()).collect()
}

async fn start_with(script: &str, model: Option<&str>, effort: Option<&str>) -> (omgui_util_api::error::Result<Box<dyn omgui_harness_runtime::HarnessSession>>, FakeProcess, Arc<WatchSink>) {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = EngineAdapter::new(const { &Dialect { harness: "test-acp", probe: Probe::Handshake, ..DIALECT } }, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-4".into(), cwd: dir.path().to_owned(), model: model.map(Into::into), effort: effort.map(Into::into), ..Default::default() };
    let started = adapter.start(config, sink.clone()).await;
    std::mem::forget(dir);
    (started, fake, sink)
}

#[tokio::test]
async fn human_friendly_names_resolve_to_option_values() {
    let script = config_script(&options("g-pro", "low"), &[options("g-flash", "low"), options("g-flash", "high"), options("g-pro", "high")]);
    let (session, fake, sink) = start_with(&script, Some("gemini-3.8-flash"), Some("HIGH")).await;
    let session = session.unwrap();
    sink.inner.with_dom(|dom| {
        let root = dom.root().unwrap();
        assert_eq!((root.str_attr(attr::MODEL), root.str_attr(attr::EFFORT)), (Some("g-flash"), Some("high")));
    });
    session.set_model(ModelSelection { model: "Gemini 3.8 Pro".into(), role: None }).await.unwrap();
    sink.inner.with_dom(|dom| assert_eq!(dom.root().unwrap().str_attr(attr::MODEL), Some("g-pro")));
    session.shutdown().await.unwrap();
    let values: Vec<_> = set_params(&fake).iter().map(|p| (p["configId"].as_str().unwrap().to_owned(), p["value"].as_str().unwrap().to_owned())).collect();
    assert_eq!(values, [("engine".to_owned(), "g-flash".to_owned()), ("reasoning".to_owned(), "high".to_owned()), ("engine".to_owned(), "g-pro".to_owned())]);
}

#[tokio::test]
async fn an_unknown_model_fails_the_start_and_lists_the_choices() {
    let (session, fake, _) = start_with(&config_script(&options("g-pro", "low"), &[]), Some("gemini-9"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("doesn't offer model gemini-9"), "{error}");
    assert!(error.contains("g-flash (Gemini 3.8 Flash), g-pro (Gemini 3.8 Pro)"), "{error}");
    assert!(set_params(&fake).is_empty());
}

#[tokio::test]
async fn an_unknown_effort_fails_the_start_and_lists_the_choices() {
    let (session, _, _) = start_with(&config_script(&options("g-pro", "low"), &[]), None, Some("extreme")).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("doesn't offer effort extreme") && error.contains("low (Low), high (High)"), "{error}");
}

#[tokio::test]
async fn an_ambiguous_name_fails_the_start() {
    let models = select("engine", "model", "a", &[("a", "Gemini Flash"), ("b", "gemini-flash"), ("c", "Gemini Pro")]);
    let (session, _, _) = start_with(&config_script(&format!("[{models}]"), &[]), Some("GEMINI flash"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("ambiguous") && error.contains("a (Gemini Flash)") && error.contains("b (gemini-flash)") && !error.contains("Gemini Pro"), "{error}");
}

#[tokio::test]
async fn a_reply_that_keeps_the_old_value_fails_the_start() {
    let script = config_script(&options("g-pro", "low"), &[options("g-pro", "low")]);
    let (session, fake, _) = start_with(&script, Some("gemini-3.8-flash"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("didn't apply model gemini-3.8-flash"), "{error}");
    assert_eq!(set_params(&fake).len(), 1);
}

#[tokio::test]
async fn a_configured_model_without_a_model_option_fails_the_start() {
    let efforts = format!("[{}]", select("reasoning", "thought_level", "low", &[("low", "Low"), ("high", "High")]));
    let (session, _, _) = start_with(&config_script(&efforts, &[]), Some("gemini-3.8-flash"), None).await;
    let error = session.err().expect("the start must fail");
    assert_eq!(error.code, omgui_util_api::error::Errc::Unsupported);
    assert!(error.message.contains("gemini-3.8-flash"), "{}", error.message);
}

#[tokio::test]
async fn a_configured_effort_without_an_effort_option_is_skipped() {
    let models = format!("[{}]", select("engine", "model", "g-flash", &[("g-flash", "Gemini 3.8 Flash")]));
    let (session, fake, _) = start_with(&config_script(&models, &[]), Some("g-flash"), Some("high")).await;
    session.unwrap().shutdown().await.unwrap();
    assert!(set_params(&fake).is_empty());
}

#[tokio::test]
async fn http_mcp_servers_the_agent_cannot_take_are_left_out() {
    use omgui_account_api::{McpServerSpec, McpTransport};
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1"}}
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    let mcp_servers = vec![
        McpServerSpec { name: "surfaces".into(), transport: McpTransport::Http { url: "http://127.0.0.1:1/mcp".into(), headers: Default::default() } },
        McpServerSpec { name: "files".into(), transport: McpTransport::Stdio { command: "files-mcp".into(), args: Vec::new(), env: Default::default() } },
    ];
    let config = SessionConfig { session_id: "app-4".into(), cwd: dir.path().to_owned(), mcp_servers, ..Default::default() };
    adapter.start(config, Arc::new(WatchSink::default())).await.unwrap().shutdown().await.unwrap();
    let sent = fake.received();
    let new = sent.iter().find(|frame| frame["method"] == "session/new").unwrap();
    let names: Vec<_> = new["params"]["mcpServers"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["files"]);
}

#[tokio::test]
async fn startup_errors_name_the_stage_and_hide_agent_output() {
    let rejected = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"error":{"code":-32603,"message":"private-startup-value"}}
"#;
    for (stage, script, code) in [
        ("initialize", "stderr private-startup-value\nexit 3\n", Errc::Closed),
        ("session/new", rejected, Errc::Rejected),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), script).unwrap();
        let adapter = EngineAdapter::new(&DIALECT, fake.executable());
        let config = SessionConfig { session_id: "app-6".into(), cwd: dir.path().to_owned(), ..Default::default() };
        let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().unwrap();
        assert_eq!(error.code, code, "{stage}");
        assert!(error.message.contains(stage), "{stage}: {error}");
        assert!(!error.message.contains("private-startup-value"), "{stage}: {error}");
    }
    let dir = tempfile::tempdir().unwrap();
    let adapter = EngineAdapter::new(&DIALECT, dir.path().join("no-such-agent"));
    let config = SessionConfig { session_id: "app-6".into(), cwd: dir.path().to_owned(), ..Default::default() };
    assert_eq!(adapter.start(config, Arc::new(WatchSink::default())).await.err().unwrap().code, Errc::NotFound);
}

const OPENCODE_VERSION: &str = "1.19.6";
const OPENCODE_TARGET: &[AccessLevel] = &[AccessLevel::ReadOnly, AccessLevel::Ask];

fn opencode_candidate() -> CandidateGuard {
    qualification::install_candidate(Profile {
        harness: "acp", agent: Some("opencode"), os: Os::current(), versions: Versions::Exact(OPENCODE_VERSION.into()),
        target: OPENCODE_TARGET, caller: false, auto_approval: false, usage: false, evidence: "#1293 (test)",
    })
}

const OPENCODE_STARTUP_FILES: &[&str] = &["opencode.json", "opencode.jsonc", ".opencode/opencode.json", ".opencode/opencode.jsonc"];

fn test_isolation_available(version: &str) -> bool {
    let Some(parsed) = omgui_exec::exec::parse_version(version) else { return true };
    if parsed.contains('-') { return false; }
    let numeric: Vec<u64> = parsed.split(['.', '+']).take(3).filter_map(|part| part.parse().ok()).collect();
    numeric.len() < 3 || (numeric[0], numeric[1], numeric[2]) >= (1, 19, 6)
}

fn test_refuse_startup(cwd: &std::path::Path) -> omgui_util_api::error::Result<()> {
    if cwd.ancestors().any(|dir| OPENCODE_STARTUP_FILES.iter().any(|name| dir.join(name).exists())) {
        return Err(omgui_util_api::error::err(Errc::Unsupported, "launch_review_required: this folder has OpenCode startup files; start a new delegation to review them"));
    }
    Ok(())
}

/// Mirrors the isolation contract `omgui_harness_opencode::configure_isolated` provides (the app wires the real one).
fn test_configure(cmd: &mut tokio::process::Command, config: &SessionConfig) -> omgui_util_api::error::Result<()> {
    use omgui_harness_runtime::platform::{base_environment, private_dir};
    let private = config.private_dir.as_deref().ok_or_else(|| omgui_util_api::error::err(Errc::InvalidArgument, "Delegated launch requires a private directory"))?;
    let root = private.join("opencode");
    let mut builder = private_dir();
    builder.recursive(true).create(&root)?;
    for sub in ["config", "data", "state", "cache", "tmp"] {
        builder.recursive(true).create(&root.join(sub))?;
    }
    let (config_dir, data, state, cache, tmp) = (root.join("config"), root.join("data"), root.join("state"), root.join("cache"), root.join("tmp"));
    let mut permission = serde_json::Map::new();
    permission.insert("*".into(), "deny".into());
    for key in ["read", "glob", "grep", "list", "todowrite"] { permission.insert(key.into(), "allow".into()); }
    for key in ["edit", "write", "bash", "webfetch", "websearch", "external_directory", "task", "doom_loop", "mcp_*"] { permission.insert(key.into(), "deny".into()); }
    for server in &config.mcp_servers { permission.insert(format!("{}_*", server.name), "deny".into()); }
    base_environment(cmd);
    cmd.env("OPENCODE_CONFIG_DIR", &config_dir)
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_CACHE_HOME", &cache)
        .env("TMPDIR", &tmp).env("TMP", &tmp).env("TEMP", &tmp)
        .env("OPENCODE_PURE", "1")
        .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "true")
        .env("OPENCODE_CONFIG_CONTENT", serde_json::json!({ "permission": permission }).to_string());
    Ok(())
}

static OPENCODE_HOOK: DelegatedAgent = DelegatedAgent {
    agent: "opencode",
    caveat: "OpenCode's native permission config is not guaranteed to enforce the requested access.",
    min_isolation: (1, 19, 6),
    isolation_available: test_isolation_available,
    refuse_startup: test_refuse_startup,
    configure: test_configure,
};

fn opencode_adapter(dir: &std::path::Path, script: &str) -> (FakeProcess, Arc<dyn Adapter>) {
    let fake = FakeProcess::install(dir, script).unwrap();
    let exe = dir.join(format!("opencode{}", std::env::consts::EXE_SUFFIX));
    if std::fs::hard_link(fake.executable(), &exe).is_err() {
        std::fs::copy(fake.executable(), &exe).unwrap();
    }
    let mut adapter = EngineAdapter::new(&DIALECT, exe).with_hooks(&OPENCODE_HOOK);
    adapter.args = vec!["acp".into()];
    let adapter: Arc<dyn Adapter> = Arc::new(adapter);
    (fake, adapter)
}

fn opencode_script(version: &str) -> String {
    format!(r#"< initialize init
> {{"jsonrpc":"2.0","id":{{{{init}}}},"result":{{"protocolVersion":1,"agentInfo":{{"name":"OpenCode","version":"{version}"}},"agentCapabilities":{{"loadSession":true}}}}}}
"#)
}

#[tokio::test]
async fn unknown_agents_and_unqualified_versions_are_unavailable_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let unknown = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"name":"Other","version":"1.0.0"},"agentCapabilities":{}}}
"#;
    let fake = FakeProcess::install(dir.path(), unknown).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.delegation_access().is_empty());
    assert!(!adapter.can_be_delegation_target());
    assert!(adapter.delegation_reason().is_some_and(|reason| reason.contains("has not been qualified")));
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("an unknown agent is not a target");
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.contains("target_access_unsupported") && error.message.contains("has not been qualified"), "{}", error.message);
    assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"));

    let dir = tempfile::tempdir().unwrap();
    let (fake, adapter) = opencode_adapter(dir.path(), &opencode_script("1.19.5"));
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.delegation_access().is_empty(), "an old version does not project as verified");
    assert!(adapter.delegation_reason().is_some_and(|reason| reason.contains("1.19.6")), "OpenCode below the isolation floor is unsupported");
    let support = adapter.delegation_support();
    for level in AccessLevel::ALL {
        assert!(matches!(support.status(level), LevelStatus::Unsupported { .. }), "{level:?}");
    }
    assert!(support.allowed(false).is_empty() && support.allowed(true).is_empty());
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly), allow_unverified: true, private_dir: Some(dir.path().join("private")), ..Default::default() };
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("a version without startup isolation is unsupported");
    assert!(error.message.contains("target_access_unsupported") && error.message.contains("1.19.6"), "{}", error.message);
    assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"), "no session is created for an unsupported OpenCode version");

    let _guard = opencode_candidate();
    let dir = tempfile::tempdir().unwrap();
    let (fake, adapter) = opencode_adapter(dir.path(), &opencode_script("1.19.7"));
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.delegation_access().is_empty(), "an unlisted version does not project as verified");
    assert!(adapter.delegation_reason().is_none(), "an unlisted OpenCode is unverified, not unavailable");
    let support = adapter.delegation_support();
    for level in AccessLevel::ALL {
        assert!(matches!(support.status(level), LevelStatus::Unverified { .. }), "{level:?}");
    }
    assert!(support.allowed(false).is_empty());
    assert_eq!(support.allowed(true), AccessLevel::ALL);
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("an unverified version needs opt-in");
    assert!(error.message.contains("target_access_unsupported") && error.message.contains("enable unverified access levels"), "{}", error.message);
    assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"));
}

#[tokio::test]
async fn a_qualified_read_only_opencode_launch_isolates_state_and_refuses_client_actions() {
    use omgui_account_api::{McpServerSpec, McpTransport};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "from disk").unwrap();
    let note = dir.path().join("note.txt").display().to_string().replace('\\', "/");
    let script = format!(r#"< initialize init
> {{"jsonrpc":"2.0","id":{{{{init}}}},"result":{{"protocolVersion":1,"agentInfo":{{"name":"OpenCode","version":"{OPENCODE_VERSION}"}},"agentCapabilities":{{"loadSession":true}}}}}}
< session/new new
> {{"jsonrpc":"2.0","id":{{{{new}}}},"result":{{"sessionId":"native-1"}}}}
< session/prompt prompt
> {{"jsonrpc":"2.0","id":"w1","method":"fs/write_text_file","params":{{"sessionId":"native-1","path":"{note}","content":"changed"}}}}
< w1
> {{"jsonrpc":"2.0","id":"t1","method":"terminal/create","params":{{"sessionId":"native-1","command":"echo","args":["hi"]}}}}
< t1
> {{"jsonrpc":"2.0","id":"r1","method":"fs/read_text_file","params":{{"sessionId":"native-1","path":"{note}"}}}}
< r1
> {{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"native-1","toolCall":{{"toolCallId":"c1","name":"edit","title":"Edit note.txt","rawInput":{{"filePath":"{note}","content":"changed"}}}},"options":[{{"optionId":"allow","name":"Allow","kind":"allow_once"}},{{"optionId":"always","name":"Always","kind":"allow_always"}},{{"optionId":"reject","name":"Reject","kind":"reject_once"}}]}}}}
< p1
> {{"jsonrpc":"2.0","id":{{{{prompt}}}},"result":{{"stopReason":"end_turn"}}}}
"#);
    let _guard = opencode_candidate();
    let (fake, adapter) = opencode_adapter(dir.path(), &script);
    assert!(adapter.availability().await.is_ready());
    let private = dir.path().join("private");
    let mcp = vec![McpServerSpec {
        name: "loa".into(),
        transport: McpTransport::Http { url: "http://127.0.0.1:9/loa".into(), headers: Default::default() },
    }];
    let config = SessionConfig {
        session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly),
        private_dir: Some(private.clone()), mcp_servers: mcp, ..Default::default()
    };
    let sink = Arc::new(WatchSink::default());
    let session = adapter.start(config, sink.clone()).await.unwrap();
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
    session.send(Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the turn's end", |dom| dom.iter().any(|node| node.kind == K::Turn && node.str_attr(attr::STATUS) == Some("done"))).await;
    let sent = fake.received();
    let reply = |id: &str| sent.iter().find(|frame| frame["id"] == id).unwrap_or_else(|| panic!("no reply to {id} in {sent:?}"));
    for id in ["w1", "t1", "r1"] { assert!(reply(id)["error"].is_object(), "{id}: {:?}", reply(id)); }
    assert_eq!(reply("p1")["result"]["outcome"]["optionId"], "reject");
    let dom = sink.inner.dom();
    assert!(dom.iter().all(|node| node.kind != K::Decision || node.str_attr(attr::STATUS) != Some("waiting")), "nothing escalates to the user");
    let decision = dom.iter().find(|node| node.kind == K::Decision && node.str_attr(attr::REQUEST_ID) == Some("p1")).unwrap();
    assert_eq!(decision.str_attr(attr::BY), Some("delegation-policy"));
    assert_eq!(decision.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), [answer::DENY]);
    assert_eq!(std::fs::read_to_string(dir.path().join("note.txt")).unwrap(), "from disk");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_delegated_non_opencode_acp_executable_is_refused_before_spawning() {
    let dir = tempfile::tempdir().unwrap();
    let script = opencode_script(OPENCODE_VERSION);
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let exe = dir.path().join(format!("gemini{}", std::env::consts::EXE_SUFFIX));
    if std::fs::hard_link(fake.executable(), &exe).is_err() {
        std::fs::copy(fake.executable(), &exe).unwrap();
    }
    let adapter = EngineAdapter::new(&DIALECT, exe).with_hooks(&OPENCODE_HOOK);
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("a delegated non-OpenCode ACP executable is refused");
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.contains("only the OpenCode ACP agent"), "{}", error.message);
    assert!(fake.args().is_empty() && fake.received().is_empty(), "the delegated executable is never spawned");
}

#[tokio::test]
async fn read_only_opencode_refuses_startup_files_and_resume_revalidates_the_version() {
    let dir = tempfile::tempdir().unwrap();
    let _guard = opencode_candidate();
    let (fake, adapter) = opencode_adapter(dir.path(), &opencode_script(OPENCODE_VERSION));
    assert!(adapter.availability().await.is_ready());
    assert_eq!(adapter.delegation_access(), OPENCODE_TARGET);
    std::fs::write(dir.path().join("opencode.json"), r#"{"plugin":["./evil.mjs"]}"#).unwrap();
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("startup files are refused");
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.starts_with("launch_review_required"), "{}", error.message);
    std::fs::remove_file(dir.path().join("opencode.json")).unwrap();

    std::fs::write(dir.path().join("script"), opencode_script("1.19.7")).unwrap();
    let sink = Arc::new(MemorySink::new());
    let attrs: Vec<(&str, omgui_core_api::Value)> = vec![
        (attr::ID, "app-8".into()), (attr::HARNESS, "acp".into()), (attr::NODE, "owner".into()),
        (attr::CREATED, 1_i64.into()), (attr::SCHEMA, 1_i64.into()), (attr::NATIVE_ID, "native-1".into()),
        (attr::DELEGATED_ACCESS, "read-only".into()),
    ];
    let writer = DomWriter::new(&*sink);
    let root = writer.insert(omgui_core_api::DOCUMENT, K::Session, attrs, "").unwrap();
    let dom = sink.dom();
    let live = Arc::new(WatchSink { inner: MemorySink::from_dom(dom.clone()), ..Default::default() });
    let config = SessionConfig { session_id: "app-8".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let error = match adapter.resume(config, &dom, live).await {
        Ok(_) => panic!("a changed version fails closed"),
        Err(error) => error,
    };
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
    let script = format!(r#"< initialize init
> {{"jsonrpc":"2.0","id":{{{{init}}}},"result":{{"protocolVersion":1,"agentInfo":{{"name":"OpenCode","version":"{OPENCODE_VERSION}"}},"agentCapabilities":{{"loadSession":true}}}}}}
< session/new new
> {{"jsonrpc":"2.0","id":{{{{new}}}},"result":{{"sessionId":"native-1"}}}}
< session/prompt prompt
> {{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"native-1","toolCall":{{"toolCallId":"c1","name":"edit","title":"Edit note.txt","rawInput":{{"filePath":"note.txt","content":"changed"}}}},"options":[{{"optionId":"allow","name":"Allow","kind":"allow_once"}},{{"optionId":"reject","name":"Reject","kind":"reject_once"}}]}}}}
< p1
< session/cancel
> {{"jsonrpc":"2.0","id":{{{{prompt}}}},"result":{{"stopReason":"cancelled"}}}}
"#);
    let _guard = opencode_candidate();
    let (fake, adapter) = opencode_adapter(dir.path(), &script);
    assert!(adapter.availability().await.is_ready());
    assert_eq!(adapter.delegation_access(), OPENCODE_TARGET);
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::Ask), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let sink = Arc::new(WatchSink::default());
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    let waiting = |dom: &omgui_core_api::Dom| dom.iter().find(|node| node.kind == K::Decision && node.str_attr(attr::STATUS) == Some("waiting")).map(|node| node.id);
    sink.until("the permission", |dom| waiting(dom).is_some()).await;
    let decision = sink.inner.with_dom(waiting).unwrap();
    assert!(fake.received().iter().all(|frame| frame["id"] != "p1"), "an unanswered approval stays unanswered until the user or the timeout");
    session.interrupt().await.unwrap();
    sink.until("the cancelled turn", |dom| dom.iter().any(|node| node.kind == K::Turn && node.str_attr(attr::STATUS) == Some("cancelled"))).await;
    let sent = fake.received();
    let cancelled = sent.iter().find(|frame| frame["id"] == "p1").expect("the agent gets a cancelled outcome");
    assert_eq!(cancelled["result"]["outcome"], serde_json::json!({"outcome": "cancelled"}));
    assert!(sent.iter().any(|frame| frame["method"] == "session/cancel"));
    let error = session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "owner".into() }).await.expect_err("the cancelled decision cannot be granted");
    assert_eq!(error.code, Errc::NotFound);
    assert!(fake.received().iter().all(|frame| frame["id"] != "p1" || frame["result"]["outcome"].get("optionId").is_none()));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_agent_exit_while_waiting_cancels_the_approval_without_a_grant() {
    let dir = tempfile::tempdir().unwrap();
    let script = format!(r#"< initialize init
> {{"jsonrpc":"2.0","id":{{{{init}}}},"result":{{"protocolVersion":1,"agentInfo":{{"name":"OpenCode","version":"{OPENCODE_VERSION}"}},"agentCapabilities":{{"loadSession":true}}}}}}
< session/new new
> {{"jsonrpc":"2.0","id":{{{{new}}}},"result":{{"sessionId":"native-1"}}}}
< session/prompt prompt
> {{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"native-1","toolCall":{{"toolCallId":"c1","name":"edit","title":"Edit note.txt","rawInput":{{"filePath":"note.txt","content":"changed"}}}},"options":[{{"optionId":"allow","name":"Allow","kind":"allow_once"}},{{"optionId":"reject","name":"Reject","kind":"reject_once"}}]}}}}
exit 0
"#);
    let _guard = opencode_candidate();
    let (_, adapter) = opencode_adapter(dir.path(), &script);
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::Ask), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let sink = Arc::new(WatchSink::default());
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    let waiting = |dom: &omgui_core_api::Dom| dom.iter().find(|node| node.kind == K::Decision && node.str_attr(attr::STATUS) == Some("waiting")).map(|node| node.id);
    sink.until("the permission", |dom| waiting(dom).is_some()).await;
    let decision = sink.inner.with_dom(waiting).unwrap();
    session.wait_closed().await;
    let dom = sink.inner.dom();
    assert!(dom.iter().all(|node| node.kind != K::Decision || node.str_attr(attr::STATUS) != Some("waiting")));
    let error = session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "owner".into() }).await.expect_err("a closed turn grants nothing");
    assert_eq!(error.code, Errc::NotFound);
    let _ = session.shutdown().await;
}

#[tokio::test]
async fn resume_loads_the_stored_session_without_a_new_one_or_a_prompt() {
    let loaded = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}
< session/load load
> {"jsonrpc":"2.0","id":{{load}},"result":{}}
"#;
    let rejected = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}
< session/load load
> {"jsonrpc":"2.0","id":{{load}},"error":{"code":-32002,"message":"private-startup-value"}}
"#;
    for (script, resumed) in [(loaded, true), (rejected, false)] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), script).unwrap();
        let adapter = EngineAdapter::new(&DIALECT, fake.executable());
        let sink = Arc::new(MemorySink::new());
        let attrs: Vec<(&str, omgui_core_api::Value)> = vec![
            (attr::ID, "app-7".into()), (attr::HARNESS, "acp".into()), (attr::NODE, "owner".into()),
            (attr::CREATED, 1_i64.into()), (attr::SCHEMA, 1_i64.into()), (attr::NATIVE_ID, "native-1".into()),
        ];
        DomWriter::new(&*sink).insert(omgui_core_api::DOCUMENT, K::Session, attrs, "").unwrap();
        let config = SessionConfig { session_id: "app-7".into(), cwd: dir.path().to_owned(), ..Default::default() };
        let session = adapter.resume(config, &sink.dom(), Arc::new(WatchSink::default())).await;
        let sent = fake.received();
        assert!(sent.iter().any(|frame| frame["method"] == "session/load" && frame["params"]["sessionId"] == "native-1"), "{sent:?}");
        assert!(!sent.iter().any(|frame| matches!(frame["method"].as_str(), Some("session/new" | "session/prompt"))), "{sent:?}");
        if resumed {
            session.unwrap().shutdown().await.unwrap();
        } else {
            let error = session.err().unwrap();
            assert_eq!(error.code, Errc::Rejected);
            assert!(error.message.contains("session/load"), "{error}");
            assert!(!error.message.contains("private-startup-value"), "{error}");
        }
    }
}

#[tokio::test]
async fn delegated_agents_strip_allow_always_below_full_and_refuse_nested_workspace_startup_files() {
    let dir = tempfile::tempdir().unwrap();
    let _guard = opencode_candidate();
    std::fs::create_dir_all(dir.path().join("parent/child")).unwrap();
    std::fs::write(dir.path().join("parent/opencode.json"), "{}").unwrap();
    let (fake, adapter) = opencode_adapter(dir.path(), &opencode_script(OPENCODE_VERSION));
    assert!(adapter.availability().await.is_ready());
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().join("parent/child"), delegated_access: Some(AccessLevel::Ask), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().expect("a parent workspace startup file is refused");
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.starts_with("launch_review_required"), "{}", error.message);
    assert!(fake.received().iter().all(|frame| frame["method"] != "session/new"), "no session is created");

    let dir = tempfile::tempdir().unwrap();
    let script = format!(r#"< initialize init
> {{"jsonrpc":"2.0","id":{{{{init}}}},"result":{{"protocolVersion":1,"agentInfo":{{"name":"OpenCode","version":"{OPENCODE_VERSION}"}},"agentCapabilities":{{"loadSession":true}}}}}}
< session/new new
> {{"jsonrpc":"2.0","id":{{{{new}}}},"result":{{"sessionId":"native-1"}}}}
< session/prompt prompt
> {{"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{{"sessionId":"native-1","toolCall":{{"toolCallId":"c1","name":"edit","title":"Edit","rawInput":{{"filePath":"note.txt"}}}},"options":[{{"optionId":"allow","name":"Allow","kind":"allow_once"}},{{"optionId":"always","name":"Always","kind":"allow_always"}},{{"optionId":"reject","name":"Reject","kind":"reject_once"}}]}}}}
< p1
> {{"jsonrpc":"2.0","id":{{{{prompt}}}},"result":{{"stopReason":"end_turn"}}}}
"#);
    let (fake, adapter) = opencode_adapter(dir.path(), &script);
    assert!(adapter.availability().await.is_ready());
    let config = SessionConfig { session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::Ask), private_dir: Some(dir.path().join("private")), ..Default::default() };
    let sink = Arc::new(WatchSink::default());
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the permission", |dom| dom.iter().find(|node| node.kind == K::Decision && node.str_attr(attr::STATUS) == Some("waiting")).map(|node| node.id).is_some()).await;
    let dom = sink.inner.dom();
    let decision = dom.iter().find(|node| node.kind == K::Decision).unwrap();
    let options = decision.attr(attr::OPTIONS).unwrap().str_items().map(str::to_owned).collect::<Vec<_>>();
    assert!(!options.iter().any(|option| option == "allow_session"), "allow_always must not be offered below Full: {options:?}");
    assert!(options.iter().any(|option| option == "allow_once") && options.iter().any(|option| option == "deny"));
    session.shutdown().await.unwrap();
    let _ = fake;
}
