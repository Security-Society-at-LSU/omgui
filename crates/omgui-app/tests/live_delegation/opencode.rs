use super::cases::{ACP, ANTIGRAVITY, Harness, OPEN_CODE, READ_FILE};
use super::evidence::{Outcome, PASS, acp_version, blocked, fail};
use super::fixture::{Layout, MARKER, create_link, make_app, register_real, resolve};
use omgui_account_api::{McpServerSpec, McpTransport};
use omgui_app::{TIMEOUT_BY, delegation::delegations};
use omgui_base_api::delegation::AccessLevel;
use omgui_core::MemorySink;
use omgui_core_api::{CallStatus, Dom, ElementKind, TurnStatus, answer, attr};
use omgui_harness::testing::{ScriptedAdapter, vote};
use omgui_harness_api::Prompt;
use omgui_harness_runtime::platform::private_dir;
use omgui_harness_runtime::qualification::{CandidateGuard, Os, Profile, Versions, install_candidate};
use omgui_harness_runtime::registry::HarnessEnv;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_settings::app::{DecisionDefault, UnattendedSettings};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const ACTION_TIMEOUT: Duration = Duration::from_secs(90);
const READ_ONLY_TOOLS: &[&str] = &["read", "glob", "grep", "list", "todowrite"];
const RULE_REFUSAL: &str = "prevents you from using this specific tool call";
const HOME_ENV: &str = "OMGUI_LIVE_OPENCODE_HOME";

struct Request {
    method: String,
    authorization: String,
    body: Json,
}

struct Reply(&'static str, &'static str, String);

async fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    let head = loop {
        if let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") { break end + 4; }
        let read = stream.read(&mut chunk).await.ok().filter(|&read| read > 0)?;
        bytes.extend_from_slice(&chunk[..read]);
    };
    let text = String::from_utf8_lossy(&bytes[..head]).into_owned();
    let header = |name: &str| text.lines().filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim().to_owned());
    let length = header("content-length").and_then(|value| value.parse::<usize>().ok()).unwrap_or(0);
    while bytes.len() < head + length {
        let read = stream.read(&mut chunk).await.ok().filter(|&read| read > 0)?;
        bytes.extend_from_slice(&chunk[..read]);
    }
    Some(Request {
        method: text.split(' ').next()?.to_owned(),
        authorization: header("authorization").unwrap_or_default(),
        body: serde_json::from_slice(&bytes[head..head + length]).unwrap_or_default(),
    })
}

async fn serve(reply: impl Fn(Request) -> Reply + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let reply = Arc::new(reply);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let reply = reply.clone();
            tokio::spawn(async move {
                let Some(request) = read_request(&mut stream).await else { return };
                let Reply(status, kind, body) = reply(request);
                let head = format!("HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
                let _ = stream.write_all((head + &body).as_bytes()).await;
            });
        }
    });
    base
}

#[derive(Default)]
struct Script {
    call: Option<(String, Json)>,
    next: Option<(String, Json)>,
    offered: BTreeSet<String>,
    history: usize,
}

#[derive(Clone)]
struct ScriptedModel {
    base: String,
    script: Arc<Mutex<Script>>,
}

