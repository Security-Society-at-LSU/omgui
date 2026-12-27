use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_harness_api::{ModelSelection, ModelSwitch};
use omgui_harness::testing::acp::{END_TURN, NEW_SESSION, exchange, prompt, seed_session};
use omgui_core::MemorySink;
use omgui_core_api::{Dom, ElementKind as K, attr};
use omgui_acp::DIALECT;
use omgui_engine::{Dialect, EngineAdapter, Probe};
use omgui_harness::testing::{FakeProcess, WatchSink, allow_once, assert_startup_error, startup_failures, turn_done, waiting_decision};
use omgui_util_api::error::Errc;
use std::sync::Arc;
use std::path::Path;

const INIT: &str = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
"#;

async fn approve(dir: &Path, id: &str, text: &str, script: &str) -> (Dom, Vec<serde_json::Value>) {
    let fake = FakeProcess::install(dir, &format!("{INIT}{NEW_SESSION}< session/prompt prompt\n{script}{END_TURN}")).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    let (sink, session) = WatchSink::start(&adapter, fake.config(id)).await;
    session.send(prompt(text)).await.unwrap();
    let decision = sink.wait_map("the permission", waiting_decision).await;
    session.answer(decision, allow_once("owner")).await.unwrap();
    sink.until("the turn's end", turn_done).await;
    session.shutdown().await.unwrap();
    (sink.inner.dom(), fake.received())
}

#[tokio::test]
async fn a_turn_reads_a_file_waits_on_a_permission_and_ends() {
    let script = r#"> {"jsonrpc":"2.0","id":"r1","method":"fs/read_text_file","params":{"sessionId":"native-1","path":"note.txt"}}
< r1
> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","title":"Run ls"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Deny","kind":"reject_once"}]}}
< p1
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello"}}}}
"#;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "from disk").unwrap();
    let (dom, sent) = approve(dir.path(), "app-1", "Say hello", script).await;
    assert_eq!(dom.root().unwrap().str_attr(attr::NATIVE_ID), Some("native-1"));
    assert!(dom.iter().any(|n| n.kind == K::Message && n.text == "Hello"));
    let methods: Vec<_> = sent.iter().filter_map(|frame| frame["method"].as_str()).collect();
    assert_eq!(methods, ["initialize", "session/new", "session/prompt"]);
    assert_eq!((&sent[2]["params"]["sessionId"], &sent[2]["params"]["prompt"][0]["text"]), (&"native-1".into(), &"Say hello".into()));
    let reply = |id: &str| sent.iter().find(|frame| frame["id"] == id).unwrap_or_else(|| panic!("no answer to {id} in {sent:?}"));
    assert_eq!(reply("r1")["result"]["content"], "from disk");
    assert_eq!(reply("p1")["result"]["outcome"]["optionId"], "yes");
}

#[tokio::test]
async fn canonical_answer_matches_kind_before_option_id() {
    let script = r#"> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","title":"Run ls"},"options":[{"optionId":"allow_once","name":"Always","kind":"allow_always"},{"optionId":"once","name":"Once","kind":"allow_once"}]}}
< p1
"#;
    let dir = tempfile::tempdir().unwrap();
    let (_, sent) = approve(dir.path(), "app-2", "Run", script).await;
    let reply = sent.iter().find(|frame| frame["id"] == "p1").unwrap();
    assert_eq!(reply["result"]["outcome"]["optionId"], "once");
}

