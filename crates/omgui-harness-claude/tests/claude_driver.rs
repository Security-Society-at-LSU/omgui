use omgui_journal::editor_files::MessageAttachments;
use futures::FutureExt;
use omgui_harness_runtime::{Adapter, HarnessSession, McpApp, SessionConfig, VerifiedRewindCheckpoint};
use omgui_harness_api::{Answer, DeliveryError, Feature, ModelSelection, Prompt, RecoveredInput, RewindBinding, RewindOutcome, RewindReceipt, SessionEvent, SessionState};
use omgui_account_api::{McpServerSpec, McpTransport};
use omgui_base_api::delegation::AccessLevel;
use omgui_tools_api::{CallCtx, ToolOutput, ToolSpec};
use omgui_core_api::writer::DomWriter;
use omgui_core::MemorySink;
use omgui_core_api::{Dom, Draft, ElementKind, Node, NodeId, SessionMode, attr};
use omgui_core_api::answer;
use omgui_harness_claude::{ClaudeAdapter, HOST_SERVER};
use omgui_fs::testing::{fixture_dir, fixture_file, fixture_tree};
use omgui_harness::testing::{FakeProcess, WatchSink, pending, poll_until, allow_once, assert_startup_error, vote};
use omgui_util_api::error::{Errc, Error};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use Continuation::{Fork, Resume};

use omgui_harness::testing::FAKE_CLAUDE;

type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;

struct Files {
    dir: tempfile::TempDir,
}

impl Files {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }

    fn setup(env: &[(&str, &str)]) -> (Self, SessionConfig) {
        let files = Self::new();
        let config = files.config(env);
        (files, config)
    }

    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("args")).unwrap().lines().map(str::to_owned).collect()
    }

    fn native_launch(&self, native: &str, how: Continuation) -> Vec<String> {
        let args = self.args();
        assert!(args.contains(&format!("--resume={native}")), "{args:?}");
        assert_eq!(args.iter().any(|arg| arg == "--fork-session"), matches!(how, Fork), "{args:?}");
        args
    }

    async fn finish(&self, session: &dyn HarnessSession) -> Vec<Value> {
        session.shutdown().await.unwrap();
        self.stdin()
    }

    fn stdin(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.path().join("stdin")).unwrap_or_default();
        text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    async fn wait_for_request(&self, key: &str, value: &str) {
        poll_until(5, || self.stdin().iter().any(|frame| frame["request"][key] == value)).await;
    }

    async fn wait_for_interrupt(&self) {
        let log = self.dir.path().join("stdin");
        let received = || std::fs::read_to_string(&log).is_ok_and(|text| text.contains("\"subtype\":\"interrupt\""));
        tokio::time::timeout(Duration::from_secs(3), poll_until(10, received)).await.expect("the fixture received Stop");
    }

    fn resume_transcript(&self, native: &str) -> (SessionConfig, std::path::PathBuf) {
        let config = self.config(&[("CLAUDE_CONFIG_DIR", "fixture-config"), ("CLAUDE_CODE_RESUME_INTERRUPTED_TURN", "1")]);
        let dir = fixture_tree(self.dir.path().join("fixture-config/projects/another-project"));
        (config, dir.join(format!("{native}.jsonl")))
    }

    fn delegated(&self, level: AccessLevel) -> SessionConfig {
        SessionConfig {
            executable: None, private_dir: Some(self.dir.path().join("private")),
            delegated_access: Some(level), ..self.config(&[])
        }
    }

    fn config(&self, env: &[(&str, &str)]) -> SessionConfig {
        let mut config = SessionConfig {
            session_id: "app-1".into(),
            node: "node-1".into(),
            cwd: self.dir.path().to_owned(),
            model: Some("fake-model".into()),
            context: Some("Project digest: uses SQLite.".into()),
            disabled_tools: vec!["WebFetch".into()],
            mcp_servers: vec![McpServerSpec {
                name: "browser".into(),
                transport: McpTransport::Stdio { command: "browser-mcp".into(), args: vec!["--headless".into()], env: Default::default() },
            }],
            executable: Some(FAKE_CLAUDE.into()),
            ..SessionConfig::default()
        };
        config.env.extend(env.iter().map(|&(key, value)| (key.to_owned(), value.to_owned())));
        for (key, file) in [("ARGS_FILE", "args"), ("ENV_FILE", "env"), ("LOG_FILE", "stdin")] {
            config.env.insert(key.into(), config.cwd.join(file).display().to_string());
        }
        config
    }

    fn with_tools(&self, calls: Calls) -> SessionConfig {
        let mut config = self.config(&[]);
        config.host_tools = vec![ToolSpec {
            name: "project_search".into(),
            description: "Search project sessions".into(),
            input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            read_only: true,
            destructive: false,
            run: Arc::new(move |ctx: CallCtx, args: Value| {
                calls.lock().unwrap().push((ctx.session_id, "project_search".into(), args));
                async { Ok::<_, Error>(ToolOutput::text("3 hits in auth.rs")) }.boxed()
            }),
        }];
        config
    }
}

fn option<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2).find(|pair| pair[0] == flag).map(|pair| pair[1].as_str())
}

fn requests<'a>(frames: &'a [Value], subtype: &'a str) -> impl Iterator<Item = &'a Value> {
    frames.iter().filter(move |frame| frame["request"]["subtype"] == subtype)
}

fn private_request(frame: &Value) -> &Value {
    assert!(frame["request_id"].as_str().unwrap().starts_with("omgui_mcp_"));
    &frame["request"]
}

fn reply<'a>(frames: &'a [Value], id: &str) -> &'a Value {
    &frames.iter().find(|frame| frame["response"]["request_id"] == id).unwrap()["response"]["response"]
}

fn claude() -> ClaudeAdapter {
    ClaudeAdapter::with_executable(FAKE_CLAUDE)
}

async fn start_error(adapter: &ClaudeAdapter, config: SessionConfig) -> Error {
    adapter.start(config, Arc::<WatchSink>::default()).await.err().unwrap()
}

async fn start(config: SessionConfig) -> (Arc<WatchSink>, Box<dyn HarnessSession>) {
    WatchSink::start(&claude(), config).await
}

#[derive(Clone, Copy)]
enum Continuation { Fork, Resume }

impl Continuation {
    async fn open(self, adapter: &ClaudeAdapter, config: SessionConfig, dom: &Dom) -> (Arc<WatchSink>, Box<dyn HarnessSession>) {
        let sink = sink_from(dom);
        let session = match self {
            Fork => adapter.fork(config, dom, sink.clone()).await,
            Resume => adapter.resume(config, dom, sink.clone()).await,
        }.unwrap();
        (sink, session)
    }
}

async fn closed_snapshot(session: &dyn HarnessSession, sink: &WatchSink) -> Dom {
    session.shutdown().await.unwrap();
    sink.inner.dom()
}

async fn fixture(initial: &[&str]) -> (Files, Arc<WatchSink>, Box<dyn HarnessSession>) {
    let (files, sink, session) = configured(None, &[]).await;
    for text in initial {
        session.send(prompt(text)).await.unwrap();
    }
    (files, sink, session)
}

async fn configured(mode: Option<&str>, env: &[(&str, &str)]) -> (Files, Arc<WatchSink>, Box<dyn HarnessSession>) {
    let (files, mut config) = Files::setup(env);
    config.approval_mode = mode.map(str::to_owned);
    let (sink, session) = start(config).await;
    (files, sink, session)
}

async fn send_refused(session: &dyn HarnessSession, text: &str, code: Errc) {
    assert_eq!(session.send(prompt(text)).await.unwrap_err().code, code, "{text}");
}

async fn send_and_wait(session: &dyn HarnessSession, text: &str) {
    session.send(prompt(text)).await.unwrap();
    session.wait_idle().await.unwrap();
}

async fn answer_and_wait(session: &dyn HarnessSession, decision: NodeId, answer: Answer) {
    session.answer(decision, answer).await.unwrap();
    session.wait_idle().await.unwrap();
}

async fn selected_session(mode: &str, selection: &str) -> (Files, SessionConfig, Arc<WatchSink>, Box<dyn HarnessSession>) {
    let (files, mut config) = Files::setup(&[]);
    config.approval_mode = Some(mode.into());
    config.approval_selection = Some(selection.into());
    let (sink, session) = start(config.clone()).await;
    send_and_wait(&*session, "rollback fixture first").await;
    (files, config, sink, session)
}

async fn check_reopened_mode(config: SessionConfig, dom: &Dom, how: Continuation, expected: &str) {
    let (_, session) = how.open(&claude(), config, dom).await;
    assert_eq!(session.effective_approval_mode().as_deref(), Some(expected));
    session.shutdown().await.unwrap();
}

const NATIVE_MODE: &str = "x-claude-permission-mode";
const APP_TIMEOUT: Duration = Duration::from_secs(5);

async fn capture_app(session: &dyn HarnessSession) -> Arc<McpApp> {
    let mut apps = session.mcp_apps().unwrap();
    session.send(prompt("test mcp app")).await.unwrap();
    let app = tokio::time::timeout(APP_TIMEOUT, apps.wait_for(|apps| !apps.is_empty())).await.unwrap().unwrap()[0].clone();
    session.wait_idle().await.unwrap();
    app
}

fn model(id: &str) -> ModelSelection {
    ModelSelection { model: id.into(), role: None }
}

fn prompt(text: &str) -> Prompt {
    Prompt { text: text.into(), by: "alice".into(), ..Default::default() }
}

fn nodes(dom: &Dom, kind: ElementKind) -> impl Iterator<Item = &Node> {
    dom.iter().filter(move |node| node.kind == kind)
}

fn messages(dom: &Dom) -> Vec<&str> {
    nodes(dom, ElementKind::Message).map(|node| node.text.as_str()).collect()
}

fn warnings(dom: &Dom) -> Vec<&Node> {
    nodes(dom, ElementKind::Message).filter(|node| node.str_attr(attr::KIND) == Some("warning")).collect()
}

fn status_of(dom: &Dom, kind: ElementKind) -> Option<&str> {
    nodes(dom, kind).last()?.str_attr(attr::STATUS)
}

async fn request_approval(sink: &WatchSink, session: &dyn HarnessSession, text: &str, native: Option<&str>) -> NodeId {
    session.send(prompt(text)).await.unwrap();
    sink.wait_map(text, |dom| {
        let mut decisions = nodes(dom, ElementKind::Decision);
        let first = decisions.next()?;
        let waiting = decisions.last().unwrap_or(first).is_waiting_decision();
        (waiting && native.is_none_or(|mode| dom.root().unwrap().str_attr(NATIVE_MODE) == Some(mode))).then_some(first.id)
    }).await
}

fn check_modes(sink: &WatchSink, session: &dyn HarnessSession, native: &str, delegated: &str) {
    assert_root(sink, NATIVE_MODE, native);
    assert_eq!(session.delegation_approval_mode().as_deref(), Some(delegated));
}

fn assert_root(sink: &WatchSink, name: &str, expected: &str) {
    sink.inner.with_dom(|dom| assert_eq!(dom.root().unwrap().str_attr(name), Some(expected), "{name}"));
}

fn root_attr(sink: &WatchSink, name: &str) -> Option<String> {
    sink.inner.with_dom(|dom| dom.root().unwrap().str_attr(name).map(str::to_owned))
}

fn sink_from(dom: &Dom) -> Arc<WatchSink> {
    Arc::new(WatchSink { inner: MemorySink::from_dom(dom.clone()), ..WatchSink::default() })
}

#[tokio::test]
async fn claude_titles_travel_in_both_directions_without_adding_turns() {
    let (files, sink, session) = fixture(&[]).await;

    session.rename(" App title ".into()).await.unwrap();
    assert_root(&sink, attr::TITLE, "App title");
    session.send(prompt("/rename\tSlash title")).await.unwrap();
    assert_root(&sink, attr::TITLE, "Slash title");
    send_refused(&*session, "/rename ", Errc::Parse).await;
    assert_eq!(session.rename("Rejected title".into()).await.unwrap_err().code, Errc::Protocol);
    assert_root(&sink, attr::TITLE, "Slash title");
    assert!(sink.inner.with_dom(|dom| nodes(dom, ElementKind::Turn).next().is_none()));

    send_and_wait(&*session, "native title fixture").await;
    assert_root(&sink, attr::TITLE, "Claude title");
    let titles = ["App title", "Slash title", "Rejected title", "App title before native change", "App title during native round trip"];
    for &title in &titles[3..] {
        session.rename(title.into()).await.unwrap();
        assert_root(&sink, attr::TITLE, "Newer native title");
    }
    assert_eq!(sink.inner.with_dom(|dom| nodes(dom, ElementKind::Turn).count()), 1);

    let stdin = files.finish(&*session).await;
    let submitted: Vec<_> = requests(&stdin, "rename_session").map(|line| {
        assert_eq!(line["request"]["source"], "host");
        line["request"]["title"].as_str().unwrap()
    }).collect();
    assert_eq!(submitted, titles);
}