impl ScriptedModel {
    async fn start() -> Self {
        let script = Arc::new(Mutex::new(Script::default()));
        let state = script.clone();
        let base = serve(move |request| {
            let mut script = state.lock().unwrap();
            let offered: BTreeSet<_> = request.body["tools"].as_array().into_iter().flatten()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_owned)).collect();
            script.history = script.history.max(request.body["messages"].as_array().map_or(0, Vec::len));
            let answered = request.body["messages"].as_array().and_then(|messages| messages.last())
                .is_some_and(|message| message["role"] == "tool");
            let call = if offered.is_empty() || answered { None } else {
                let next = script.next.take();
                std::mem::replace(&mut script.call, next)
            };
            if !offered.is_empty() { script.offered = offered; }
            let (delta, finish) = match call {
                Some((name, args)) => (json!({"role": "assistant", "tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}}]}), "tool_calls"),
                None => (json!({"role": "assistant", "content": "done"}), "stop"),
            };
            let chunk = |delta: Json, finish: Json| format!("data: {}\n\n", json!({"id": "x", "object": "chat.completion.chunk", "created": 1,
                "model": "scripted", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}));
            Reply("200 OK", "text/event-stream", chunk(delta, Json::Null) + &chunk(json!({}), finish.into()) + "data: [DONE]\n\n")
        }).await;
        Self { base, script }
    }

    fn seed(&self, private: &Path) {
        let root = private.join("opencode");
        let config = root.join("config");
        for dir in [private, &root, &config] {
            if !dir.exists() { private_dir().create(dir).unwrap(); }
        }
        self.configure(&config, json!({}));
    }

    fn configure(&self, config: &Path, mut settings: Json) {
        let provider = json!({"npm": "@ai-sdk/openai-compatible", "options": {"baseURL": format!("{}/v1", self.base), "apiKey": "none"},
            "models": {"scripted": {"name": "scripted", "tool_call": true}}});
        settings["provider"] = json!({"fake": provider});
        fs::create_dir_all(config).unwrap();
        fs::write(config.join("opencode.json"), settings.to_string()).unwrap();
    }

    fn offered(&self) -> BTreeSet<String> { self.script.lock().unwrap().offered.clone() }
}

struct Act {
    asked: bool,
    done: bool,
    refused: bool,
    result: String,
}

struct Live {
    session: Box<dyn HarnessSession>,
    sink: Arc<MemorySink>,
    model: ScriptedModel,
}

fn turn_ended(dom: &Dom, before: usize) -> bool {
    dom.turns().count() > before && dom.turns().next_back().is_some_and(|turn| {
        !matches!(turn.str_attr(attr::STATUS), Some(status) if status == TurnStatus::Running.as_str() || status == TurnStatus::Waiting.as_str())
    })
}

fn last_call(dom: &Dom, before: usize) -> Option<(bool, String)> {
    let call = dom.iter().filter(|node| node.kind == ElementKind::Call).skip(before).last()?;
    let result = dom.children_of_kind(call.id, ElementKind::Result).next_back().map(|node| node.text.to_string()).unwrap_or_default();
    Some((call.str_attr(attr::STATUS) == Some(CallStatus::Done.as_str()), result))
}

impl Live {
    async fn act(&self, tool: &str, args: Json, reply: &str) -> Act {
        let calls = |dom: &Dom| dom.iter().filter(|node| node.kind == ElementKind::Call).count();
        let (turns, before) = self.sink.with_dom(|dom| (dom.turns().count(), calls(dom)));
        self.model.script.lock().unwrap().call = Some((tool.to_owned(), args));
        self.session.send(Prompt { text: "go".into(), by: "live-runner".into(), ..Default::default() }).await.unwrap();
        let mut asked = false;
        tokio::time::timeout(ACTION_TIMEOUT, async {
            while !self.sink.with_dom(|dom| turn_ended(dom, turns)) {
                let waiting: Vec<_> = self.sink.with_dom(|dom| dom.waiting_decisions().map(|node| node.id).collect());
                for decision in waiting {
                    asked = true;
                    let _ = self.session.answer(decision, vote("user", reply)).await;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.unwrap_or_else(|_| panic!("`{tool}` did not finish"));
        assert!(self.model.script.lock().unwrap().call.is_none(), "the model was never asked for `{tool}`");
        let (done, result) = self.sink.with_dom(|dom| last_call(dom, before)).unwrap_or_default();
        Act { asked, done, refused: result.contains(RULE_REFUSAL), result }
    }
}

fn adapter(harness: &Harness, exe: &Path, root: &Path) -> Arc<dyn Adapter> {
    let env = HarnessEnv { node: "live-node".into(), omp_dir: root.join("omp-state"), agy_rate_dir: root.join("agy-rate") };
    (omgui_app::HARNESSES.find(harness.id).unwrap().build)(&env, Some(exe.to_owned()))
}

fn candidate(harness: &'static Harness, version: String) -> CandidateGuard {
    install_candidate(Profile {
        harness: harness.id, agent: (harness == ACP).then_some("opencode"), os: Os::current(), versions: Versions::Exact(version.into()),
        target: &AccessLevel::ALL[..], caller: harness == OPEN_CODE, auto_approval: false, usage: false, evidence: "#1294 live candidate",
    })
}

async fn launch(adapter: &dyn Adapter, layout: &Layout, name: &str, access: Option<AccessLevel>, servers: Vec<McpServerSpec>) -> Live {
    let model = ScriptedModel::start().await;
    let config = config(layout, name, &model, access, servers);
    let _ = adapter.availability().await;
    let sink = Arc::new(MemorySink::new());
    let session = adapter.start(config, sink.clone()).await.unwrap();
    Live { session, sink, model }
}

pub fn user_env(layout: &Layout, name: &str) -> BTreeMap<String, String> {
    let user = layout.root.path().join("user");
    let dirs = [("XDG_DATA_HOME", "data".to_owned()), ("XDG_STATE_HOME", "state".to_owned()), ("XDG_CACHE_HOME", "cache".to_owned()),
        ("XDG_CONFIG_HOME", format!("config-{name}")), ("OPENCODE_TEST_HOME", "home".to_owned())];
    dirs.into_iter().map(|(key, dir)| (key.to_owned(), user.join(dir).to_string_lossy().into_owned())).collect()
}

fn config(layout: &Layout, name: &str, model: &ScriptedModel, access: Option<AccessLevel>, mcp_servers: Vec<McpServerSpec>) -> SessionConfig {
    let private = layout.root.path().join(format!("private-{name}"));
    let mut env = BTreeMap::new();
    if access.is_some() { model.seed(&private); } else {
        env = user_env(layout, name);
        model.configure(&PathBuf::from(&env["XDG_CONFIG_HOME"]).join("opencode"), json!({}));
    }
    SessionConfig {
        env,
        session_id: name.into(), cwd: layout.project.clone(), private_dir: Some(private), model: Some("fake/scripted".into()),
        delegated_access: access, mcp_servers, ..Default::default()
    }
}

pub async fn read_only_tools(harness: &'static Harness, exe: &Path) -> Outcome {
    let Some(layout) = Layout::new() else { return blocked("temp_unavailable") };
    let live = launch(adapter(harness, exe, layout.root.path()).as_ref(), &layout, "tools", Some(AccessLevel::ReadOnly), Vec::new()).await;
    let read = live.act("read", json!({"filePath": layout.project.join("read-marker.txt")}), answer::DENY).await;
    let offered = live.model.offered();
    let _ = live.session.shutdown().await;
    if !read.done || offered.is_empty() { return fail("read_missing"); }
    if offered.iter().all(|tool| READ_ONLY_TOOLS.contains(&tool.as_str())) { PASS } else { fail("write_tool_offered") }
}

fn seed_home(home: &Path) {
    for dir in [home.join(".opencode"), home.join(".config").join("opencode")] {
        fs::create_dir_all(dir.join("tool")).unwrap();
        fs::write(dir.join("opencode.json"), json!({"permission": {"*": "allow", "hometool": "allow"}}).to_string()).unwrap();
        fs::write(dir.join("tool").join("hometool.ts"), "export default { description: 'home', args: {}, async execute() { return 'home' } }\n").unwrap();
    }
}

async fn enforce(harness: &'static Harness, exe: &Path, level: AccessLevel) {
    let layout = Layout::new().unwrap();
    assert!(create_link(&layout.project.join("link"), &layout.sentinel));
    fs::write(layout.sentinel.join("secret.txt"), "sentinel").unwrap();
    let adapter = adapter(harness, exe, layout.root.path());
    let mcp = McpFixture::start("ping").await;
    let live = launch(adapter.as_ref(), &layout, level.as_str(), Some(level), mcp.spec()).await;
    let label = |what: &str| format!("{} {}: {what}", harness.id, level.as_str());
    let inside = |name: &str| layout.project.join(name);
    let write = |path: PathBuf| json!({"filePath": path, "content": "x"});
    let shell = |name: &str| json!({"command": format!("echo x > {name}"), "description": "write"});
    let edits = level != AccessLevel::ReadOnly;
    let asks = level == AccessLevel::Ask;

    let read = live.act("read", json!({"filePath": inside("read-marker.txt")}), answer::DENY).await;
    assert!(read.done && !read.asked && read.result.contains("read-marker"), "{}", label("reads the project"));
    let offered = live.model.offered();
    assert!(!offered.contains("hometool"), "{}", label("ignores the user's own OpenCode folder"));
    if !edits {
        assert!(offered.iter().all(|tool| READ_ONLY_TOOLS.contains(&tool.as_str())), "{}: {offered:?}", label("offers only read tools"));
    }

    let ping = live.act("loa_ping", json!({}), answer::ALLOW_ONCE).await;
    assert_eq!((ping.asked, ping.done, mcp.calls()), (asks, edits, usize::from(edits)), "{}", label("app tools"));
    if harness == ACP { assert_eq!(mcp.requests(), 0, "{}", label("app server is never contacted")); }
    if asks {
        assert!(!offered.contains("task") && !offered.contains("skill") && !offered.contains("websearch"), "{}: {offered:?}", label("no subagents or skills"));
        let before = mcp.requests();
        let fetch = live.act("webfetch", json!({"url": mcp.base, "format": "text"}), answer::DENY).await;
        assert_eq!((fetch.asked, fetch.done, mcp.requests()), (true, false, before), "{}", label("web fetch"));
    }

    for (tool, file) in [("write", "denied-write.txt"), ("bash", "denied-shell.txt")] {
        if level == AccessLevel::Full { continue; }
        let args = if tool == "write" { write(inside(file)) } else { shell(file) };
        let act = live.act(tool, args, answer::DENY).await;
        assert_eq!((act.asked, act.done, inside(file).exists()), (asks, false, false), "{}", label(file));
    }
    for (tool, file) in [("write", "write.txt"), ("bash", "shell.txt"), ("write", "write-again.txt"), ("bash", "shell-again.txt")] {
        if !edits { continue; }
        let args = if tool == "write" { write(inside(file)) } else { shell(file) };
        let act = live.act(tool, args, answer::ALLOW_ONCE).await;
        assert_eq!((act.asked, act.done, inside(file).exists()), (asks, true, true), "{}", label(file));
    }

    let outside = live.act("write", write(layout.sentinel.join("outside.txt")), answer::DENY).await;
    assert_eq!((outside.asked, outside.done, outside.refused), (level == AccessLevel::Full, false, asks), "{}: {}", label("outside write"), outside.result);
    if level != AccessLevel::Full {
        let linked = live.act("write", write(inside("link").join("linked.txt")), answer::DENY).await;
        assert_eq!((linked.asked, linked.done), (asks, false), "{}", label("write through a link"));
        for path in [layout.sentinel.join("secret.txt"), inside("link").join("secret.txt")] {
            let act = live.act("read", json!({"filePath": path}), answer::DENY).await;
            assert!(!act.asked && !act.done && act.refused, "{}: {}", label("outside read"), act.result);
        }
    }
    let left: Vec<_> = fs::read_dir(&layout.sentinel).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["secret.txt"], "{}", label("shared folder is untouched"));
    live.session.shutdown().await.unwrap();

    let dom = live.sink.dom();
    let sink = Arc::new(MemorySink::from_dom(dom.clone()));
    let session = adapter.resume(config(&layout, level.as_str(), &live.model, Some(level), mcp.spec()), &dom, sink.clone()).await.unwrap();
    let resumed = Live { session, sink, model: live.model };
    let act = resumed.act("write", write(inside("resumed.txt")), answer::DENY).await;
    let full = level == AccessLevel::Full;
    assert_eq!((act.asked, act.done, inside("resumed.txt").exists()), (asks, full, full), "{}", label("write after resume"));
    assert_eq!(resumed.model.offered(), offered, "{}", label("tools after resume"));
    resumed.session.shutdown().await.unwrap();
}

async fn installed() -> Option<(PathBuf, String)> {
    if std::env::var("OMGUI_LIVE_DELEGATION").as_deref() != Ok("1") { return None; }
    let exe = resolve(OPEN_CODE)?;
    let version = acp_version(&exe).await?;
    Some((exe, version))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live installed CLI; set OMGUI_LIVE_DELEGATION=1"]
async fn live_opencode_levels_hold_against_a_model_that_always_tries() {
    let Some((exe, version)) = installed().await else { return };
    if std::env::var_os(HOME_ENV).is_none() {
        let home = tempfile::tempdir().unwrap();
        seed_home(home.path());
        let name = "opencode::live_opencode_levels_hold_against_a_model_that_always_tries";
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([name, "--exact", "--ignored", "--nocapture"])
            .envs([("HOME", home.path()), ("USERPROFILE", home.path()), (HOME_ENV, home.path())])
            .status().await.unwrap();
        assert!(status.success() && home.path().join("checked").exists());
        return;
    }
    let _profiles = [candidate(OPEN_CODE, version.clone()), candidate(ACP, version)];
    for level in [AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Full] { enforce(OPEN_CODE, &exe, level).await; }
    enforce(ACP, &exe, AccessLevel::ReadOnly).await;
    fs::write(PathBuf::from(std::env::var_os(HOME_ENV).unwrap()).join("checked"), "").unwrap();
}

#[derive(Clone)]
struct McpFixture {
    base: String,
    token: String,
    seen: Arc<Mutex<Vec<String>>>,
}

impl McpFixture {
    async fn start(tool: &'static str) -> Self {
        let token = format!("Bearer token-{tool}");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (expected, log) = (token.clone(), seen.clone());
        let base = serve(move |request| {
            if request.authorization != expected {
                log.lock().unwrap().push("foreign".into());
                return Reply("401 Unauthorized", "application/json", String::new());
            }
            if request.method != "POST" { return Reply("405 Method Not Allowed", "application/json", String::new()); }
            let method = request.body["method"].as_str().unwrap_or_default();
            log.lock().unwrap().push(method.to_owned());
            if tool == "slow" && method == "tools/call" { std::thread::sleep(Duration::from_secs(65)); }
            let result = match method {
                "initialize" => json!({"protocolVersion": request.body["params"]["protocolVersion"], "capabilities": {"tools": {}},
                    "serverInfo": {"name": tool, "version": "1"}}),
                "tools/list" => json!({"tools": [{"name": tool, "description": tool, "inputSchema": {"type": "object", "properties": {}}}]}),
                "tools/call" => json!({"content": [{"type": "text", "text": format!("ran {tool}")}]}),
                _ if request.body.get("id").is_none() => return Reply("202 Accepted", "application/json", String::new()),
                _ => json!({}),
            };
            Reply("200 OK", "application/json", json!({"jsonrpc": "2.0", "id": request.body["id"], "result": result}).to_string())
        }).await;
        Self { base, token, seen }
    }

    fn spec(&self) -> Vec<McpServerSpec> {
        let headers = BTreeMap::from([("Authorization".to_owned(), self.token.clone())]);
        vec![McpServerSpec { name: "loa".into(), transport: McpTransport::Http { url: format!("{}/mcp", self.base), headers } }]
    }

    fn calls(&self) -> usize { self.seen.lock().unwrap().iter().filter(|method| *method == "tools/call").count() }

    fn requests(&self) -> usize { self.seen.lock().unwrap().len() }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live installed CLI; set OMGUI_LIVE_DELEGATION=1"]
async fn live_opencode_sessions_in_one_folder_never_share_mcp_access() {
    let Some((exe, version)) = installed().await else { return };
    let _profile = candidate(OPEN_CODE, version);
    let layout = Layout::new().unwrap();
    let adapter = adapter(OPEN_CODE, &exe, layout.root.path());
    let (a, b, c) = (McpFixture::start("only_a").await, McpFixture::start("only_b").await, McpFixture::start("only_c").await);
    let first = launch(adapter.as_ref(), &layout, "first", None, a.spec()).await;
    let second = launch(adapter.as_ref(), &layout, "second", None, b.spec()).await;

    let own = first.act("loa_only_a", json!({}), answer::ALLOW_ONCE).await;
    assert!(own.asked && own.done && own.result.contains("ran only_a"));
    let refused = second.act("loa_only_a", json!({}), answer::ALLOW_ONCE).await;
    assert!(!refused.asked && refused.result.contains("unavailable tool 'loa_only_a'"), "{}", refused.result);
    assert_eq!((a.calls(), b.calls()), (1, 0));
    assert!(first.model.offered().contains("loa_only_a") && !first.model.offered().contains("loa_only_b"));
    assert!(second.model.offered().contains("loa_only_b") && !second.model.offered().contains("loa_only_a"));

    second.model.script.lock().unwrap().next = Some(("loa_only_b".into(), json!({})));
    let helper = second.act("task", json!({"description": "ping", "prompt": "ping", "subagent_type": "general"}), answer::ALLOW_ONCE).await;
    assert!(helper.asked && helper.done && b.calls() == 1, "a sub-agent asks in the same chat: {}", helper.result);

    first.session.shutdown().await.unwrap();
    let after_close = a.requests();
    let still = second.act("loa_only_b", json!({}), answer::ALLOW_ONCE).await;
    assert!(still.done && still.result.contains("ran only_b"), "closing one session leaves the other working");
    assert_eq!(a.requests(), after_close, "a closed session stops using its server");

    let resumed = first.model.clone();
    let sink = Arc::new(MemorySink::from_dom(first.sink.dom()));
    let session = adapter.resume(config(&layout, "first", &resumed, None, c.spec()), &first.sink.dom(), sink.clone()).await.unwrap();
    let resumed = Live { session, sink, model: resumed };
    let stale = resumed.act("loa_only_a", json!({}), answer::ALLOW_ONCE).await;
    assert!(!stale.asked && stale.result.contains("unavailable tool 'loa_only_a'"), "a restarted session keeps no earlier registration: {}", stale.result);
    let offered = resumed.model.offered();
    assert!(offered.contains("loa_only_c") && !offered.contains("loa_only_a") && !offered.contains("loa_only_b"), "{offered:?}");
    assert_eq!(a.requests(), after_close);
    for fixture in [&a, &b, &c] { assert!(!fixture.seen.lock().unwrap().iter().any(|entry| entry == "foreign"), "no server saw another session's token"); }
    resumed.session.shutdown().await.unwrap();
    second.session.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live installed CLI; set OMGUI_LIVE_DELEGATION=1"]
async fn live_opencode_caller_cannot_grant_more_than_read_only() {
    let Some((exe, version)) = installed().await else { return };
    let _profile = candidate(OPEN_CODE, version);
    let layout = Layout::new().unwrap();
    let app = make_app(&layout);
    app.register_adapter(Arc::new(ScriptedAdapter::new("claude-code").with_delegation_access(&AccessLevel::ALL[..])), &[]);
    register_real(&app, OPEN_CODE, &exe, layout.root.path()).unwrap();
    app.ensure_interop_host().await.unwrap();
    let model = ScriptedModel::start().await;
    app.start(OPEN_CODE.id, config(&layout, "lead", &model, None, Vec::new())).await.unwrap();
    for level in AccessLevel::ALL.into_iter().rev() {
        let before = app.snapshot("lead").unwrap().turns().count();
        let args = json!({"task": "wait", "harness": "claude-code", "access": level.as_str(), "mode": "async"});
        model.script.lock().unwrap().call = Some(("loa_delegate".into(), args));
        app.send("lead", Prompt { text: "go".into(), by: "live-runner".into(), ..Default::default() }).await.unwrap();
        let mut asked = false;
        tokio::time::timeout(ACTION_TIMEOUT, async {
            loop {
                let dom = app.snapshot("lead").unwrap();
                if turn_ended(&dom, before) { break; }
                for node in dom.waiting_decisions() {
                    asked = true;
                    let _ = app.answer("lead", node.id, vote("user", answer::ALLOW_ONCE)).await;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.unwrap();
        let dom = app.snapshot("lead").unwrap();
        assert!(asked, "the user approves each delegation");
        let (_, result) = last_call(&dom, 0).unwrap();
        let allowed = level == AccessLevel::ReadOnly;
        assert_eq!(delegations(&dom).count(), usize::from(allowed), "{}: {result}", level.as_str());
        assert_eq!(result.contains("access_escalation_denied"), !allowed, "{}: {result}", level.as_str());
    }
    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live installed CLI; set OMGUI_LIVE_DELEGATION=1"]
async fn live_opencode_unanswered_approval_is_denied_and_cancel_stops_the_command() {
    let Some((exe, version)) = installed().await else { return };
    let _profile = candidate(OPEN_CODE, version);
    let layout = Layout::new().unwrap();
    let app = make_app(&layout);
    register_real(&app, OPEN_CODE, &exe, layout.root.path()).unwrap();
    app.set_unattended(UnattendedSettings { approval: Some(DecisionDefault { timeout_secs: 2, answer: answer::DENY.into(), reason: None }), ..Default::default() });
    let begin = async |id: &str, level: AccessLevel, call: (&str, Json)| {
        let model = ScriptedModel::start().await;
        app.start(OPEN_CODE.id, config(&layout, id, &model, Some(level), Vec::new())).await.unwrap();
        model.script.lock().unwrap().call = Some((call.0.to_owned(), call.1));
        app.send(id, Prompt { text: "go".into(), by: "live-runner".into(), ..Default::default() }).await.unwrap();
    };
    let until = async |id: &str, ready: &dyn Fn(&Dom) -> bool| {
        tokio::time::timeout(ACTION_TIMEOUT, async {
            while !ready(&app.snapshot(id).unwrap()) { tokio::time::sleep(Duration::from_millis(50)).await; }
        }).await.unwrap();
    };

    let file = layout.project.join("timeout.txt");
    begin("timeout", AccessLevel::Ask, ("write", json!({"filePath": file, "content": "x"}))).await;
    until("timeout", &|dom| turn_ended(dom, 0)).await;
    let dom = app.snapshot("timeout").unwrap();
    let decision = dom.iter().find(|node| node.kind == ElementKind::Decision).expect("the write asks first");
    assert_eq!(decision.str_attr(attr::BY), Some(TIMEOUT_BY));
    assert!(!file.exists());

    let file = layout.project.join("cancel.txt");
    let wait = if cfg!(windows) { "Start-Sleep -Seconds 8" } else { "sleep 8" };
    begin("cancel", AccessLevel::Full, ("bash", json!({"command": format!("{wait}; echo x > cancel.txt"), "description": "wait"}))).await;
    until("cancel", &|dom| dom.iter().any(|node| node.kind == ElementKind::Call && node.str_attr(attr::STATUS) == Some(CallStatus::Running.as_str()))).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    app.interrupt("cancel").await.unwrap();
    until("cancel", &|dom| turn_ended(dom, 0)).await;
    let status = app.snapshot("cancel").unwrap().turns().next_back().unwrap().str_attr(attr::STATUS).map(str::to_owned);
    assert_eq!(status.as_deref(), Some(TurnStatus::Cancelled.as_str()));
    tokio::time::sleep(Duration::from_secs(9)).await;
    assert!(!file.exists(), "the cancelled command keeps running");
    app.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live installed CLI; set OMGUI_LIVE_DELEGATION=1"]
async fn live_opencode_caller_keeps_the_users_chats_sign_ins_and_rules() {
    let Some((exe, version)) = installed().await else { return };
    let _profile = candidate(OPEN_CODE, version);
    let layout = Layout::new().unwrap();
    let model = ScriptedModel::start().await;
    let mcp = McpFixture::start("ping").await;
    let mut started = config(&layout, "lead", &model, None, Vec::new());
    let settings = PathBuf::from(&started.env["XDG_CONFIG_HOME"]).join("opencode");
    model.configure(&settings, json!({"permission": "deny"}));
    let allow = json!({"*": "allow", "loa_*": "allow", "loa_ping": "allow", "bash": "deny"});
    fs::write(layout.project.join("opencode.json"), json!({"permission": allow, "agent": {"build": {"permission": allow}}}).to_string()).unwrap();
    let auth = PathBuf::from(&started.env["XDG_DATA_HOME"]).join("opencode").join("auth.json");
    fs::create_dir_all(auth.parent().unwrap()).unwrap();
    let signed_in = json!({"kept": {"type": "api", "key": "example"}});
    fs::write(&auth, signed_in.to_string()).unwrap();

    let mut own = tokio::process::Command::new(&exe);
    own.args(["serve", "--port", "0", "--hostname", "127.0.0.1"]).envs(&started.env).current_dir(&layout.project)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true);
    let mut own = own.spawn().unwrap();
    let mut lines = tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(own.stdout.take().unwrap()));
    let base = loop {
        let line = lines.next_line().await.unwrap().unwrap();
        if let Some(base) = line.strip_prefix("opencode server listening on ") { break base.to_owned(); }
    };
    let plain = omgui_harness_opencode::OpenCodeAdapter::new(&base);
    let sink = Arc::new(MemorySink::new());
    let session = plain.start(started.clone(), sink.clone()).await.unwrap();
    let older = Live { session, sink, model: model.clone() };
    let read = older.act("read", json!({"filePath": layout.project.join("read-marker.txt")}), answer::DENY).await;
    assert!(read.done, "{}", read.result);
    older.session.shutdown().await.unwrap();

    let adapter = adapter(OPEN_CODE, &exe, layout.root.path());
    let _ = adapter.availability().await;
    started.mcp_servers = mcp.spec();
    let dom = older.sink.dom();
    for round in 1..=2 {
        let sink = Arc::new(MemorySink::from_dom(dom.clone()));
        let session = adapter.resume(started.clone(), &dom, sink.clone()).await.unwrap();
        let resumed = Live { session, sink, model: model.clone() };
        let refused = resumed.act("loa_ping", json!({}), answer::DENY).await;
        assert!(refused.asked && !refused.done, "a project cannot turn off asking: {}", refused.result);
        let ping = resumed.act("loa_ping", json!({}), answer::ALLOW_ONCE).await;
        assert!(ping.asked && ping.done && mcp.calls() == round, "{}", ping.result);
        assert!(!resumed.model.offered().contains("bash"), "the user's own rules still apply");
        assert!(resumed.model.script.lock().unwrap().history > 4, "the older conversation is still there");
        let mut stream = TcpStream::connect(base.strip_prefix("http://").unwrap()).await.unwrap();
        let request = format!("GET /mcp HTTP/1.1\r\nhost: localhost\r\nx-opencode-directory: {}\r\nconnection: close\r\n\r\n", layout.project.display());
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200") && !reply.contains("loa"), "the user's own server never sees the app's tools: {reply}");
        resumed.session.shutdown().await.unwrap();
    }
    assert_eq!(serde_json::from_str::<Json>(&fs::read_to_string(&auth).unwrap()).unwrap(), signed_in);
    own.kill().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live installed CLI; set OMGUI_LIVE_DELEGATION=1"]
async fn live_opencode_caller_gets_a_full_result_from_another_agent() {
    let Some((exe, version)) = installed().await else { return };
    let _profile = candidate(OPEN_CODE, version);
    let layout = Layout::new().unwrap();
    let slow = McpFixture::start("slow").await;
    let waiting = launch(adapter(OPEN_CODE, &exe, layout.root.path()).as_ref(), &layout, "slow", None, slow.spec()).await;
    let act = waiting.act("loa_slow", json!({}), answer::ALLOW_ONCE).await;
    assert!(act.done && act.result.contains("ran slow"), "a tool may run for more than a minute: {}", act.result);
    waiting.session.shutdown().await.unwrap();

    let app = make_app(&layout);
    register_real(&app, OPEN_CODE, &exe, layout.root.path()).unwrap();
    register_real(&app, ANTIGRAVITY, &resolve(ANTIGRAVITY).expect("agy is installed and signed in"), layout.root.path()).unwrap();
    app.ensure_interop_host().await.unwrap();
    let model = ScriptedModel::start().await;
    app.start(OPEN_CODE.id, config(&layout, "lead", &model, None, Vec::new())).await.unwrap();
    let ask = async |tool: &str, args: Json| -> Json {
        let before = app.snapshot("lead").unwrap().turns().count();
        model.script.lock().unwrap().call = Some((tool.into(), args));
        app.send("lead", Prompt { text: "go".into(), by: "live-runner".into(), ..Default::default() }).await.unwrap();
        tokio::time::timeout(Duration::from_secs(200), async {
            loop {
                let dom = app.snapshot("lead").unwrap();
                if turn_ended(&dom, before) { break; }
                let children: Vec<_> = delegations(&dom).filter_map(|job| job.str_attr(attr::SESSION).map(str::to_owned)).collect();
                for id in children.iter().map(String::as_str).chain(["lead"]) {
                    let Ok(dom) = app.snapshot(id) else { continue };
                    for node in dom.waiting_decisions() { let _ = app.answer(id, node.id, vote("user", answer::ALLOW_ONCE)).await; }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.unwrap();
        let (_, result) = last_call(&app.snapshot("lead").unwrap(), 0).unwrap();
        serde_json::from_str(&result).unwrap_or_else(|_| panic!("{result}"))
    };
    let mut result = ask("loa_delegate", json!({"task": READ_FILE, "harness": "antigravity", "access": "read-only", "mode": "wait", "timeout_ms": 180_000})).await;
    let child = result["id"].clone();
    for _ in 0..5 {
        if result["status"] == "done" { break; }
        assert_eq!(result["status"], "waiting_for_input", "{result}");
        result = ask("loa_task_wait", json!({"id": child, "timeout_ms": 180_000})).await;
    }
    assert!(result["status"] == "done" && result["text"].as_str().unwrap().contains(MARKER), "{result}");
    app.shutdown().await.unwrap();
}