#[tokio::test]
async fn config_options_drive_model_and_effort() {
    let grouped = |model: &str, effort: &str| serde_json::json!([
        { "id": "engine", "name": "Model", "type": "select", "category": "model", "currentValue": model, "options": [
            { "group": "default", "name": "Default", "options": [{ "value": "quick", "name": "Quick" }] },
            { "group": "advanced", "name": "Advanced", "options": [{ "value": "smart", "name": "Smart" }] }
        ]},
        { "id": "reasoning", "name": "Reasoning", "type": "select", "category": "thought_level", "currentValue": effort,
          "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }] }
    ]).to_string();
    let replies = [grouped("smart", "low"), grouped("smart", "high"), grouped("quick", "low"), grouped("quick", "high")];
    let script = config_script(&grouped("quick", "low"), &replies) + r#"> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"config_option_update","configOptions":[{"id":"model","name":"Model","type":"select","currentValue":"smart","options":[{"value":"smart","name":"Smart"}]},{"id":"reasoning","name":"Reasoning","type":"select","category":"thought_level","currentValue":"high","options":[{"value":"high","name":"High"}]}]}}}
"#;
    let (session, case) = start_with("app-3", &script, Some("smart"), Some("high")).await;
    let session = session.unwrap();
    assert_eq!(case.caps.model_switch, ModelSwitch::PerTurn);
    assert!(case.caps.effort);
    let models = session.models().await.unwrap();
    assert_eq!(models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.provider.as_str())).collect::<Vec<_>>(), [("quick", "Quick", session.harness()), ("smart", "Smart", session.harness())]);
    assert!(models[0].efforts.is_empty());
    assert_eq!(models[1].efforts, ["low", "high"]);
    case.assert_settings("smart", "high");
    session.set_model(ModelSelection { model: "quick".into(), role: None }).await.unwrap();
    case.assert_settings("quick", "low");
    session.set_effort("high".into()).await.unwrap();
    case.sink.until("the config option update", |dom| dom.root().unwrap().str_attr(attr::MODEL) == Some("smart")).await;
    case.assert_settings("smart", "high");
    let models = session.models().await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "smart");
    assert_eq!(models[0].efforts, ["high"]);
    session.shutdown().await.unwrap();

    case.assert_params(&[("engine", "smart"), ("reasoning", "high"), ("engine", "quick"), ("reasoning", "high")]);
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
    let session = format!(r#"{{"sessionId":"native-1","configOptions":{created}}}"#);
    let mut script = INIT.to_owned() + &exchange("session/new", "new", session);
    for (n, reply) in replies.iter().enumerate() {
        let config = format!(r#"{{"configOptions":{reply}}}"#);
        script += &exchange("session/set_config_option", &format!("set{n}"), config);
    }
    script
}

struct ConfigCase {
    fake: FakeProcess,
    sink: Arc<WatchSink>,
    caps: omgui_harness_api::Capabilities,
}

impl ConfigCase {
    fn assert_settings(&self, model: &str, effort: &str) {
        self.sink.inner.with_dom(|dom| {
            let root = dom.root().unwrap();
            assert_eq!(root.str_attr(attr::MODEL), Some(model));
            assert_eq!(root.str_attr(attr::EFFORT), Some(effort));
        });
    }

    fn assert_params(&self, settings: &[(&str, &str)]) {
        let mut frames = self.fake.received().into_iter().filter(|f| f["method"] == "session/set_config_option");
        for (id, value) in settings {
            assert_eq!(frames.next().unwrap()["params"], serde_json::json!({ "sessionId": "native-1", "configId": id, "value": value }));
        }
        assert!(frames.next().is_none());
    }
}

async fn start_with(id: &str, script: &str, model: Option<&str>, effort: Option<&str>) -> (omgui_util_api::error::Result<Box<dyn HarnessSession>>, ConfigCase) {
    let fake = FakeProcess::scripted(script);
    let adapter = EngineAdapter::new(const { &Dialect { harness: "test-acp", probe: Probe::Handshake, ..DIALECT } }, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { model: model.map(Into::into), effort: effort.map(Into::into), ..fake.config(id) };
    let started = adapter.start(config, sink.clone()).await;
    (started, ConfigCase { fake, sink, caps: adapter.capabilities() })
}

#[tokio::test]
async fn human_friendly_names_resolve_to_option_values() {
    let script = config_script(&options("g-pro", "low"), &[options("g-flash", "low"), options("g-flash", "high"), options("g-pro", "high")]);
    let (session, case) = start_with("app-4", &script, Some("gemini-3.8-flash"), Some("HIGH")).await;
    let session = session.unwrap();
    case.assert_settings("g-flash", "high");
    session.set_model(ModelSelection { model: "Gemini 3.8 Pro".into(), role: None }).await.unwrap();
    case.sink.inner.with_dom(|dom| assert_eq!(dom.root().unwrap().str_attr(attr::MODEL), Some("g-pro")));
    session.shutdown().await.unwrap();
    case.assert_params(&[("engine", "g-flash"), ("reasoning", "high"), ("engine", "g-pro")]);
}

#[tokio::test]
async fn an_unknown_model_fails_the_start_and_lists_the_choices() {
    let (session, case) = start_with("app-4", &config_script(&options("g-pro", "low"), &[]), Some("gemini-9"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("doesn't offer model gemini-9"), "{error}");
    assert!(error.contains("g-flash (Gemini 3.8 Flash), g-pro (Gemini 3.8 Pro)"), "{error}");
    case.assert_params(&[]);
}

#[tokio::test]
async fn an_offered_model_list_switches_once_and_refuses_unknown_models() {
    let session = r#"{"sessionId":"native-1","models":{"currentModelId":"alpha","availableModels":[{"modelId":"alpha"},{"modelId":"beta"}]}}"#;
    let created = INIT.to_owned() + &exchange("session/new", "new", session.to_owned());
    let switches = |case: &ConfigCase| case.fake.received().into_iter().filter(|frame| frame["method"] == "session/set_model").map(|frame| frame["params"].clone()).collect::<Vec<_>>();

    let script = created.clone() + &exchange("session/set_model", "set", "{}".to_owned());
    let (session, case) = start_with("app-4", &script, Some("beta"), None).await;
    session.unwrap().shutdown().await.unwrap();
    case.sink.inner.with_dom(|dom| assert_eq!(dom.root().unwrap().str_attr(attr::MODEL), Some("beta")));
    assert_eq!(switches(&case), [serde_json::json!({ "sessionId": "native-1", "modelId": "beta" })]);

    let (session, case) = start_with("app-4", &created, Some("gamma"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("doesn't offer model gamma"), "{error}");
    assert!(switches(&case).is_empty());
}

#[tokio::test]
async fn an_unknown_effort_fails_the_start_and_lists_the_choices() {
    let (session, _case) = start_with("app-4", &config_script(&options("g-pro", "low"), &[]), None, Some("extreme")).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("doesn't offer effort extreme") && error.contains("low (Low), high (High)"), "{error}");
}

#[tokio::test]
async fn an_ambiguous_name_fails_the_start() {
    let models = select("engine", "model", "a", &[("a", "Gemini Flash"), ("b", "gemini-flash"), ("c", "Gemini Pro")]);
    let (session, _case) = start_with("app-4", &config_script(&format!("[{models}]"), &[]), Some("GEMINI flash"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("ambiguous") && error.contains("a (Gemini Flash)") && error.contains("b (gemini-flash)") && !error.contains("Gemini Pro"), "{error}");
}

#[tokio::test]
async fn a_reply_that_keeps_the_old_value_fails_the_start() {
    let script = config_script(&options("g-pro", "low"), &[options("g-pro", "low")]);
    let (session, case) = start_with("app-4", &script, Some("gemini-3.8-flash"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("didn't apply model gemini-3.8-flash"), "{error}");
    case.assert_params(&[("engine", "g-flash")]);
}

#[tokio::test]
async fn a_configured_model_without_a_model_option_fails_the_start() {
    let efforts = format!("[{}]", select("reasoning", "thought_level", "low", &[("low", "Low"), ("high", "High")]));
    let (session, _case) = start_with("app-4", &config_script(&efforts, &[]), Some("gemini-3.8-flash"), None).await;
    let error = session.err().expect("the start must fail");
    assert_eq!(error.code, omgui_util_api::error::Errc::Unsupported);
    assert!(error.message.contains("gemini-3.8-flash"), "{}", error.message);
}

#[tokio::test]
async fn a_configured_effort_without_an_effort_option_is_skipped() {
    let models = format!("[{}]", select("engine", "model", "g-flash", &[("g-flash", "Gemini 3.8 Flash")]));
    let (session, case) = start_with("app-4", &config_script(&models, &[]), Some("g-flash"), Some("high")).await;
    session.unwrap().shutdown().await.unwrap();
    case.assert_params(&[]);
}

#[tokio::test]
async fn http_mcp_servers_the_agent_cannot_take_are_left_out() {
    use omgui_account_api::{McpServerSpec, McpTransport};
    let fake = FakeProcess::scripted(&format!("{INIT}{NEW_SESSION}"));
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    let mcp_servers = vec![
        McpServerSpec { name: "surfaces".into(), transport: McpTransport::Http { url: "http://127.0.0.1:1/mcp".into(), headers: Default::default() } },
        McpServerSpec { name: "files".into(), transport: McpTransport::Stdio { command: "files-mcp".into(), args: Vec::new(), env: Default::default() } },
    ];
    let config = SessionConfig { mcp_servers, ..fake.config("app-4") };
    adapter.start(config, Arc::new(WatchSink::default())).await.unwrap().shutdown().await.unwrap();
    let sent = fake.received();
    let new = sent.iter().find(|frame| frame["method"] == "session/new").unwrap();
    let names: Vec<_> = new["params"]["mcpServers"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["files"]);
}

#[tokio::test]
async fn startup_errors_name_the_stage_and_hide_agent_output() {
    let rejected = INIT.to_owned() + r#"< session/new new
> {"jsonrpc":"2.0","id":{{new}},"error":{"code":-32603,"message":"private-startup-value"}}
"#;
    startup_failures::<WatchSink, _>("app-6", &[
        ("initialize", "stderr private-startup-value\nexit 3\n", Errc::Closed),
        ("session/new", &rejected, Errc::Rejected),
        ("spawn", "", Errc::NotFound),
    ], |cfg, fake, stage| {
        let exe = if stage == "spawn" { cfg.cwd.join("no-such-agent") } else { fake.executable().to_owned() };
        EngineAdapter::new(&DIALECT, exe)
    }).await;
}

#[tokio::test]
async fn resume_loads_the_stored_session_without_a_new_one_or_a_prompt() {
    for (response, resumed) in [
        (r#""result":{}"#, true),
        (r#""error":{"code":-32002,"message":"private-startup-value"}"#, false),
    ] {
        let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}
< session/load load
> {"jsonrpc":"2.0","id":{{load}},RESPONSE}
"#.replace("RESPONSE", response);
        let fake = FakeProcess::scripted(&script);
        let adapter = EngineAdapter::new(&DIALECT, fake.executable());
        let stored = MemorySink::new();
        seed_session(&stored, "app-7", "acp", false);
        let config = fake.config("app-7");
        let session = adapter.resume(config, &stored.dom(), Arc::new(WatchSink::default())).await;
        let sent = fake.received();
        assert!(sent.iter().any(|frame| frame["method"] == "session/load" && frame["params"]["sessionId"] == "native-1"), "{sent:?}");
        assert!(!sent.iter().any(|frame| matches!(frame["method"].as_str(), Some("session/new" | "session/prompt"))), "{sent:?}");
        if resumed {
            session.unwrap().shutdown().await.unwrap();
        } else {
            assert_startup_error(&session.err().unwrap(), Errc::Rejected, "session/load");
        }
    }
}