#[tokio::test]
async fn recovered_rename_requires_the_bound_destination_and_distinguishes_denial_from_timeout() {
    let (files, sink, session) = fixture(&[]).await;
    let recover = |title: &str| session.deliver_recovered(RecoveredInput::Prompt(prompt(&format!("/rename {title}"))));
    assert!(matches!(recover("Unconfirmed title").await, Err(DeliveryError::Rejected(_))));
    assert!(requests(&files.stdin(), "rename_session").next().is_none());
    send_and_wait(&*session, "native title fixture").await;
    assert!(matches!(recover("Rejected title").await, Err(DeliveryError::Rejected(error)) if error.message == "rename denied"));
    assert!(matches!(recover("Unsupported title").await, Err(DeliveryError::Rejected(error)) if error.code == Errc::Unsupported));
    recover("App title before native change").await.unwrap();
    assert_root(&sink, attr::TITLE, "Newer native title");
    recover("Nested title").await.unwrap();
    assert_root(&sink, attr::TITLE, "Nested title");

    let mut silent = recover("Silent title");
    pending(&mut silent, "rename returned before title request", files.wait_for_request("title", "Silent title")).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    assert!(matches!(silent.await, Err(DeliveryError::Uncertain(error)) if error.code == Errc::Timeout));
    tokio::time::resume();
    assert!(matches!(recover("Changed destination").await, Err(DeliveryError::Uncertain(_))));
    assert_root(&sink, attr::TITLE, "Nested title");
    send_refused(&*session, "too late", Errc::Closed).await;
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_turn_with_approval_and_a_host_tool_runs_end_to_end() {
    let files = Files::new();
    let calls = Calls::default();
    let mut config = files.with_tools(calls.clone());
    config.mcp_servers.push(McpServerSpec {
        name: HOST_SERVER.into(),
        transport: McpTransport::Http { url: "https://example.test/not-the-host-server".into(), headers: Default::default() },
    });
    let (sink, session) = start(config).await;

    let args = files.args();
    for (flag, value) in [
        ("--input-format", "stream-json"), ("--output-format", "stream-json"), ("--permission-prompt-tool", "stdio"),
        ("--model", "fake-model"), ("--append-system-prompt", "Project digest: uses SQLite."), ("--disallowedTools", "WebFetch"),
    ] {
        assert_eq!(option(&args, flag), Some(value), "{flag}");
    }
    let mcp: Value = serde_json::from_str(option(&args, "--mcp-config").unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"][HOST_SERVER]["type"], "sdk");
    assert!(mcp["mcpServers"].get("browser").is_none());

    let decision = request_approval(&sink, &*session, "please use the tool", None).await;
    assert_eq!(session.state(), SessionState::Waiting);
    assert_root(&sink, attr::NATIVE_ID, "cc-fake");
    answer_and_wait(&*session, decision, allow_once("alice")).await;

    let dom = sink.inner.dom();
    assert_eq!(status_of(&dom, ElementKind::Turn), Some("done"));
    assert_eq!(nodes(&dom, ElementKind::Call).next().unwrap().str_attr(attr::STATUS), Some("done"));
    assert_eq!(nodes(&dom, ElementKind::Result).next().unwrap().text, "file-a\nfile-b");
    assert_eq!(messages(&dom), ["please use the tool", "Listing.", "Done."]);
    assert_eq!(nodes(&dom, ElementKind::Usage).next().unwrap().int_attr(attr::OUTPUT_TOKENS), Some(7));
    assert_eq!(*calls.lock().unwrap(), [("app-1".to_owned(), "project_search".to_owned(), json!({"query": "auth"}))]);

    let stdin = files.finish(&*session).await;
    assert_eq!(session.state(), SessionState::Closed);
    let registration = private_request(requests(&stdin, "mcp_set_servers").next().unwrap());
    let servers = &registration["servers"];
    assert!(servers.get(HOST_SERVER).is_none(), "external registration preserves the app-owned SDK server");
    let register = &servers["browser"];
    assert_eq!((&register["command"], &register["args"][0]), (&json!("browser-mcp"), &json!("--headless")));
    let user = stdin.iter().find(|l| l["type"] == "user").unwrap();
    assert_eq!(user["message"]["content"], "please use the tool");
    assert_eq!(user["uuid"].as_str(), nodes(&dom, ElementKind::Turn).next().unwrap().str_attr(attr::ID));
    assert_eq!(reply(&stdin, "perm-1"), &json!({"behavior": "allow", "updatedInput": {"command": "ls"}}));
    let reply = &reply(&stdin, "mcp-1")["mcp_response"];
    assert_eq!((&reply["id"], &reply["result"]["content"][0]["text"], &reply["result"]["isError"]), (&json!(3), &json!("3 hits in auth.rs"), &json!(false)));
}

#[tokio::test]
async fn a_loa_server_is_registered_and_its_preapproved_tools_reach_the_launch_args() {
    let (files, mut config) = Files::setup(&[]);
    config.mcp_servers.push(McpServerSpec {
        name: "loa".into(),
        transport: McpTransport::Http {
            url: "http://127.0.0.1:9/loa".into(),
            headers: [("Authorization".to_owned(), "Bearer loa-token".to_owned())].into(),
        },
    });
    config.allowed_tools = vec!["mcp__loa__session_info".into(), "mcp__loa__delegate".into()];
    let (_, session) = start(config).await;

    let args = files.args();
    assert_eq!(option(&args, "--allowedTools"), Some("mcp__loa__session_info,mcp__loa__delegate"));
    assert_eq!(option(&args, "--disallowedTools"), Some("WebFetch"));
    let stdin = files.finish(&*session).await;
    let servers = &requests(&stdin, "mcp_set_servers").next().unwrap()["request"]["servers"];
    let loa = &servers["loa"];
    assert_eq!((loa["type"].as_str(), loa["url"].as_str()), (Some("http"), Some("http://127.0.0.1:9/loa")));
    assert_eq!(loa["headers"]["Authorization"], "Bearer loa-token");
}

#[tokio::test]
async fn mcp_sign_in_uses_private_control_frames_and_reconnects() {
    let (files, mut config) = Files::setup(&[]);
    let (events, mut notices) = tokio::sync::mpsc::unbounded_channel();
    config.session_events = Some(events);
    let adapter = claude();
    assert!(adapter.capabilities().has(Feature::McpAuth));
    let (sink, session) = WatchSink::start(&adapter, config).await;
    for _ in 0..2 {
        send_and_wait(&*session, "test mcp auth").await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), notices.recv()).await.unwrap(),
            Some(SessionEvent::McpAuthChanged),
        );
    }
    let status = session.mcp_auth_status().await.unwrap();
    assert_eq!(status.required, ["browser"]);
    assert!(status.connected.is_empty());
    assert_eq!(session.start_mcp_auth("other").await.err().unwrap().code, Errc::Rejected);

    let challenge = session.start_mcp_auth("browser").await.unwrap().unwrap();
    assert_eq!(challenge.url, "https://example.test/oauth?state=sample");
    assert!(challenge.callback_expected);
    let missing = session.finish_mcp_auth("browser", "http://localhost:1234/callback?state=sample").await.unwrap_err();
    assert_eq!(missing.code, Errc::Parse);
    let rejected = session.finish_mcp_auth("browser", "http://localhost:1234/callback?code=wrong-test-code&state=sample").await.unwrap_err();
    assert!(!rejected.message.contains("wrong-test-code"));
    let callback = "http://localhost:1234/callback?code=valid-test-code&state=sample";
    session.finish_mcp_auth("browser", callback).await.unwrap();
    session.reconnect_mcp("browser").await.unwrap();
    let status = session.mcp_auth_status().await.unwrap();
    assert!(status.required.is_empty());
    assert_eq!(status.connected, ["browser"]);
    let stdin = files.finish(&*session).await;

    let dom = sink.inner.dom();
    let warnings = warnings(&dom);
    assert_eq!(warnings.len(), 2);
    assert_ne!(warnings[0].parent, warnings[1].parent);
    assert!(warnings.iter().all(|m| m.text == "MCP server browser needs sign-in"));
    assert!(dom.iter().all(|node| !node.text.contains("test-code") && !node.text.contains("example.test")));

    let actions: Vec<_> = stdin.iter().filter_map(|line| line.get("request")).filter(|request| {
        matches!(request["subtype"].as_str(), Some("mcp_authenticate" | "mcp_oauth_callback_url" | "mcp_reconnect"))
    }).collect();
    assert_eq!(actions, [
        &json!({"subtype": "mcp_authenticate", "serverName": "browser", "liveReply": true}),
        &json!({"subtype": "mcp_oauth_callback_url", "serverName": "browser", "callbackUrl": "http://localhost:1234/callback?code=wrong-test-code&state=sample"}),
        &json!({"subtype": "mcp_oauth_callback_url", "serverName": "browser", "callbackUrl": callback}),
        &json!({"subtype": "mcp_reconnect", "serverName": "browser"}),
    ]);
}

#[tokio::test]
async fn interrupt_model_and_mode_go_through_control_requests() {
    let (files, sink, session) = fixture(&[]).await;
    let models = session.models().await.unwrap();
    let listed: Vec<(&str, &str, Vec<&str>)> = models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.efforts.iter().map(String::as_str).collect())).collect();
    assert_eq!(listed, [("default", "Default (recommended)", vec![]), ("haiku", "Haiku", vec!["low", "medium", "high"])]);
    assert!(models.iter().all(|m| m.provider == "anthropic"));

    session.send(prompt("hang please")).await.unwrap();
    sink.until("init", |dom| dom.root().unwrap().str_attr(attr::NATIVE_ID).is_some()).await;
    session.interrupt().await.unwrap();
    assert_eq!(session.state(), SessionState::Idle);
    sink.inner.with_dom(|dom| assert_eq!(status_of(dom, ElementKind::Turn), Some("cancelled")));

    session.set_model(model("other-model")).await.unwrap();
    assert!(session.set_model(model("bad-model")).await.is_err());
    assert_root(&sink, attr::MODEL, "other-model");
    session.set_mode(SessionMode::Plan).await.unwrap();
    assert_root(&sink, attr::MODE, "plan");
    let stdin = files.finish(&*session).await;
    let subtypes: Vec<&str> = stdin.iter().filter_map(|l| l["request"]["subtype"].as_str()).collect();
    assert_eq!(subtypes, ["initialize", "mcp_set_servers", "get_settings", "interrupt", "set_model", "get_settings", "set_model", "set_permission_mode"]);
    assert_eq!(requests(&stdin, "set_permission_mode").next().unwrap()["request"]["mode"], "plan");
}

#[tokio::test]
async fn stop_ack_waits_for_terminal_and_old_results_cannot_settle_the_next_prompt() {
    check_stop_order("hold stop result", "release-stop-result").await;
}

#[tokio::test]
async fn stop_result_waits_for_ack_before_accepting_the_next_prompt() {
    check_stop_order("hold stop ack", "release-stop-ack").await;
}

async fn next_after_stop(session: &dyn HarnessSession, sink: &WatchSink, previous: &str) {
    session.send(prompt("next after stop")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    sink.inner.with_dom(|dom| {
        let turns: Vec<_> = nodes(dom, ElementKind::Turn).collect();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].str_attr(attr::STATUS), Some(previous));
        assert_eq!(turns[1].str_attr(attr::STATUS), Some("done"));
        assert!(dom.descendants(turns[1].id).any(|node| node.text == "Next turn completed."));
    });
}

async fn check_stop_order(initial_prompt: &str, release: &str) {
    let (files, sink, session) = fixture(&[]).await;
    let session: Arc<dyn HarnessSession> = session.into();
    session.send(prompt(initial_prompt)).await.unwrap();
    let stopping = session.clone();
    let mut stopped = tokio::spawn(async move { stopping.interrupt().await });
    files.wait_for_interrupt().await;
    session.set_model(model("fixture-model")).await.unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut stopped).await.is_err());
    assert_eq!(session.state(), SessionState::Running);
    send_refused(&*session, "next after stop", Errc::Busy).await;

    session.set_model(model(release)).await.unwrap();
    stopped.await.unwrap().unwrap();
    assert_eq!(session.state(), SessionState::Idle);
    next_after_stop(&*session, &sink, "cancelled").await;
    assert_eq!(files.stdin().iter().filter(|line| line["message"]["content"] == "next after stop").count(), 1);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn stop_without_a_terminal_closes_the_cli_and_allows_resume() {
    let (files, sink, session) = fixture(&["hold stop result"]).await;
    let error = tokio::time::timeout(Duration::from_secs(8), session.interrupt()).await.unwrap().unwrap_err();
    assert_eq!(error.code, Errc::Timeout);
    assert!(error.message.contains("acknowledged the interrupt"));
    assert_eq!(session.state(), SessionState::Closed);
    send_refused(&*session, "next after stop", Errc::Closed).await;
    let dom = closed_snapshot(&*session, &sink).await;
    let (resumed_sink, resumed) = Resume.open(&claude(), files.config(&[]), &dom).await;
    next_after_stop(&*resumed, &resumed_sink, "error").await;
    resumed.shutdown().await.unwrap();
}

fn project_slug(config: &SessionConfig) -> String {
    config.cwd.to_string_lossy().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect()
}

fn write_transcript<'a>(path: &std::path::Path, rows: impl IntoIterator<Item = &'a Value>) -> String {
    let text = rows.into_iter().map(|row| format!("{row}\n")).collect::<String>();
    std::fs::write(path, &text).unwrap();
    text
}

fn rewind_binding(target: NodeId) -> RewindBinding {
    RewindBinding { session_id: "app-1".into(), operation_id: "rewind-fixture".into(), target }
}

async fn confirm_rewind(session: &dyn HarnessSession, sink: &Arc<WatchSink>, dom: &Dom, index: usize, user: &Node) {
    let binding = rewind_binding(user.id);
    let record = rewind_recorder(sink.clone());
    let outcome = session.rewind_in_place(&binding, dom, index, &user.text, &record).await;
    let RewindOutcome::Confirmed(receipt) = outcome else { panic!("expected a confirmed rewind, got {outcome:?}") };
    assert_eq!(receipt.binding, binding);
    assert_eq!(receipt.editor_text, user.text);
}

fn rewind_recorder(sink: Arc<WatchSink>) -> impl Fn(&RewindReceipt) -> Result<(), Error> {
    move |receipt| {
        let writer = DomWriter::new(&sink.inner);
        let node = sink.inner.with_dom(|dom| dom.root().unwrap().id);
        for (name, value) in &receipt.root_attrs {
            writer.commit(Draft::Set { node, name: name.clone(), value: value.as_deref().map(Into::into) })?;
        }
        Ok(())
    }
}

async fn rollback_fixture(env: &[(&str, &str)]) -> (Files, Arc<WatchSink>, Box<dyn HarnessSession>) {
    let (files, sink, session) = configured(None, env).await;
    for text in ["rollback fixture first", "rollback fixture second"] {
        send_and_wait(&*session, text).await;
    }
    (files, sink, session)
}

#[tokio::test]
async fn claude_rewind_pins_native_resume_and_resets_root_to_a_fresh_session() {
    let (files, sink, session) = rollback_fixture(&[]).await;
    let source = sink.inner.dom();
    let users: Vec<_> = source.iter().filter(|node| node.is_user_message()).collect();
    let second = rewind_binding(users[1].id);
    let record = rewind_recorder(sink.clone());
    let old = root_attr(&sink, attr::NATIVE_ID).unwrap();
    session.send(prompt("rollback fixture hang")).await.unwrap();
    assert!(matches!(session.rewind_in_place(&second, &sink.inner.dom(), 1, &users[1].text, &record).await,
        RewindOutcome::Unchanged(error) if error.code == Errc::Busy));
    session.interrupt().await.unwrap();

    assert!(matches!(session.rewind_in_place(&second, &source, 1, "wrong prompt", &record).await,
        RewindOutcome::Unchanged(error) if error.code == Errc::InvalidArgument));
    confirm_rewind(&*session, &sink, &sink.inner.dom(), 1, users[1]).await;
    assert_eq!(root_attr(&sink, attr::NATIVE_ID).as_deref(), Some(old.as_str()), "rollback keeps the current native session");
    assert!(files.stdin().iter().any(|line| line["request"] == json!({"subtype":"rewind_conversation","target_message_uuid":users[1].str_attr(attr::ID).unwrap()})));
    let dom = sink.inner.dom();
    session.shutdown().await.unwrap();
    let resumed = claude().resume(files.config(&[]), &dom, sink.clone()).await.unwrap();
    let args = files.native_launch(&old, Resume);
    assert!(args.iter().any(|arg| arg == "--resume-session-at=11111111-2222-4333-8444-555555555555"));

    let before_reset = (root_attr(&sink, attr::MODEL), root_attr(&sink, attr::MODE));
    confirm_rewind(&*resumed, &sink, &dom, 0, users[0]).await;
    assert_eq!((root_attr(&sink, attr::MODEL), root_attr(&sink, attr::MODE)), before_reset);
    assert_ne!(root_attr(&sink, attr::NATIVE_ID).as_deref(), Some(old.as_str()));
    assert_root(&sink, attr::NATIVE_ID, "99999999-2222-4333-8444-555555555555");
    assert_eq!(root_attr(&sink, "x-claude-rewind-reset").as_deref(), Some("true"));
    let dom = sink.inner.dom();
    resumed.shutdown().await.unwrap();
    let reset = claude().resume(files.config(&[]), &dom, sink.clone()).await.unwrap();
    let args = files.native_launch("99999999-2222-4333-8444-555555555555", Resume);
    assert!(!args.iter().any(|arg| arg.starts_with("--resume-session-at")));
    reset.shutdown().await.unwrap();
}

#[tokio::test]
async fn claude_rewound_to_the_start_answers_the_next_prompt_in_its_fresh_session() {
    let (files, sink, session) = rollback_fixture(&[]).await;
    let source = sink.inner.dom();
    let first = source.iter().find(|node| node.is_user_message()).unwrap();
    confirm_rewind(&*session, &sink, &source, 0, first).await;
    tokio::time::timeout(Duration::from_secs(10), send_and_wait(&*session, "rollback fixture again")).await
        .expect("the fresh session finishes its turn");
    assert_eq!(messages(&sink.inner.dom()).last(), Some(&"Said."));
    let sent = files.finish(&*session).await;
    assert_eq!(sent.iter().rfind(|frame| frame["type"] == "user").unwrap()["session_id"], "99999999-2222-4333-8444-555555555555");
}

#[tokio::test]
async fn claude_reports_usage_unless_tokenmunchers_already_routes_the_session() {
    const TEST: &str = "claude_reports_usage_unless_tokenmunchers_already_routes_the_session";
    const AGENT: &str = "OMGUI_CLAUDE_USAGE_TEST_AGENT";
    let Some(agent) = std::env::var_os(AGENT) else {
        let agent = tempfile::tempdir().unwrap();
        std::fs::create_dir(agent.path().join("tokenmunchers")).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(AGENT, agent.path()).env("PI_CODING_AGENT_DIR", agent.path())
            .output().unwrap();
        assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        let log = std::fs::read_to_string(agent.path().join("tokenmunchers/external-usage.jsonl")).unwrap();
        let reported: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let calls: Vec<_> = reported.iter().map(|line| (&line["id"], &line["input_tokens"], &line["output_tokens"])).collect();
        assert_eq!(calls, [(&json!("claude-code:direct"), &json!(11), &json!(7))]);
        return;
    };
    let log = std::path::PathBuf::from(agent).join("tokenmunchers/external-usage.jsonl");
    for (message, url) in [("routed", "http://127.0.0.1:1/_tm/anthropic"), ("direct", "http://127.0.0.1:1")] {
        let env = [("USAGE_MESSAGE", message), ("ANTHROPIC_BASE_URL", url), ("CLAUDE_CONFIG_DIR", "fixture-config")];
        let (_files, mut config) = Files::setup(&env);
        config.report_usage = true;
        let (_sink, session) = start(config).await;
        send_and_wait(&*session, "report usage").await;
        session.shutdown().await.unwrap();
    }
    let lines = || std::fs::read_to_string(&log).unwrap_or_default();
    tokio::time::timeout(Duration::from_secs(10), poll_until(10, || lines().ends_with('\n'))).await.expect("usage is reported");
}

#[tokio::test]
async fn claude_records_only_a_correlated_ack_and_keeps_projection_writes_after_the_receipt() {
    for outcome in ["declined", "wrong-target", "lost", "journal-failed"] {
        let (_files, sink, session) = rollback_fixture(&[("REWIND_ACK", outcome)]).await;
        let dom = sink.inner.dom();
        let selected = dom.iter().filter(|node| node.is_user_message()).nth(1).unwrap();
        let binding = rewind_binding(selected.id);
        let record_sink = sink.clone();
        let record = move |_: &RewindReceipt| {
            assert_eq!(outcome, "journal-failed", "wrote a receipt for an unconfirmed mutation");
            assert_eq!(root_attr(&record_sink, "x-claude-resume-at"), None);
            Err(omgui_util_api::error::err(Errc::Io, "journal unavailable"))
        };
        let result = session.rewind_in_place(&binding, &dom, 1, &selected.text, &record).await;
        match outcome {
            "declined" => assert!(matches!(result, RewindOutcome::Unchanged(error) if error.code == Errc::Rejected)),
            "wrong-target" => assert!(matches!(result, RewindOutcome::Unknown(error) if error.code == Errc::Protocol)),
            "lost" => assert!(matches!(result, RewindOutcome::Unknown(_))),
            _ => assert!(matches!(result, RewindOutcome::Unknown(error) if error.code == Errc::Io)),
        }
        assert_eq!(root_attr(&sink, "x-claude-resume-at"), None);
        session.shutdown().await.unwrap();
    }
}

async fn launch_recovery(checkpoint: &VerifiedRewindCheckpoint, prefix: &Dom, config: &SessionConfig)
    -> (Arc<WatchSink>, Box<dyn HarnessSession>)
{
    let sink = sink_from(prefix);
    let (drafts, launch) = checkpoint.prepare(config, prefix).unwrap().into_parts();
    for draft in drafts {
        DomWriter::new(&*sink).commit(draft).unwrap();
    }
    let session = launch(config.clone(), sink.inner.dom(), sink.clone()).await.unwrap();
    (sink, session)
}

#[tokio::test]
async fn unsent_claude_recovery_fork_reopens_at_the_bound_checkpoint_and_keeps_its_own_native_session() {
    let files = Files::new();
    let transcripts = fixture_dir(files.dir.path().join("transcripts"));
    let path = transcripts.display().to_string();
    let env = [("RECOVERY_TRANSCRIPTS", path.as_str())];
    let adapter = claude();
    let (sink, session) = WatchSink::start(&adapter, files.config(&env)).await;
    assert!(adapter.verify_rewind_checkpoint(&sink.inner.dom()).is_none());
    send_and_wait(&*session, "rollback fixture first").await;
    let prefix = sink.inner.dom();
    let checkpoint = adapter.verify_rewind_checkpoint(&prefix).expect("the completed turn has a native cutoff");
    send_and_wait(&*session, "rollback fixture second").await;
    session.shutdown().await.unwrap();
    let source = root_attr(&sink, attr::NATIVE_ID).unwrap();
    let source_transcript = std::fs::read_to_string(transcripts.join(&source)).unwrap();
    assert!(source_transcript.contains("rollback fixture second"));
    let source_seq = sink.inner.dom().seq();

    let fork_files = Files::new();
    let mut config = fork_files.config(&env);
    config.session_id = "recovery-app".into();
    assert!(checkpoint.prepare(&config, &sink.inner.dom()).is_err());
    let (forked_sink, forked) = launch_recovery(&checkpoint, &prefix, &config).await;
    let fork_args = fork_files.native_launch(&source, Fork);
    let destination = fork_args.iter().find_map(|arg| arg.strip_prefix("--session-id=")).unwrap();
    assert!(uuid::Uuid::parse_str(destination).is_ok());
    assert_ne!(destination, source);
    assert!(fork_args.iter().any(|arg| arg == "--resume-session-at=11111111-2222-4333-8444-555555555555"));
    assert_eq!(root_attr(&forked_sink, attr::NATIVE_ID), None);
    assert_eq!(forked_sink.inner.with_dom(|dom| nodes(dom, ElementKind::Turn).count()), 1);
    assert!(fork_files.finish(&*forked).await.iter().all(|frame| frame["type"] != "user"));
    assert!(!transcripts.join(destination).exists());

    let (reopened_sink, reopened) = Resume.open(&adapter, config.clone(), &forked_sink.inner.dom()).await;
    assert_eq!(fork_files.args(), fork_args);
    send_and_wait(&*reopened, "rollback fixture recovered draft").await;
    assert_eq!(reopened.state(), SessionState::Idle);
    assert_root(&reopened_sink, attr::NATIVE_ID, destination);
    assert_eq!(reopened_sink.inner.with_dom(|dom| nodes(dom, ElementKind::Turn).count()), 2);
    assert_eq!(fork_files.stdin().iter().find(|frame| frame["type"] == "user").unwrap()["session_id"], destination);
    reopened.shutdown().await.unwrap();

    let confirmed = adapter.resume(config.clone(), &reopened_sink.inner.dom(), reopened_sink.clone()).await.unwrap();
    let confirmed_args = fork_files.native_launch(destination, Resume);
    assert!(!confirmed_args.iter().any(|arg| arg.starts_with("--resume-session-at=")));
    send_and_wait(&*confirmed, "rollback fixture subsequent message").await;
    confirmed.shutdown().await.unwrap();
    let destination_transcript = std::fs::read_to_string(transcripts.join(destination)).unwrap();
    assert!(destination_transcript.contains("rollback fixture recovered draft"));
    assert!(destination_transcript.contains("rollback fixture subsequent message"));
    assert_eq!(std::fs::read_to_string(transcripts.join(&source)).unwrap(), source_transcript);
    assert_eq!(sink.inner.dom().seq(), source_seq);

    let pending = forked_sink.inner.dom();
    let error = adapter.resume(config, &pending, sink_from(&pending)).await.err().unwrap();
    assert_eq!(error.code, Errc::AlreadyExists, "a collision must end the launch without reusing either transcript");
    assert_eq!(fork_files.args(), fork_args);
    assert_eq!(std::fs::read_to_string(transcripts.join(destination)).unwrap(), destination_transcript);
    assert_eq!(std::fs::read_to_string(transcripts.join(&source)).unwrap(), source_transcript);
}

#[tokio::test]
async fn first_claude_recovery_fork_launch_requires_its_own_native_identity() {
    let (files, mut config) = Files::setup(&[]);
    let adapter = claude();
    config.env.insert("RECOVERY_TRANSCRIPTS".into(), files.dir.path().display().to_string());
    let (sink, session) = WatchSink::start(&adapter, config.clone()).await;
    send_and_wait(&*session, "rollback fixture first").await;
    let prefix = closed_snapshot(&*session, &sink).await;
    let source = root_attr(&sink, attr::NATIVE_ID).unwrap();

    config.env.insert("CLAUDE_TEST_NESTED_INIT".into(), "yes".into());
    for reports_source in [false, true] {
        if reports_source {
            config.env.insert("CLAUDE_TEST_RECOVERY_ALIAS".into(), "yes".into());
        }
        let checkpoint = adapter.verify_rewind_checkpoint(&prefix).unwrap();
        let (forked_sink, forked) = launch_recovery(&checkpoint, &prefix, &config).await;
        let args = files.args();
        let destination = args.iter().find_map(|arg| arg.strip_prefix("--session-id=")).unwrap();
        assert_ne!(destination, source);
        let early = forked.deliver_recovered(RecoveredInput::Prompt(prompt("/rename Too early"))).await;
        assert!(matches!(early, Err(DeliveryError::Rejected(_))));
        assert!(!files.stdin().iter().any(|frame| frame["request"]["title"] == "Too early"));
        let delivery = forked.deliver_recovered(RecoveredInput::Prompt(prompt("rollback fixture recovered draft"))).await;
        if reports_source { assert!(matches!(delivery, Err(DeliveryError::Uncertain(_)))); } else { delivery.unwrap(); }
        forked.wait_idle().await.unwrap();
        if reports_source {
            assert_eq!(forked.state(), SessionState::Closed);
            assert_eq!(root_attr(&forked_sink, attr::NATIVE_ID), None);
            forked_sink.inner.with_dom(|dom| assert_eq!(status_of(dom, ElementKind::Turn), Some("error")));
            send_refused(&*forked, "too late", Errc::Closed).await;
        } else {
            assert_eq!(forked.state(), SessionState::Idle);
            assert_root(&forked_sink, attr::NATIVE_ID, destination);
        }
        let sent = files.finish(&*forked).await.into_iter().rfind(|frame| frame["type"] == "user").unwrap();
        assert_eq!(sent["session_id"], destination);
    }
    assert!(!std::fs::read_to_string(files.dir.path().join(source)).unwrap().contains("recovered draft"));
}

#[tokio::test]
async fn claude_rewind_audits_only_retained_history_and_does_not_replay_an_interrupted_turn() {
    let (files, sink, session) = fixture(&[]).await;
    send_and_wait(&*session, "rollback fixture first").await;
    session.send(prompt("rollback fixture hang")).await.unwrap();
    session.interrupt().await.unwrap();
    send_and_wait(&*session, "rollback fixture target").await;
    let dom = sink.inner.dom();
    let turns: Vec<_> = nodes(&dom, ElementKind::Turn).collect();
    assert_eq!(turns[1].str_attr(attr::STATUS), Some("cancelled"));
    let interrupted = turns[1].str_attr(attr::ID).unwrap();
    let target = turns[2].str_attr(attr::ID).unwrap();
    session.shutdown().await.unwrap();

    let legacy = files.config(&[("STARTUP_KIND", "mcp-legacy")]);
    let resumed = claude().resume_for_rewind(legacy, &dom, sink.clone()).await.unwrap();
    let target_turn = turns[2].id;
    let selected = dom.children(target_turn).find(|node| node.is_user_message()).unwrap();
    confirm_rewind(&*resumed, &sink, &dom, 2, selected).await;
    resumed.shutdown().await.unwrap();
    DomWriter::new(&sink.inner).remove(target_turn).unwrap();
    let rewound = sink.inner.dom();

    let native = rewound.root().unwrap().str_attr(attr::NATIVE_ID).unwrap();
    let (config, path) = files.resume_transcript(native);
    let first = turns[0].str_attr(attr::ID).unwrap();
    let transcript = write_transcript(&path, &[
        json!({"type":"user", "uuid":first, "sessionId":native, "message":{"content":"first"}}),
        json!({"type":"user", "uuid":interrupted, "sessionId":native, "message":{"content":"interrupted"}}),
        json!({"type":"user", "uuid":"stop", "sessionId":native, "message":{"content":"[Request interrupted by user]"}}),
        json!({"type":"user", "uuid":target, "sessionId":native, "message":{"content":"discarded prompt"}}),
        json!({"type":"assistant", "uuid":"discarded", "sessionId":native, "message":{"content":"discarded reply"}}),
        json!({"type":"assistant", "uuid":"failed", "sessionId":native, "message":{"model":"<synthetic>", "content":[]}}),
    ]);
    let reopened = claude().resume(config, &rewound, sink.clone()).await.unwrap();
    assert!(files.args().iter().any(|arg| arg == &format!("--resume-session-at={interrupted}")));
    assert_eq!(std::fs::read_to_string(files.dir.path().join("env")).unwrap(), "user_resume\n\n");
    assert_eq!(reopened.state(), SessionState::Idle);
    sink.inner.with_dom(|dom| {
        let turns: Vec<_> = nodes(dom, ElementKind::Turn).collect();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].str_attr(attr::STATUS), Some("cancelled"));
        assert!(!nodes(dom, ElementKind::Ext).any(|node| node.str_attr(attr::TYPE) == Some("Resume")));
    });
    reopened.shutdown().await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), transcript);
}

#[tokio::test]
async fn crashes_and_missing_executables_fail_cleanly() {
    let (files, sink, session) = fixture(&[]).await;
    send_and_wait(&*session, "die now").await;
    assert_eq!(session.state(), SessionState::Closed);
    sink.inner.with_dom(|dom| assert_eq!(status_of(dom, ElementKind::Turn), Some("error")));
    send_refused(&*session, "again", Errc::Closed).await;

    let config = SessionConfig { executable: Some(files.dir.path().join("no-such-claude")), ..files.config(&[]) };
    assert_eq!(start_error(&claude(), config).await.code, Errc::NotFound);
}

#[tokio::test]
async fn startup_errors_are_specific_and_exclude_claude_output() {
    let rows = [
        ("root", Errc::PermissionDenied, "regular user"),
        ("exit", Errc::Closed, "23"),
        ("control-error", Errc::Rejected, "claude doctor"),
        #[cfg(unix)]
        ("signal", Errc::Closed, "signal"),
    ];
    for (kind, code, guidance) in rows {
        let (_files, config) = Files::setup(&[("STARTUP_KIND", kind)]);
        assert_startup_error(&start_error(&claude(), config).await, code, guidance);
    }

    let (files, sink, session) = fixture(&["hang please"]).await;
    sink.until("native session id", |dom| dom.root().unwrap().str_attr(attr::NATIVE_ID).is_some()).await;
    let dom = closed_snapshot(&*session, &sink).await;
    let config = files.config(&[("STARTUP_KIND", "missing")]);
    let error = claude().resume(config, &dom, sink.clone()).await.err().unwrap();
    assert_startup_error(&error, Errc::NotFound, "Claude conversation was not found");
}

#[tokio::test]
async fn resume_and_fork_pass_the_native_session_to_the_cli() {
    let files = Files::new();
    let (sink, session) = start(files.with_tools(Calls::default())).await;
    request_approval(&sink, &*session, "use the tool", None).await;
    let dom = closed_snapshot(&*session, &sink).await;
    let (resumed_sink, resumed) = Resume.open(&claude(), files.config(&[]), &dom).await;
    files.native_launch("cc-fake", Resume);
    for kind in [ElementKind::Turn, ElementKind::Decision] {
        resumed_sink.inner.with_dom(|dom| assert_eq!(status_of(dom, kind), Some("cancelled")));
    }
    assert_eq!(resumed.state(), SessionState::Idle);
    resumed.shutdown().await.unwrap();

    let (_, forked) = Fork.open(&claude(), files.config(&[]), &dom).await;
    let args = files.native_launch("cc-fake", Fork);
    assert!(args.iter().any(|a| a == "--resume-session-at=a-1b"), "{args:?}");
    forked.shutdown().await.unwrap();
}

#[tokio::test]
async fn ordinary_fork_reopens_before_its_first_native_receipt() {
    use omgui_bus::{JournalOptions, LocalOnly, Store};
    use omgui_bus_api::NodeKey;
    use omgui_session::library::Library;

    let (files, mut config) = Files::setup(&[]);
    let transcripts = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let library = Library::new(Store::new(store.path(), JournalOptions::default()).unwrap(), NodeKey([1; 32]), Arc::new(LocalOnly("local only")));
    let adapter = claude();
    config.env.insert("RECOVERY_TRANSCRIPTS".into(), transcripts.path().display().to_string());
    let source = library.create(&config.session_id).unwrap();
    let session = adapter.start(config.clone(), source.writer.clone()).await.unwrap();
    send_and_wait(&*session, "rollback fixture first").await;
    session.shutdown().await.unwrap();
    let original = source.writer.with_dom(Dom::clone);
    let native = original.root().unwrap().str_attr(attr::NATIVE_ID).unwrap();
    let transcript = std::fs::read(transcripts.path().join(native)).unwrap();

    let legacy = library.fork(&config.session_id, original.seq(), "legacy").unwrap();
    let before = legacy.writer.with_dom(Dom::clone);
    let error = adapter.resume(config.clone(), &before, legacy.writer.clone()).await.err().unwrap();
    assert_eq!(error.code, Errc::Conflict);
    let migrated = legacy.restore_fork_lineage(&adapter).unwrap();
    assert!(migrated.root().unwrap().str_attr(attr::NATIVE_ID).is_none());
    let branch_config = |id: &str| SessionConfig { session_id: id.into(), ..config.clone() };
    let legacy_session = adapter.resume(branch_config("legacy"), &migrated, legacy.writer.clone()).await.unwrap();
    assert!(files.args().iter().any(|arg| arg == "--fork-session"));
    legacy_session.shutdown().await.unwrap();

    let checkpoint = adapter.verify_rewind_checkpoint(&original).unwrap();
    let (recovery, _, _) = library.fork_rewind(&config.session_id, original.seq(), &branch_config("recovery"), &checkpoint, "draft").unwrap();
    let root = original.root().unwrap().id;
    let recovery_writer = DomWriter::new(&*recovery.writer);
    const OWNER: &str = "x-omgui-host-claude-fork-owner";
    const RECOVERY: &str = omgui_core_api::schema::native_attr::CLAUDE_FORK;
    recovery_writer.clear(root, OWNER).unwrap();
    let pending_recovery = recovery.restore_fork_lineage(&adapter).unwrap();
    let marker = pending_recovery.root().unwrap().attr(RECOVERY).unwrap();
    let destination = marker.as_list().unwrap()[2].as_str().unwrap();
    assert!(pending_recovery.root().unwrap().str_attr(attr::NATIVE_ID).is_none());
    recovery_writer.set(root, attr::NATIVE_ID, destination).unwrap();
    recovery_writer.clear(root, OWNER).unwrap();
    let confirmed_recovery = recovery.restore_fork_lineage(&adapter).unwrap();
    assert_eq!(confirmed_recovery.root().unwrap().attr(RECOVERY), Some(marker));
    assert_eq!(confirmed_recovery.root().unwrap().str_attr(attr::NATIVE_ID), Some(destination));

    let cloned = library.fork("recovery", confirmed_recovery.seq(), "legacy-child").unwrap();
    let copied = cloned.writer.with_dom(Dom::clone);
    assert_eq!(adapter.restore_fork_lineage(&copied, &|| Ok(None)).unwrap_err().code, Errc::Conflict);
    let child = cloned.restore_fork_lineage(&adapter).unwrap();
    assert!(child.root().unwrap().attr(RECOVERY).is_none());
    assert!(child.root().unwrap().str_attr(attr::NATIVE_ID).is_none());
    let launched = adapter.resume(branch_config("legacy-child"), &child, cloned.writer.clone()).await.unwrap();
    files.native_launch(destination, Fork);
    launched.shutdown().await.unwrap();

    let config = branch_config("branch");
    let fork = omgui_session::fork(&adapter, &library, &original, config.clone()).await.unwrap();
    let args = files.native_launch(native, Fork);
    fork.shutdown().await.unwrap();
    library.close("branch").unwrap();
    let branch = library.open("branch").unwrap();
    let pending = branch.writer.with_dom(Dom::clone);
    assert!(pending.root().unwrap().str_attr(attr::NATIVE_ID).is_none());
    let child = omgui_session::fork(&adapter, &library, &pending, branch_config("child")).await.unwrap();
    assert_eq!(files.args(), args);
    child.shutdown().await.unwrap();
    let reopened = adapter.resume(config.clone(), &pending, branch.writer.clone()).await.unwrap();
    assert_eq!(files.args(), args);
    send_and_wait(&*reopened, "rollback fixture branch").await;
    reopened.shutdown().await.unwrap();
    let confirmed = branch.writer.with_dom(Dom::clone);
    let destination = confirmed.root().unwrap().str_attr(attr::NATIVE_ID).unwrap();
    assert_ne!(destination, native);
    let resumed = adapter.resume(config, &confirmed, branch.writer.clone()).await.unwrap();
    files.native_launch(destination, Resume);
    resumed.shutdown().await.unwrap();
    assert_eq!(source.writer.with_dom(Dom::seq), original.seq());
    assert_eq!(std::fs::read(transcripts.path().join(native)).unwrap(), transcript);
}

#[tokio::test]
async fn gateway_version_requirement_names_the_endpoint_during_startup_and_turns() {
    let (files, config) = Files::setup(&[("CLAUDE_CONFIG_DIR", "claude-config"), ("ANTHROPIC_BASE_URL", "https://api.anthropic.com")]);
    let settings_dir = fixture_dir(files.dir.path().join("claude-config"));
    std::fs::write(
        settings_dir.join("settings.json"),
        r#"{"env":{"ANTHROPIC_BASE_URL":"https://example-user:secret@gateway.example.org:9443/api?key=hidden"}}"#,
    ).unwrap();

    let mut rejected = config.clone();
    rejected.env.insert("CLAUDE_TEST_REJECT_INIT".into(), "yes".into());
    let error = start_error(&claude(), rejected.clone()).await;
    assert_eq!(error.code, Errc::Protocol);

    let (sink, session) = start(config).await;
    send_and_wait(&*session, "reject version").await;
    let dom = sink.inner.dom();
    assert_eq!(status_of(&dom, ElementKind::Turn), Some("error"));
    let warnings = warnings(&dom);
    assert_eq!(warnings.len(), 1);
    for message in [&error.message, &warnings[0].text] {
        assert!(message.contains("gateway.example.org"));
        assert!(message.contains("2.1.320"));
        for hidden in ["secret", "example-user", "key=hidden", "claude update"] {
            assert!(!message.contains(hidden));
        }
    }
    session.shutdown().await.unwrap();

    std::fs::remove_file(settings_dir.join("settings.json")).unwrap();
    assert!(start_error(&claude(), rejected).await.message.contains("claude update"));
}

#[tokio::test]
async fn resume_audits_native_history_without_rewriting_it_or_replaying_a_failed_request() {
    const SESSION: &str = "11111111-2222-4333-8444-555555555555";
    let (files, sink, session) = fixture(&[]).await;
    request_approval(&sink, &*session, "use the tool", None).await;
    session.shutdown().await.unwrap();
    let root = sink.inner.with_dom(|dom| dom.root().unwrap().id);
    DomWriter::new(&sink.inner).set(root, attr::NATIVE_ID, SESSION).unwrap();
    let dom = sink.inner.dom();

    let (config, path) = files.resume_transcript(SESSION);
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir.parent().unwrap().join(project_slug(&config)).join(SESSION).join("subagents")).unwrap();
    let row = |kind, uuid, message: Value| json!({"type":kind,"uuid":uuid,"sessionId":SESSION,"message":message});
    let known = row("assistant", "a-1b", json!({"content": [{"type":"tool_use","id":"toolu_1"}]}));
    let external = row("user", "terminal", json!({"content": "A terminal prompt"}));
    let denial = row("user", "denial", json!({"content": [{
        "type":"tool_result", "is_error":true, "content":"The user doesn't want to proceed with this tool use."
    }]}));
    let stop = row("user", "stop", json!({"content": "[Request interrupted by user for tool use]"}));
    let synthetic = row("assistant", "failed", json!({"model":"<synthetic>", "content":[]}));

    for (rows, expected, cursor) in [
        (vec![&known, &denial, &stop], vec!["Claude resumed from a recorded interruption."], Some("a-1b")),
        (vec![&known, &external, &synthetic], vec![
            "Claude’s transcript contains messages this app did not receive before reconnecting.",
            "Claude recorded a failed reply in the previous request.",
        ], None),
        (vec![&external, &known], vec![], None),
    ] {
        let transcript = write_transcript(&path, rows);
        let (resumed_sink, resumed) = Resume.open(&claude(), config.clone(), &dom).await;
        let args = files.native_launch(SESSION, Resume);
        assert_eq!(args.iter().find_map(|arg| arg.strip_prefix("--resume-session-at=")), cursor);
        assert_eq!(std::fs::read_to_string(files.dir.path().join("env")).unwrap(), "user_resume\n\n");
        let notices = resumed_sink.inner.with_dom(|dom| nodes(dom, ElementKind::Ext)
            .filter(|node| node.str_attr(attr::TYPE) == Some("Resume"))
            .map(|node| node.text.clone()).collect::<Vec<_>>());
        assert_eq!(notices, expected);
        resumed.shutdown().await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), transcript);
    }
    let ambiguous = fixture_tree(dir.parent().unwrap().join("second-copy"));
    let interrupted = format!("{known}\n{stop}\n");
    for location in [&path, &ambiguous.join(format!("{SESSION}.jsonl"))] { std::fs::write(location, &interrupted).unwrap(); }
    let (resumed_sink, resumed) = Resume.open(&claude(), config, &dom).await;
    assert!(!resumed_sink.inner.dom().iter().any(|node| node.str_attr(attr::TYPE) == Some("Resume")));
    resumed.shutdown().await.unwrap();

}

#[tokio::test]
async fn explicit_claude_steer_leaves_the_current_tool_in_the_turn() {
    let (files, sink, session) = fixture(&["begin active steer fixture"]).await;
    sink.until("foreground agent", |dom| nodes(dom, ElementKind::Job).any(|node| node.str_attr(attr::STATUS) == Some("running"))).await;
    let turn = sink.inner.with_dom(|dom| nodes(dom, ElementKind::Turn).next().unwrap().id);
    tokio::time::timeout(Duration::from_secs(2), session.steer_with_delivery(turn, prompt("submit active steer fixture")))
        .await.unwrap().unwrap();
    sink.until("steered answer", |dom| status_of(dom, ElementKind::Turn) == Some("done")).await;
    let dom = sink.inner.dom();
    assert_eq!(nodes(&dom, ElementKind::Turn).count(), 1);
    assert!(dom.children(turn).any(|node| node.is_user_message() && node.text == "submit active steer fixture"
        && node.str_attr(attr::STATUS) == Some("done")));
    assert!(dom.children(turn).any(|node| node.text == "Steered after the tool."));
    let input = files.stdin();
    let steer = input.iter().find(|frame| frame["message"]["content"] == "submit active steer fixture").unwrap();
    assert_eq!(steer["priority"], "next");
    assert!(!input.iter().any(|frame| matches!(frame["request"]["subtype"].as_str(), Some("background_tasks" | "interrupt"))));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn claude_steer_detaches_only_the_foreground_agent_and_survives_the_previous_result() {
    let (files, sink, session) = fixture(&["start steer fixture"]).await;
    sink.until("foreground tasks", |dom| nodes(dom, ElementKind::Job).count() == 2).await;
    assert_eq!(session.state(), SessionState::Running);
    let steer_text = "queue steer fixture [Image #1]";
    let image = fixture_file(files.dir.path().join("steer.png"), b"\x89PNG\r\n\x1a\nsteer");
    let mut input = prompt(steer_text);
    input.attachments.push(omgui_harness_api::Attachment { path: image.clone(), mime: Some("image/png".into()) });
    input.editor_files.images.insert(1, image.clone());
    session.send(input).await.unwrap();
    sink.until("second command settled", |dom| nodes(dom, ElementKind::Turn).count() == 2 && status_of(dom, ElementKind::Turn) == Some("done")).await;
    let dom = sink.inner.dom();
    let turns: Vec<_> = nodes(&dom, ElementKind::Turn).collect();
    let steer = nodes(&dom, ElementKind::Message).find(|message| message.text == steer_text).unwrap();
    assert_eq!(steer.str_attr(attr::STATUS), Some("done"));
    assert!(dom.children(turns[1].id).any(|node| node.id == steer.id));
    let editor = omgui_harness_api::DraftAttachments::from_message(steer).unwrap();
    assert_eq!(editor.images.get(&1), Some(&image));
    assert!(dom.children(turns[1].id).any(|node| node.text == "Steer answered."));
    assert_eq!(turns.len(), 2);

    let agent = nodes(&dom, ElementKind::Job).find(|job| job.str_attr(attr::TITLE) == Some("Read fixture")).unwrap();
    assert_eq!(agent.str_attr(attr::STATUS), Some("running"));
    assert!(session.cancel_subagent("foreground-agent").await.unwrap());
    assert!(!session.cancel_subagent("foreground-agent").await.unwrap());
    let settled = sink.inner.dom();
    let jobs: Vec<_> = nodes(&settled, ElementKind::Job).collect();
    assert_eq!(jobs.len(), 2);
    assert_eq!(settled.get(agent.id).unwrap().str_attr(attr::STATUS), Some("cancelled"));
    assert_eq!(jobs.iter().find(|job| job.str_attr(attr::ID) == Some("foreground-shell")).unwrap().str_attr(attr::STATUS), Some("running"));
    let frames = files.finish(&*session).await;
    assert!(requests(&frames, "interrupt").next().is_none());
    let detaches: Vec<_> = frames.iter().enumerate().filter(|(_, frame)| frame["request"]["subtype"] == "background_tasks").collect();
    assert_eq!(detaches.len(), 1);
    assert_eq!(detaches[0].1["request"]["tool_use_id"], "toolu_foreground");
    let (at, steer) = frames.iter().enumerate().find(|(_, frame)| frame["message"]["content"][0]["text"] == steer_text).unwrap();
    assert!(detaches[0].0 < at);
    assert_eq!(steer["priority"], "next");
}

async fn draining_queue(wait_for: &str) -> (Files, Arc<WatchSink>, Box<dyn HarnessSession>) {
    let (files, sink, session) = fixture(&["open queue boundary", "hold queued command"]).await;
    sink.until(wait_for, |dom| status_of(dom, ElementKind::Turn) == Some("done")).await;
    (files, sink, session)
}

#[tokio::test]
async fn result_before_queue_ack_preserves_the_next_command_and_concurrent_sends() {
    let (files, sink, session) = draining_queue("old result arrived before the queue started").await;
    let recovered = session.deliver_recovered(RecoveredInput::Prompt(prompt("recovered"))).await;
    assert!(matches!(recovered, Err(DeliveryError::Rejected(error)) if error.code == Errc::Busy));
    let (first, second) = tokio::join!(session.send(prompt("send during drain one")), session.send(prompt("send during drain two")));
    first.unwrap();
    second.unwrap();
    sink.until("all four native commands finished", |dom| {
        nodes(dom, ElementKind::Turn).map(|turn| turn.str_attr(attr::STATUS)).eq([Some("done"); 4])
    }).await;

    let dom = sink.inner.dom();
    let frames = files.stdin();
    let inputs: Vec<_> = frames.iter().filter(|frame| frame["type"] == "user").collect();
    assert_eq!(inputs.len(), 4);
    for (index, (turn, frame)) in nodes(&dom, ElementKind::Turn).zip(inputs).enumerate() {
        let users: Vec<_> = dom.children(turn.id).filter(|node| node.is_user_message()).collect();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].text, frame["message"]["content"].as_str().unwrap());
        assert_eq!(users[0].str_attr(attr::ID), frame["uuid"].as_str());
        assert_eq!(turn.str_attr(attr::ID), frame["uuid"].as_str());
        assert_eq!(frame["priority"].as_str(), (index > 0).then_some("next"));
    }
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn stop_during_silent_queue_drain_closes_the_child_with_delivery_unconfirmed() {
    let (_files, sink, session) = draining_queue("parent completed").await;
    assert_eq!(session.state(), SessionState::Running);
    session.interrupt().await.unwrap();
    assert_eq!(session.state(), SessionState::Closed);
    let dom = sink.inner.dom();
    let queued = dom.iter().find(|node| node.is_user_message() && node.text == "hold queued command").unwrap();
    assert_eq!(queued.str_attr(attr::STATUS), Some("error"));
    assert!(matches!(session.deliver_recovered(RecoveredInput::Prompt(prompt("retry"))).await, Err(DeliveryError::Rejected(_))));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_resumed_agent_ignores_delayed_terminals_and_confirms_its_own_completion_or_stop() {
    let (_files, sink, session) = fixture(&[]).await;
    send_and_wait(&*session, "resume agent fixture").await;
    let statuses = || sink.inner.with_dom(|dom| nodes(dom, ElementKind::Job)
        .filter(|job| job.str_attr(attr::ID) == Some("agent-other"))
        .map(|job| job.str_attr(attr::STATUS).unwrap().to_owned()).collect::<Vec<_>>());
    assert_eq!(statuses(), ["done", "error", "running"]);
    assert!(session.cancel_subagent("agent-other").await.unwrap());
    assert_eq!(statuses(), ["done", "error", "cancelled"]);
    let dom = sink.inner.dom();
    let texts: Vec<_> = nodes(&dom, ElementKind::Job).filter(|job| job.str_attr(attr::ID) == Some("agent-other"))
        .map(|job| job.text.as_str()).collect();
    assert_eq!(texts, ["", "retry failed", ""]);
    assert!(!session.cancel_subagent("agent-other").await.unwrap());
    session.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn shell_tail_streams_live_text_and_drains_the_last_line() {
    use std::os::unix::fs::MetadataExt;

    let (files, mut config) = Files::setup(&[]);
    let temp = files.dir.path().join("native-temp");
    let uid = files.dir.path().metadata().unwrap().uid();
    let tasks = fixture_tree(temp.join(format!("claude-{uid}")).join("native-project-slug").join("11111111-2222-4333-8444-555555555555").join("tasks"));
    let output = fixture_file(tasks.join("shell-live.output"), "first line\n");
    config.env.insert("CLAUDE_CODE_TMPDIR".into(), temp.to_string_lossy().into_owned());
    config.env.insert("SHELL_TASK_OUTPUT".into(), output.to_string_lossy().into_owned());
    let (sink, session) = start(config).await;
    session.send(prompt("start shell fixture")).await.unwrap();
    sink.until("live shell output", |dom| nodes(dom, ElementKind::Job).any(|node| node.text == "first line\n")).await;
    session.wait_idle().await.unwrap();
    session.send(prompt("finish shell fixture")).await.unwrap();
    sink.until("final shell output", |dom| nodes(dom, ElementKind::Job).any(|node| {
        node.str_attr(attr::STATUS) == Some("done") && node.text.contains("last line\nCommand finished")
    })).await;
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn workflow_members_open_read_only_transcripts_and_coordinator_stop_is_confirmed() {
    let (files, config) = Files::setup(&[("CLAUDE_CONFIG_DIR", "claude-config")]);
    let subagents = config.cwd.join("claude-config/projects/hashed-project/11111111-2222-4333-8444-555555555555/subagents");
    let canonical_project = fixture_tree(config.cwd.join("claude-config/projects").join(project_slug(&config)));
    std::fs::write(canonical_project.join("11111111-2222-4333-8444-555555555555.jsonl"), "").unwrap();
    let members = fixture_tree(subagents.join("workflows").join("run-demo"));
    let fixture = include_str!("../../omgui-harness/fixtures/claude/native/11111111-2222-4333-8444-555555555555/subagents/agent-sub-7.jsonl");
    std::fs::write(members.join("agent-agent_read.jsonl"), fixture).unwrap();
    std::fs::write(subagents.join("agent-record.meta.json"), r#"{"toolUseId":"other-tool"}"#).unwrap();
    std::fs::write(subagents.join("agent-record.jsonl"), fixture).unwrap();

    assert!(claude().capabilities().has(Feature::SubagentTranscripts));
    assert!(!claude().capabilities().has(Feature::SubagentMessages));
    let (sink, session) = start(config.clone()).await;
    send_and_wait(&*session, "test workflow").await;
    let check_job = |id: &str, expected: &str| sink.inner.with_dom(|dom| {
        let job = nodes(dom, ElementKind::Job).find(|job| job.str_attr(attr::ID) == Some(id)).unwrap();
        assert_eq!(job.str_attr(attr::STATUS), Some(expected), "{id}");
    });
    check_job("wf-demo#1", "running");
    check_job("wf-demo#2", "done");
    let parent = sink.inner.dom();
    assert_eq!(nodes(&parent, ElementKind::Job).filter(|n| n.bool_attr(attr::CANCELLABLE) == Some(false)).count(), 2);
    let read = session.subagent_transcript("wf-demo#1").await.unwrap();
    assert!(!read.addressable);
    assert!(!messages(&read.dom).is_empty());
    assert_ne!(read.dom.root().unwrap().str_attr(attr::TITLE), Some("Review: Reader"));
    let preview = session.subagent_transcript("wf-demo#2").await.unwrap();
    assert_eq!(preview.dom.root().unwrap().str_attr(attr::TITLE), Some("Review: Writer"));
    assert_eq!(messages(&preview.dom), ["Summarize findings", "Summary ready"]);
    assert!(!session.subagent_transcript("agent-other").await.unwrap().addressable);
    assert_eq!(session.message_subagent("agent-other", "hello".into()).await.unwrap_err().code, Errc::Unsupported);
    assert!(!session.cancel_subagent("wf-demo#1").await.unwrap());
    assert!(session.cancel_subagent("wf-demo").await.unwrap());
    check_job("wf-demo#1", "cancelled");
    check_job("wf-demo#2", "done");
    check_job("agent-other", "running");
    assert!(session.cancel_subagent("agent-other").await.unwrap());
    let frames = files.finish(&*session).await;
    let stops = requests(&frames, "stop_task").map(|frame| frame["request"]["task_id"].as_str().unwrap());
    assert!(stops.eq(["wf-demo", "agent-other"]));

    let (_, reopened) = Resume.open(&claude(), config, &sink.inner.dom()).await;
    assert!(!reopened.subagent_transcript("agent-other").await.unwrap().addressable);
    assert!(!reopened.cancel_subagent("agent-other").await.unwrap());
    let member = reopened.subagent_transcript("wf-demo#1").await.unwrap();
    assert_eq!(messages(&member.dom), messages(&read.dom));
    let preview = reopened.subagent_transcript("wf-demo#2").await.unwrap();
    assert_eq!(messages(&preview.dom), ["Summarize findings", "Summary ready"]);
    assert!(!member.addressable && !preview.addressable);
    std::fs::create_dir_all(files.dir.path().join("claude-config/projects/another-copy/11111111-2222-4333-8444-555555555555/subagents")).unwrap();
    assert_eq!(reopened.subagent_transcript("agent-other").await.err().unwrap().code, Errc::NotFound);
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn effort_and_fast_mode_update_on_the_same_claude_process() {
    use omgui_harness_api::SessionOption;

    assert!(claude().capabilities().has(Feature::FastMode));
    assert!(!claude().capabilities().has(Feature::SessionOptions));
    let (files, sink, session) = fixture(&[]).await;
    session.set_mode(SessionMode::Plan).await.unwrap();
    session.rename("App title before native change".into()).await.unwrap();
    session.set_effort("medium".into()).await.unwrap();
    assert_root(&sink, attr::EFFORT, "medium");
    assert_eq!(session.set_effort("not-an-effort".into()).await.unwrap_err().code, Errc::InvalidArgument);
    assert!(session.set_effort("xhigh".into()).await.is_err());
    assert_root(&sink, attr::EFFORT, "medium");
    for enabled in [true, false] {
        session.set_option(SessionOption::Fast(enabled)).await.unwrap();
    }
    assert_root(&sink, attr::TITLE, "Newer native title");
    assert_root(&sink, NATIVE_MODE, "plan");
    assert_eq!(session.set_option(SessionOption::Slow(true)).await.unwrap_err().code, Errc::Unsupported);
    assert_eq!(session.state(), SessionState::Idle);
    let frames = files.finish(&*session).await;
    assert_eq!(requests(&frames, "initialize").count(), 1);
    let flags: Vec<_> = requests(&frames, "apply_flag_settings").map(|frame| frame["request"]["settings"].clone()).collect();
    assert_eq!(flags, [json!({"effortLevel": "medium"}), json!({"effortLevel": "xhigh"}), json!({"fastMode": true}), json!({"fastMode": false})]);
    assert!(sink.inner.with_dom(|dom| nodes(dom, ElementKind::Turn).next().is_none()));
}

#[tokio::test]
async fn native_effort_tracks_the_model_and_remains_inherited_after_reopening() {
    let (files, mut config) = Files::setup(&[("FAKE_NATIVE_EFFORT", "medium")]);
    let (sink, session) = start(config.clone()).await;
    assert_root(&sink, attr::EFFORT, "medium");
    session.set_model(model("low-effort")).await.unwrap();
    assert_root(&sink, attr::EFFORT, "low");
    session.shutdown().await.unwrap();

    config.model = None;
    config.env.insert("FAKE_NATIVE_EFFORT".into(), "high".into());
    let (sink, reopened) = Resume.open(&claude(), config, &sink.inner.dom()).await;
    assert!(!files.args().iter().any(|arg| arg == "--effort"));
    assert_root(&sink, attr::EFFORT, "high");
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn acknowledged_effort_survives_reopening_before_the_first_turn() {
    let (files, config) = Files::setup(&[]);
    let (sink, session) = start(config.clone()).await;
    session.set_effort("high".into()).await.unwrap();
    assert_root(&sink, attr::EFFORT, "medium");
    session.set_model(model("no-effort")).await.unwrap();
    assert_eq!(root_attr(&sink, attr::EFFORT), None);
    let dom = closed_snapshot(&*session, &sink).await;

    for (model, effort, launched, applied, legacy) in [
        (None, None, Some("high"), Some("high"), false),
        (None, None, Some("high"), None, true),
        (Some("fake-model"), Some("low"), Some("low"), Some("low"), false),
        (Some("different-model"), None, None, None, false),
    ] {
        let mut config = config.clone();
        config.model = model.map(str::to_owned);
        config.effort = effort.map(str::to_owned);
        if legacy { config.env.insert("FAKE_CLAUDE_LEGACY_SETTINGS".into(), "yes".into()); }
        config.approval_mode = Some("acceptEdits".into());
        let (sink, reopened) = Resume.open(&claude(), config, &dom).await;
        assert_eq!(option(&files.args(), "--effort"), launched);
        assert_eq!(root_attr(&sink, attr::EFFORT).as_deref(), applied);
        reopened.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn permission_modes_follow_claude_startup_and_runtime_policy() {
    for mode in ["default", "plan", "dontAsk", "acceptEdits", "bypassPermissions", "auto"] {
        let (files, sink, session) = configured(Some(mode), &[]).await;
        check_modes(&sink, &*session, mode, mode);
        assert_eq!(option(&files.args(), "--permission-mode"), Some(mode));
        session.shutdown().await.unwrap();
    }

    for (source, scope) in [
        ("policySettings", "Managed Claude settings"),
        ("userSettings", "Your Claude settings"),
        ("projectSettings", "This project's Claude settings"),
    ] {
        let (files, sink, session) = configured(Some("auto"), &[("FAKE_CLAUDE_POLICY_SOURCE", source)]).await;
        check_modes(&sink, &*session, "default", "default");
        let frames = files.stdin();
        private_request(requests(&frames, "get_settings").next().unwrap());
        sink.inner.with_dom(|dom| assert!(nodes(dom, ElementKind::Ext).any(|node| node.text.contains(scope))));
        session.shutdown().await.unwrap();
    }

    let (files, mut config) = Files::setup(&[("FAKE_CLAUDE_POLICY_SOURCE", "policySettings")]);
    config.approval_mode = Some("bypassPermissions".into());
    config.mode = Some(SessionMode::Plan);
    let (sink, session) = start(config).await;
    check_modes(&sink, &*session, "plan", "plan");
    assert!(files.args().contains(&"--allow-dangerously-skip-permissions".to_owned()));
    session.set_mode(SessionMode::Normal).await.unwrap();
    check_modes(&sink, &*session, "default", "default");
    let stdin = files.stdin();
    let modes = requests(&stdin, "set_permission_mode").filter_map(|frame| frame["request"]["mode"].as_str());
    assert!(modes.eq(["bypassPermissions", "default"]));
    sink.inner.with_dom(|dom| assert!(nodes(dom, ElementKind::Ext).any(|node| node.text.contains("Managed Claude settings"))));
    session.shutdown().await.unwrap();
}

async fn check_report(choice: Option<&str>, init: &str, update: &str, expected: Option<&str>, managed: bool) {
    let env = [("FAKE_CLAUDE_POLICY_SOURCE", "policySettings"), ("FAKE_CLAUDE_INIT_MODE", init), ("FAKE_CLAUDE_UPDATE_MODE", update)];
    let (_files, _, session) = configured(choice, if managed { &env } else { &env[1..] }).await;
    let ceiling = || assert_eq!(session.delegation_approval_mode().as_deref(), expected, "{choice:?}: {init} -> {update}");
    if !managed { ceiling(); }
    send_and_wait(&*session, "native permission change").await;
    if !managed { assert_eq!(session.effective_approval_mode().as_deref(), Some(update)); }
    ceiling();
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn claude_reports_can_only_lower_the_explicit_caller_mode() {
    for (choice, init, update, expected) in [
        (None, "bypassPermissions", "acceptEdits", None),
        (Some("unknown"), "bypassPermissions", "acceptEdits", None),
        (Some("default"), "bypassPermissions", "acceptEdits", Some("default")),
        (Some("bypassPermissions"), "acceptEdits", "bypassPermissions", Some("acceptEdits")),
        (Some("acceptEdits"), "default", "acceptEdits", Some("default")),
        (Some("bypassPermissions"), "unknown", "bypassPermissions", None),
    ] {
        check_report(choice, init, update, expected, false).await;
    }
}

#[tokio::test]
async fn managed_bypass_disable_overrides_even_a_contradictory_init() {
    for (reported, expected) in [("default", Some("default")), ("bypassPermissions", None)] {
        check_report(Some("bypassPermissions"), reported, "bypassPermissions", expected, true).await;
    }
}

#[tokio::test]
async fn a_native_plan_stays_locked_until_an_acknowledged_host_switch() {
    let (_files, sink, session) = configured(Some("bypassPermissions"), &[("FAKE_CLAUDE_UPDATE_MODE", "plan")]).await;
    send_and_wait(&*session, "native permission change").await;
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
    send_and_wait(&*session, "permission notifications fixture").await;
    assert_eq!(session.effective_approval_mode().as_deref(), Some("default"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
    assert_eq!(claude().saved_approval_mode(&sink.inner.dom(), Some("bypassPermissions"), None), Some("plan"));
    session.set_mode(SessionMode::Normal).await.unwrap();
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("bypassPermissions"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn fork_and_resume_scope_native_plan_changes_to_the_host_selection() {
    let (_files, mut config, sink, session) = selected_session("plan", "selected-plan").await;
    let root = sink.inner.dom().root().unwrap().id;
    let writer = DomWriter::new(&*sink);
    writer.set(root, attr::MODE, SessionMode::Normal).unwrap();
    writer.set(root, NATIVE_MODE, "bypassPermissions").unwrap();
    let dom = sink.inner.dom();
    check_reopened_mode(config.clone(), &dom, Fork, "plan").await;

    let mut edited = config.clone();
    edited.approval_mode = Some("dontAsk".into());
    assert_eq!(claude().saved_approval_mode(&dom, Some("dontAsk"), edited.approval_selection.as_deref()), None);
    check_reopened_mode(edited, &dom, Resume, "dontAsk").await;

    session.set_mode(SessionMode::Normal).await.unwrap();
    session.shutdown().await.unwrap();
    writer.set(root, attr::MODE, SessionMode::Plan).unwrap();
    let dom = sink.inner.dom();
    check_reopened_mode(config.clone(), &dom, Resume, "default").await;

    config.approval_selection = Some("reselected-plan".into());
    check_reopened_mode(config.clone(), &dom, Resume, "plan").await;

    writer.clear(root, "x-omgui-host-claude-launch-permission").unwrap();
    writer.set(root, "x-omgui-host-claude-approval-selection", "reselected-plan").unwrap();
    config.approval_mode = Some("dontAsk".into());
    let legacy = sink.inner.dom();
    check_reopened_mode(config.clone(), &legacy, Resume, "dontAsk").await;

    config.approval_mode = None;
    config.approval_selection = None;
    check_reopened_mode(config, &legacy, Resume, "plan").await;
}

#[tokio::test]
async fn a_native_plan_survives_fork_until_a_new_host_access_choice() {
    let (_files, mut config, sink, session) = selected_session("acceptEdits", "first").await;
    session.set_mode(SessionMode::Plan).await.unwrap();
    let dom = closed_snapshot(&*session, &sink).await;

    check_reopened_mode(config.clone(), &dom, Fork, "plan").await;
    config.approval_mode = Some("dontAsk".into());
    config.approval_selection = Some("next".into());
    check_reopened_mode(config, &dom, Resume, "dontAsk").await;
}

#[tokio::test]
async fn effective_permission_ignores_unrelated_events_and_preserves_native_changes() {
    let (_files, sink, session) = configured(None, &[("FAKE_CLAUDE_COMPETING_PERMISSION", "yes")]).await;

    send_and_wait(&*session, "permission notifications fixture").await;
    assert_root(&sink, attr::NATIVE_ID, "cc-fake");
    assert_root(&sink, NATIVE_MODE, "default");

    session.set_mode(SessionMode::Plan).await.unwrap();
    check_modes(&sink, &*session, "acceptEdits", "plan");
    assert_root(&sink, attr::MODE, "normal");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn removal_warning_waits_for_an_answer_in_effective_default_mode() {
    let managed = [("FAKE_CLAUDE_POLICY_SOURCE", "policySettings")];
    for (mode, env) in [("default", &[][..]), ("bypassPermissions", &managed[..])] {
        let (_files, sink, session) = configured(Some(mode), env).await;
        assert_eq!(session.effective_approval_mode().as_deref(), Some("default"));
        let decision = request_approval(&sink, &*session, "request unsafe removal", None).await;
        let dom = sink.inner.dom();
        assert_eq!(dom.get(decision).unwrap().str_attr("x-claude-decision-reason"), Some("Dangerous rm operation on system root"));
        answer_and_wait(&*session, decision, vote("alice", answer::DENY)).await;
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn permission_denials_protect_bypass_and_restore_plan_mode() {
    let (files, sink, session) = configured(Some("bypassPermissions"), &[]).await;
    assert_eq!(option(&files.args(), "--disallowedTools"), Some("WebFetch"));
    send_and_wait(&*session, "request unsafe removal").await;
    assert!(sink.inner.with_dom(|dom| nodes(dom, ElementKind::Decision).next().is_none()));
    let stdin = files.stdin();
    let reply = reply(&stdin, "rm-1");
    assert_eq!(reply["behavior"], "deny");
    assert!(reply["message"].as_str().unwrap().starts_with("The desktop declined"));

    session.set_mode(SessionMode::Plan).await.unwrap();
    let decision = request_approval(&sink, &*session, "review the plan", None).await;
    session.answer(decision, vote("alice", answer::REJECT)).await.unwrap();
    check_modes(&sink, &*session, "plan", "plan");
    let stdin = files.stdin();
    let denied = stdin.iter().position(|frame| frame["response"]["request_id"] == "exit-plan" && frame["response"]["response"]["behavior"] == "deny").unwrap();
    assert_eq!(stdin[denied + 1]["request"]["subtype"], "set_permission_mode");
    assert_eq!(stdin[denied + 1]["request"]["mode"], "plan");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn allowing_exit_plan_tracks_the_effective_and_saved_permission() {
    for (value, expected) in [(answer::APPROVE, "default"), (answer::EDIT, "acceptEdits")] {
        let status = (expected == "acceptEdits").then_some(("FAKE_CLAUDE_PLAN_EXIT_STATUS", "yes"));
        let (_files, sink, session) = configured(Some("plan"), status.as_slice()).await;
        assert_eq!(session.effective_approval_mode().as_deref(), Some("plan"));
        let decision = request_approval(&sink, &*session, "review the plan", (expected != "default").then_some(expected)).await;
        assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
        assert_eq!(claude().saved_approval_mode(&sink.inner.dom(), Some("plan"), None), Some("plan"));
        let reason = (value == answer::EDIT).then(|| "revised plan".into());
        answer_and_wait(&*session, decision, Answer { reason, ..vote("alice", value) }).await;
        assert_eq!(session.effective_approval_mode().as_deref(), Some(expected));
        check_modes(&sink, &*session, expected, "default");
        assert_root(&sink, attr::MODE, "normal");
        assert_eq!(claude().saved_approval_mode(&sink.inner.dom(), Some("plan"), None), Some(expected));
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn only_a_foreground_plan_approval_can_restore_the_previous_caller_ceiling() {
    for (text, expected) in [("nested plan approval", "plan"), ("review the plan", "acceptEdits")] {
        let (_files, sink, session) = configured(Some("acceptEdits"), &[("FAKE_CLAUDE_PLAN_EXIT_STATUS", "yes")]).await;
        session.set_mode(SessionMode::Plan).await.unwrap();
        let native = (text != "nested plan approval").then_some("acceptEdits");
        let decision = request_approval(&sink, &*session, text, native).await;
        assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
        answer_and_wait(&*session, decision, vote("alice", answer::APPROVE)).await;
        assert_eq!(session.delegation_approval_mode().as_deref(), Some(expected));
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn offline_title_requires_the_expected_native_id_and_yields_to_newer_native_updates() {
    let (files, sink, session) = fixture(&[]).await;
    assert!(session.restore_offline_title("cc-fake", "Offline title").await.is_err());
    send_and_wait(&*session, "native title fixture").await;
    assert!(session.restore_offline_title("another-session", "Offline title").await.is_err());
    session.restore_offline_title("cc-fake", "Offline title").await.unwrap();
    assert_root(&sink, attr::TITLE, "Claude title");
    assert!(requests(&files.stdin(), "rename_session").next().is_none());
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_apps_capture_trusted_resources_and_run_only_permitted_direct_calls() {
    for (direct_call, rules, permitted) in [(true, "[]", true), (false, "[]", false), (true, r#"[{"behavior":"deny","rule":"mcp__alias__*"}]"#, false)] {
        let capture_only = if direct_call { "no" } else { "yes" };
        let (files, sink, session) = configured(None, &[("APP_TEST", "yes"), ("APP_CAPTURE_ONLY", capture_only), ("APP_RULES", rules)]).await;
        let snapshot = capture_app(&*session).await;
        assert_eq!(snapshot.server_tools, direct_call);
        assert_eq!(snapshot.uri, "ui://example/weather");
        assert_eq!(snapshot.html, "<b>Forecast</b>");
        assert_eq!(snapshot.input, json!({"region": "TX"}));
        assert_eq!(snapshot.output["structuredContent"], json!({"weather": "cloudy"}));
        let dom = sink.inner.dom();
        let result = nodes(&dom, ElementKind::Result).next().unwrap();
        assert_eq!(snapshot.result, result.id);
        assert_eq!(result.text, "Forecast");
        let hidden = session.call_mcp_app_tool(1, snapshot.result, "hidden", json!({})).await.unwrap_err();
        assert_eq!(hidden.code, Errc::Rejected);
        let result = session.call_mcp_app_tool(1, snapshot.result, "refresh.weather", json!({"region": "TX"})).await;
        if permitted {
            let result = result.unwrap();
            assert_eq!(result["structuredContent"], json!({"weather": "sunny"}));
            assert!(result["_meta"].get("t3McpApp").is_none());
        } else {
            assert_eq!(result.unwrap_err().code, Errc::Rejected);
        }
        assert_eq!(sink.inner.with_dom(|dom| nodes(dom, ElementKind::Turn).count()), 1);
        let frames = files.finish(&*session).await;
        let read = requests(&frames, "mcp_read_resource").next().unwrap();
        assert_eq!(read["request"]["serverName"], "example");
        assert_eq!(read["request"]["uri"], "ui://example/weather");
        let calls: Vec<_> = requests(&frames, "mcp_call").collect();
        assert_eq!(calls.len(), usize::from(permitted));
        if let Some(call) = calls.first() {
            let request = private_request(call);
            assert_eq!(request["tool"], "mcp__example__refresh_weather");
            assert_eq!(request["result_not_for_model"], true);
        }
    }
}

#[tokio::test]
async fn mcp_apps_native_permission_stays_out_of_the_model_turn() {
    for (native, answer) in [("ask", Some(true)), ("ask", Some(false)), ("deny", None)] {
        let (files, sink, session) = configured(None, &[("APP_TEST", "yes"), ("APP_NATIVE", native)]).await;
        let mut permission = session.mcp_app_permission().unwrap();
        let result = capture_app(&*session).await.result;
        let call = session.call_mcp_app_tool(1, result, "refresh.weather", json!({"region": "TX"}));
        let approval = async {
            if let Some(allow) = answer {
                let ask = permission.wait_for(Option::is_some).await.unwrap().as_ref().unwrap().clone();
                assert_eq!(session.state(), SessionState::Idle);
                assert_eq!(ask.result, result);
                assert_eq!(ask.tool, "mcp__example__refresh_weather");
                assert_eq!(ask.arguments, json!({"region": "TX", "unit": "F"}));
                assert!(session.answer_mcp_app_permission(1, result, "stale-id", true).is_err());
                session.answer_mcp_app_permission(1, result, &ask.request_id, allow).unwrap();
            }
        };
        let (out, ()) = tokio::time::timeout(APP_TIMEOUT, async { tokio::join!(call, approval) }).await.unwrap();
        assert_eq!(out.is_ok(), answer == Some(true));
        assert!(permission.borrow().is_none());
        let dom = sink.inner.dom();
        assert_eq!(nodes(&dom, ElementKind::Turn).count(), 1);
        assert!(nodes(&dom, ElementKind::Decision).next().is_none());
        assert!(nodes(&dom, ElementKind::Ext).next().is_none());
        let frames = files.finish(&*session).await;
        assert!(requests(&frames, "mcp_call").any(|frame| frame["request"]["check_permissions"] == true));
        assert!(requests(&frames, "list_permission_rules").next().is_none());
        if answer == Some(true) {
            assert_eq!(reply(&frames, "app-permission")["updatedInput"], json!({"region": "TX", "unit": "F"}));
        }
    }
}

#[tokio::test]
async fn detached_mcp_call_keeps_the_session_busy_until_claude_replies() {
    for timeout in [false, true] {
        let (files, mut config) = Files::setup(&[("APP_TEST", "yes"), ("APP_NATIVE", "ask")]);
        let release = files.dir.path().join("release");
        config.env.insert("APP_RELEASE_FILE".into(), release.display().to_string());
        let (_, session) = start(config).await;
        let mut permission = session.mcp_app_permission().unwrap();
        let result = capture_app(&*session).await.result;
        let mut call = session.call_mcp_app_tool(1, result, "refresh.weather", json!({}));
        let approval = tokio::time::timeout(APP_TIMEOUT, permission.wait_for(Option::is_some));
        let ask = pending(&mut call, "MCP call returned before approval", approval).await.unwrap().unwrap().as_ref().unwrap().clone();
        assert_eq!(ask.request_id, "app-permission");
        assert!(session.answer_mcp_app_permission(2, result, &ask.request_id, true).is_err());
        if timeout {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(121)).await;
            assert_eq!(call.await.unwrap_err().code, Errc::Timeout);
            tokio::time::resume();
        } else {
            drop(call);
        }
        assert!(permission.borrow().is_none());
        assert!(session.answer_mcp_app_permission(1, result, &ask.request_id, true).is_err());
        assert_eq!(session.call_mcp_app_tool(2, result, "refresh.weather", json!({})).await.unwrap_err().code, Errc::Busy);
        send_refused(&*session, "next after stop", Errc::Busy).await;
        assert_eq!(session.set_mode(SessionMode::Plan).await.unwrap_err().code, Errc::Busy);
        std::fs::write(release, "").unwrap();
        tokio::time::timeout(APP_TIMEOUT, async {
            loop {
                match session.send(prompt("next after stop")).await {
                    Ok(()) => break,
                    Err(err) if err.code == Errc::Busy => tokio::time::sleep(Duration::from_millis(10)).await,
                    Err(err) => panic!("unexpected send error: {err}"),
                }
            }
            session.wait_idle().await.unwrap();
        }).await.unwrap();
        let frames = files.finish(&*session).await;
        assert_eq!(requests(&frames, "mcp_call").count(), 1);
        assert!(frames.iter().any(|f| f["response"]["request_id"] == "app-permission" && f["response"]["response"]["behavior"] == "deny"));
        assert!(!frames.iter().any(|f| f["response"]["request_id"] == "foreign-permission"));
    }
}

#[tokio::test]
async fn a_silent_dispatched_app_call_closes_the_cli_and_resumes_without_replay() {
    for close_view in [true, false] {
        let native = if close_view { "ask" } else { "" };
        let (files, sink, session) = configured(None, &[("APP_TEST", "yes"), ("APP_RULES", "[]"), ("APP_SILENT", "yes"), ("APP_NATIVE", native)]).await;
        let result = capture_app(&*session).await.result;
        let mut call = session.call_mcp_app_tool(1, result, "refresh.weather", json!({}));
        let sent = tokio::time::timeout(APP_TIMEOUT, files.wait_for_request("subtype", "mcp_call"));
        pending(&mut call, "MCP call returned before request", sent).await.unwrap();
        tokio::time::pause();
        if close_view {
            drop(call);
        } else {
            tokio::time::advance(Duration::from_secs(121)).await;
            assert_eq!(call.await.unwrap_err().code, Errc::Timeout);
        }
        send_refused(&*session, "too soon", Errc::Busy).await;
        let started = std::time::Instant::now();
        while session.state() != SessionState::Closed {
            assert!(started.elapsed() < Duration::from_secs(15), "Claude did not close after the unconfirmed call");
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }
        tokio::time::resume();
        let dom = closed_snapshot(&*session, &sink).await;
        let (_, resumed) = Resume.open(&claude(), files.config(&[]), &dom).await;
        files.native_launch("cc-fake", Resume);
        assert!(resumed.mcp_apps().unwrap().borrow().is_empty());
        resumed.send(prompt("next after stop")).await.unwrap();
        tokio::time::timeout(APP_TIMEOUT, resumed.wait_idle()).await.unwrap().unwrap();
        let frames = files.finish(&*resumed).await;
        assert!(!frames.iter().any(|f| f["message"]["content"] == "too soon"));
        assert_eq!(requests(&frames, "mcp_call").count(), 1);
    }
}

#[tokio::test]
async fn claude_refuses_a_sandbox_only_worker_launch() {
    let (files, mut config) = Files::setup(&[]);
    config.sandbox_only = true;
    let error = start_error(&claude(), config).await;
    assert_eq!((error.code, error.message.as_str()), (Errc::Unsupported, "claude-code doesn't support sandbox-only launches"));
    assert!(!files.dir.path().join("args").exists(), "Claude must not start for a worker");
}

fn unqualified() -> (Files, FakeProcess, ClaudeAdapter) {
    let (dir, fake) = FakeProcess::temporary("exit 1\n").unwrap();
    std::fs::write(dir.path().join("version"), "2.2.0 (Claude Code)\n").unwrap();
    let adapter = ClaudeAdapter::with_executable(fake.executable());
    (Files { dir }, fake, adapter)
}

#[tokio::test]
async fn unqualified_claude_delegations_never_start_a_process() {
    let (files, fake, adapter) = unqualified();
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.delegation_access().is_empty());
    for level in AccessLevel::ALL {
        assert_eq!(start_error(&adapter, files.delegated(level)).await.code, Errc::Unsupported);
    }
    assert!(fake.args().is_empty(), "an unqualified Claude Code was started");
}

#[tokio::test]
async fn claude_unverified_levels_require_opt_in_and_malformed_versions_are_unsupported() {
    use omgui_harness_runtime::LevelStatus;
    let (files, fake, adapter) = unqualified();
    adapter.availability().await;
    let support = adapter.delegation_support();
    for level in AccessLevel::ALL {
        assert_eq!(support.status(level), &LevelStatus::Unverified {
            caveat: format!("Claude Code 2.2.0 (Claude Code) on {}: delegated enforcement not verified", if cfg!(windows) { "Windows" } else if cfg!(target_os = "macos") { "MacOS" } else { "Linux" }),
            effective: level,
        }, "{level:?}");
    }
    assert!(adapter.delegation_access().is_empty());
    let mut config = files.delegated(AccessLevel::Edits);
    config.mcp_servers.clear();
    config.host_tools.clear();
    assert_eq!(start_error(&adapter, config.clone()).await.code, Errc::Unsupported);
    let admitted = SessionConfig {
        allow_unverified: true, delegated_caveat: Some(support.admit(AccessLevel::Edits, true).unwrap().unwrap()),
        ..config
    };
    let error = start_error(&adapter, admitted).await;
    assert_ne!(error.code, Errc::Unsupported, "the launcher must reach the native process: {error}");
    assert!(!fake.args().is_empty(), "an opted-in unverified Claude launch should spawn");
    std::fs::write(files.dir.path().join("version"), "not a version\n").unwrap();
    let adapter = ClaudeAdapter::with_executable(fake.executable());
    adapter.availability().await;
    let support = adapter.delegation_support();
    for level in AccessLevel::ALL {
        assert!(matches!(support.status(level), LevelStatus::Unsupported { .. }), "{level:?}");
    }
}

#[cfg(windows)]
fn delegated_shell() -> std::path::PathBuf {
    let git = omgui_exec::program::which("git").expect("Git is required for the delegated fixture");
    git.ancestors().skip(1).take(3)
        .flat_map(|root| [root.join("bin").join("bash.exe"), root.join("bin").join("sh.exe"), root.join("usr").join("bin").join("sh.exe")])
        .find(|shell| shell.is_file())
        .expect("Git for Windows shell not found")
}

#[cfg(any(target_os = "linux", windows))]
fn delegated_fixture(level: AccessLevel) -> (Files, ClaudeAdapter, SessionConfig) {
    let files = Files::new();
    let exe = files.dir.path().join("claude");
    omgui_exec::exec::write_executable(&exe, include_str!("claude_delegated_cli.sh")).unwrap();
    #[cfg(windows)]
    {
        let shell = delegated_shell().to_string_lossy().replace('\\', "/");
        let script = exe.with_extension("sh").to_string_lossy().replace('\\', "/");
        let launcher = format!("@echo off\r\n\"{shell}\" --noprofile --norc \"{script}\" %*\r\n");
        std::fs::write(files.dir.path().join("claude.cmd"), launcher).unwrap();
    }
    let cwd = files.dir.path().join("project with spaces");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut config = SessionConfig {
        cwd,
        approval_mode: Some("bypassPermissions".into()), allowed_tools: vec!["Bash".into(), "Write".into()],
        ..files.delegated(level)
    };
    config.env.insert("ANTHROPIC_API_KEY".into(), "fixture-parent-token".into());
    (files, ClaudeAdapter::with_executable(exe), config)
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_claude_reapplies_the_grant_on_start_resume_and_fork() {
    for (level, flag) in [
        (AccessLevel::ReadOnly, "plan"), (AccessLevel::Ask, "manual"),
        (AccessLevel::Edits, "acceptEdits"), (AccessLevel::Full, "bypassPermissions"),
    ] {
        let (files, adapter, mut config) = delegated_fixture(level);
        assert!(adapter.delegation_access().is_empty());
        assert!(adapter.availability().await.is_ready());
        assert_eq!(adapter.delegation_access(), &AccessLevel::ALL);
        let (sink, session) = WatchSink::start(&adapter, config.clone()).await;
        let assert_policy = |args: Vec<String>| {
            assert_eq!(option(&args, "--permission-mode"), Some(flag));
            assert_eq!(option(&args, "--setting-sources"), Some(""));
            assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
            assert!(!args.iter().any(|arg| arg == "--allowedTools" || arg == "--allow-dangerously-skip-permissions"));
            assert_eq!(args.iter().any(|arg| arg == "--restricted"), level != AccessLevel::Full);
            if level == AccessLevel::ReadOnly {
                assert_eq!(option(&args, "--tools"), Some("Read,Glob,Grep,AskUserQuestion"));
            }
        };
        assert_policy(files.args());
        let env = std::fs::read_to_string(files.dir.path().join("env")).unwrap();
        assert_eq!(env, format!("{}\nunset\n", config.private_dir.as_ref().unwrap().display()));
        let registered = requests(&files.stdin(), "mcp_set_servers").next().is_some();
        assert_eq!(registered, level == AccessLevel::Full);
        let root = sink.inner.dom().root().unwrap().id;
        let writer = DomWriter::new(&sink.inner);
        writer.set(root, attr::PARENT_SESSION, "delegating-session").unwrap();
        writer.set(root, attr::DELEGATED_ACCESS, level.as_str()).unwrap();
        send_and_wait(&*session, "settle fixture").await;
        let dom = closed_snapshot(&*session, &sink).await;
        let native = dom.root().unwrap().str_attr(attr::NATIVE_ID).unwrap();
        config.delegated_access = None;
        for how in [Resume, Fork] {
            let (_, reopened) = how.open(&adapter, config.clone(), &dom).await;
            assert_policy(files.native_launch(native, how));
            reopened.shutdown().await.unwrap();
        }
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn delegated_claude_approvals_are_one_shot_and_self_escalation_is_refused() {
    let (files, adapter, config) = delegated_fixture(AccessLevel::Edits);
    let (sink, session) = WatchSink::start(&adapter, config).await;
    let decision = request_approval(&sink, &*session, "approval probe", None).await;
    assert_eq!(session.answer(decision, vote("alice", answer::ALLOW_SESSION)).await.unwrap_err().code, Errc::Protocol);
    assert!(files.stdin().iter().all(|frame| frame["response"]["request_id"] != "bash-permission"));
    answer_and_wait(&*session, decision, allow_once("alice")).await;
    assert!(files.stdin().iter().any(|frame| {
        let response = &frame["response"];
        response["request_id"] == "bash-permission" && response["response"]["behavior"] == "allow"
            && response["response"].get("updatedPermissions").is_none()
    }));
    session.shutdown().await.unwrap();

    let (files, adapter, config) = delegated_fixture(AccessLevel::ReadOnly);
    let (sink, session) = WatchSink::start(&adapter, config).await;
    assert_eq!(session.set_mode(SessionMode::Normal).await.unwrap_err().code, Errc::PermissionDenied);
    send_and_wait(&*session, "self-escalation probe").await;
    sink.inner.with_dom(|dom| {
        let denied: Vec<_> = nodes(dom, ElementKind::Decision).map(|node| (node.str_attr(attr::REQUEST_ID), node.str_attr(attr::STATUS))).collect();
        assert_eq!(denied, [(Some("bash-permission"), Some("answered"))]);
    });
    let frames = files.stdin();
    assert!(requests(&frames, "set_permission_mode").next().is_none());
    assert!(frames.iter().any(|frame| frame["response"]["request_id"] == "native-raise" && frame["response"]["subtype"] == "error"));
    for request in ["exit-plan", "bash-permission"] {
        assert!(frames.iter().any(|frame| frame["response"]["request_id"] == request && frame["response"]["response"]["behavior"] == "deny"));
    }
    session.send(prompt("mode drift probe")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), session.wait_closed()).await.unwrap();
    assert_eq!(session.effective_approval_mode().as_deref(), Some("plan"));
    session.shutdown().await.unwrap();
}

#[test]
fn claude_reviews_project_settings_and_mcp_servers_in_ancestor_folders() {
    let files = Files::new();
    let parent = files.dir.path();
    let cwd = parent.join("child");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::create_dir(parent.join(".claude")).unwrap();
    std::fs::write(cwd.join(".claude/settings.local.json"), r#"{"hooks":{}}"#).unwrap();
    std::fs::write(cwd.join(".mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
    std::fs::write(parent.join(".claude/settings.json"), r#"{"hooks":{}}"#).unwrap();
    std::fs::write(cwd.join("CLAUDE.md"), "Context only").unwrap();
    let review = claude().launch_review(&cwd).unwrap();
    let entries = review.iter().filter(|file| file.level <= 1)
        .map(|file| (file.level, file.path.file_name().unwrap().to_str().unwrap(), file.content.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(entries, [
        (0, "settings.local.json", r#"{"hooks":{}}"#),
        (0, ".mcp.json", r#"{"mcpServers":{}}"#),
        (1, "settings.json", r#"{"hooks":{}}"#),
    ]);
    std::fs::write(parent.join(".mcp.json"), vec![b' '; 64 * 1024 + 1]).unwrap();
    assert_eq!(claude().launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
}

#[cfg(unix)]
#[test]
fn claude_refuses_linked_settings_directories() {
    let files = Files::new();
    let cwd = files.dir.path();
    std::os::unix::fs::symlink(cwd, cwd.join(".claude")).unwrap();
    assert_eq!(claude().launch_review(cwd).unwrap_err().code, Errc::InvalidArgument);
}

#[cfg(windows)]
#[test]
fn claude_refuses_junctioned_settings_directories() {
    let files = Files::new();
    let cwd = files.dir.path();
    let real = cwd.join("real-settings");
    std::fs::create_dir(&real).unwrap();
    let link = cwd.join(".claude");
    let status = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link.to_string_lossy().replace('/', "\\"))
        .arg(real.to_string_lossy().replace('/', "\\"))
        .status().unwrap();
    assert!(status.success());
    assert_eq!(claude().launch_review(cwd).unwrap_err().code, Errc::InvalidArgument);
}
