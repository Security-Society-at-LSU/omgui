use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_harness_api::{Answer, AvailabilityStatus, Prompt, SessionState};
use omgui_core::MemorySink;
use omgui_core_api::{ElementKind as K, NodeId, attr};
use omgui_core_api::answer;
use omgui_harness_opencode::OpenCodeAdapter;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Clone)]
struct Fake {
    events: Arc<Mutex<Option<mpsc::Receiver<String>>>>,
    requests: mpsc::UnboundedSender<(String, Value)>,
}

async fn serve() -> (String, tokio::task::JoinHandle<()>, mpsc::Sender<String>, mpsc::UnboundedReceiver<(String, Value)>) {
    serve_with(StatusCode::OK).await
}

async fn serve_with(providers_status: StatusCode) -> (String, tokio::task::JoinHandle<()>, mpsc::Sender<String>, mpsc::UnboundedReceiver<(String, Value)>) {
    async fn events(State(fake): State<Fake>) -> Sse<impl futures::Stream<Item = Result<SseEvent, Infallible>>> {
        let stream = fake.events.lock().unwrap().take();
        Sse::new(futures::stream::unfold(stream, |mut stream| async move {
            let Some(rx) = stream.as_mut() else { return std::future::pending().await };
            let data = rx.recv().await?;
            Some((Ok(SseEvent::default().data(data)), stream))
        }))
    }
    async fn record(UrlPath(path): UrlPath<String>, State(fake): State<Fake>, body: Option<Json<Value>>) -> Json<Value> {
        fake.requests.send((path, body.map_or(Value::Null, |b| b.0))).unwrap();
        Json(json!({"id":"ses_1", "time":{"created":100}, "directory":"/work"}))
    }
    let providers = json!({"providers": [
        {"id": "anthropic", "models": {"claude-haiku": {"id": "claude-haiku", "name": "Claude Haiku"}}},
        {"id": "openai", "models": {"gpt-mini": {"id": "gpt-mini"}}}
    ]});
    let (events_tx, events_rx) = mpsc::channel(16);
    let (requests_tx, requests) = mpsc::unbounded_channel();
    let router = Router::new()
        .route("/global/health", get(|| async { Json(json!({"healthy": true, "version": "1.4.2"})) }))
        .route("/config/providers", get(move || async move { (providers_status, Json(providers)) }))
        .route("/event", get(events))
        .route("/session/ses_1", get(|| async { Json(json!({"id": "ses_1"})) }))
        .route("/{*path}", post(record))
        .with_state(Fake { events: Arc::new(Mutex::new(Some(events_rx))), requests: requests_tx });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://{addr}"), server, events_tx, requests)
}

fn mcp_loa(headers: std::collections::BTreeMap<String, String>) -> Vec<omgui_account_api::McpServerSpec> {
    vec![omgui_account_api::McpServerSpec {
        name: "loa".into(),
        transport: omgui_account_api::McpTransport::Http { url: "http://127.0.0.1:9/loa".into(), headers },
    }]
}

fn vote(value: &str) -> Answer {
    Answer { values: vec![value.into()], by: "me".into(), ..Answer::default() }
}

async fn next_decision(sink: &MemorySink, previous: Option<NodeId>) -> (NodeId, Vec<String>) {
    loop {
        let decision = sink.with_dom(|dom| {
            let node = dom.iter().find(|n| n.kind == K::Decision && Some(n.id) != previous)?;
            Some((node.id, node.attr(attr::OPTIONS).unwrap().str_items().map(str::to_owned).collect()))
        });
        if let Some(decision) = decision { return decision; }
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn a_session_prompts_answers_and_aborts_against_a_fake_server() {
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let down = OpenCodeAdapter::new(format!("http://{closed}")).availability().await;
    assert_eq!(down.status, AvailabilityStatus::Unreachable);
    assert!(down.detail.unwrap().contains("opencode serve"));

    let (base, server, events_tx, mut requests) = serve().await;
    let adapter = OpenCodeAdapter::new(base);
    let up = adapter.availability().await;
    assert_eq!(up.version.as_deref(), Some("1.4.2"), "{up:?}");
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig {
        session_id: "app_1".into(), cwd: "/work".into(), model: Some("p/m".into()),
        mcp_servers: mcp_loa([("Authorization".to_owned(), "Bearer loa-token".to_owned())].into()),
        ..SessionConfig::default()
    };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    assert_eq!(requests.recv().await.unwrap().0, "session");
    assert_eq!(requests.recv().await.unwrap(), ("mcp".into(), json!({
        "name": "loa",
        "config": {"type": "remote", "url": "http://127.0.0.1:9/loa", "headers": {"Authorization": "Bearer loa-token"}, "timeout": 1_560_000},
    })));
    let models: Vec<String> = session.models().await.unwrap().into_iter().map(|m| format!("{} {}", m.id, m.name)).collect();
    assert_eq!(models, ["anthropic/claude-haiku Claude Haiku", "openai/gpt-mini gpt-mini"]);

    session.send(Prompt { text: "hello".into(), context: Some("Board digest".into()), by: "me".into(),
        attachments: vec![omgui_harness_api::Attachment { path: std::env::temp_dir().join("private-image.png"), mime: Some("image/png".into()) }],
        ..Prompt::default() }).await.unwrap();
    let (path, sent) = requests.recv().await.unwrap();
    assert_eq!(path, "session/ses_1/prompt_async");
    assert_eq!((&sent["parts"][0]["text"], &sent["model"]), (&json!("hello\n\n<app-context source=\"omgui\">\nBoard digest\n</app-context>"), &json!({"providerID":"p", "modelID":"m"})));
    let user = sent["messageID"].as_str().unwrap().to_owned();
    let mut echoed = sent["parts"][1].clone();
    assert!(echoed["url"].as_str().unwrap().starts_with("file:"));
    echoed["id"] = json!("prt_file");
    echoed["messageID"] = json!(user);
    echoed["sessionID"] = json!("ses_1");
    let events = [
        json!({"type":"message.updated","properties":{"sessionID":"ses_1","info":{"id":user,"sessionID":"ses_1","role":"user","time":{"created":101}}}}),
        json!({"type":"message.part.updated","properties":{"sessionID":"ses_1","part":echoed}}),
        json!({"type":"message.part.updated","properties":{"sessionID":"ses_1","part":{"id":"prt_u","sessionID":"ses_1","messageID":user,"type":"text","text":sent["parts"][0]["text"]}}}),
        json!({"type":"message.updated","properties":{"sessionID":"ses_1","info":{"id":"msg_a","sessionID":"ses_1","role":"assistant","parentID":user,"providerID":"p","modelID":"m","time":{"created":101}}}}),
        json!({"type":"message.part.updated","properties":{"sessionID":"ses_1","part":{"id":"prt_a","sessionID":"ses_1","messageID":"msg_a","type":"text","text":"answer"}}}),
        json!({"type":"message.part.updated","properties":{"sessionID":"ses_1","part":{
            "id":"prt_tool","messageID":"msg_a","type":"tool","callID":"call_1","tool":"read",
            "state":{"status":"completed","input":{},"output":"public result","attachments":[{"type":"file","url":"file:///private-tool-image"}]}}}}),
        json!({"type":"permission.asked","properties":{"id":"perm_1","sessionID":"ses_1","permission":"bash","patterns":["*"]}}),
    ];
    for event in events {
        events_tx.send(event.to_string()).await.unwrap();
    }
    let (decision, options) = next_decision(&sink, None).await;
    assert_eq!(options, [answer::ALLOW_ONCE, answer::DENY]);
    session.answer(decision, vote(answer::ALLOW_ONCE)).await.unwrap();
    assert_eq!(requests.recv().await.unwrap(), ("permission/perm_1/reply".into(), json!({"reply":"once"})));
    events_tx.send(json!({"type":"permission.asked","properties":{"id":"perm_2","sessionID":"ses_1","permission":"bash","patterns":["*"],"always":["*"]}}).to_string()).await.unwrap();
    let (decision2, options) = next_decision(&sink, Some(decision)).await;
    assert_eq!(options, [answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY]);
    session.answer(decision2, vote(answer::ALLOW_SESSION)).await.unwrap();
    assert_eq!(requests.recv().await.unwrap(), ("permission/perm_2/reply".into(), json!({"reply":"always"})));
    events_tx.send(json!({"type":"session.idle","properties":{"sessionID":"ses_1"}}).to_string()).await.unwrap();
    session.wait_idle().await.unwrap();
    let dom = sink.dom();
    let file = dom.iter().find(|n| n.str_attr("x-part") == Some("prt_file")).unwrap();
    assert_eq!(file.text, omgui_journal::shared::FILE_PART_PLACEHOLDER);
    let native: Value = serde_json::from_str(file.str_attr("x-omgui-host-opencode-file").unwrap()).unwrap();
    assert_eq!(native["url"], echoed["url"]);
    assert!(file.attrs.iter().all(|(key, v)| !format!("{v:?}").contains("private-image") || omgui_core_api::schema::is_host_only_attr(key)));
    let record = dom.iter().find(|n| n.kind == K::Ext && n.str_attr(attr::TYPE) == Some("message")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&record.text).unwrap()["parentID"], user.as_str());
    assert_eq!(omgui_journal::shared::shared_text(record.kind, &record.attrs, &record.text), "{}");
    let call = dom.iter().find(|n| n.kind == K::Call).unwrap();
    assert!(call.str_attr("x-oc").unwrap().contains("private-tool-image"));
    for (node, field) in [(call, "x-oc"), (file, "x-part"), (record, "x-message")] {
        assert!(node.attr(field).is_some());
        assert!(!omgui_core_api::schema::is_shared_field(node.kind, field, true));
    }
    assert!(dom.iter().any(|n| omgui_journal::shared::shared_text(n.kind, &n.attrs, &n.text) == "public result"));
    let turn = dom.iter().find(|n| n.kind == K::Turn).unwrap();
    assert_eq!((turn.str_attr(attr::ID), turn.str_attr(attr::STATUS)), (Some(user.as_str()), Some("done")));
    let texts: Vec<_> = dom.children_of_kind(turn.id, K::Message).map(|n| (n.str_attr(attr::ID).unwrap(), n.text.as_str())).collect();
    assert_eq!(texts, [("prt_u", "hello"), ("prt_a", "answer")], "the sent prompt binds to its native part");
    let user_message = dom.children_of_kind(turn.id, K::Message).find(|node| node.is_user_message()).unwrap();
    assert_eq!(user_message.str_attr(attr::APP_CONTEXT), Some("Board digest"));
    assert!(!omgui_core_api::schema::is_shared_field(user_message.kind, attr::APP_CONTEXT, true));

    session.send(Prompt { text: "again".into(), ..Prompt::default() }).await.unwrap();
    assert_eq!(requests.recv().await.unwrap().0, "session/ses_1/prompt_async");
    session.interrupt().await.unwrap();
    assert_eq!(requests.recv().await.unwrap().0, "session/ses_1/abort");
    assert_eq!(sink.dom().iter().filter(|n| n.kind == K::Turn).last().unwrap().str_attr(attr::STATUS), Some("cancelled"));

    session.send(Prompt { text: "one more".into(), ..Prompt::default() }).await.unwrap();
    assert_eq!(session.state(), SessionState::Running);
    let (idle, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(session.wait_idle(), async {
            drop(events_tx);
            session.wait_closed().await;
        })
    }).await.unwrap();
    assert_eq!(idle.unwrap_err().code, omgui_util_api::error::Errc::Closed);
    assert_eq!(session.state(), SessionState::Closed);
    session.shutdown().await.unwrap();
    server.abort();
}

#[tokio::test]
async fn usage_is_reported_only_when_the_server_shares_its_provider_settings() {
    const TEST: &str = "usage_is_reported_only_when_the_server_shares_its_provider_settings";
    const AGENT: &str = "OMGUI_OPENCODE_USAGE_TEST_AGENT";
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
        let calls: Vec<_> = reported.iter().map(|line| (&line["id"], &line["model"], &line["input_tokens"])).collect();
        assert_eq!(calls, [(&json!("opencode:shared"), &json!("claude-haiku"), &json!(10))]);
        return;
    };
    let log = std::path::PathBuf::from(agent).join("tokenmunchers/external-usage.jsonl");
    for (step, status) in [("refused", StatusCode::INTERNAL_SERVER_ERROR), ("shared", StatusCode::OK)] {
        let (base, server, events, mut requests) = serve_with(status).await;
        let config = SessionConfig { session_id: "app_1".into(), cwd: "/work".into(), report_usage: true, ..SessionConfig::default() };
        let session = OpenCodeAdapter::new(base).start(config, Arc::new(MemorySink::new())).await.unwrap();
        session.send(Prompt { text: "hello".into(), ..Prompt::default() }).await.unwrap();
        let sent = loop {
            let (path, body) = requests.recv().await.unwrap();
            if path.ends_with("prompt_async") { break body; }
        };
        for event in [
            json!({"type":"message.updated","properties":{"sessionID":"ses_1","info":{"id":"msg_a","sessionID":"ses_1","role":"assistant",
                "parentID":sent["messageID"],"providerID":"anthropic","modelID":"claude-haiku","time":{"created":101}}}}),
            json!({"type":"message.part.updated","properties":{"sessionID":"ses_1","part":{"id":step,"sessionID":"ses_1","messageID":"msg_a",
                "type":"step-finish","tokens":{"input":10,"output":5,"reasoning":0,"cache":{"read":0,"write":0}}}}}),
            json!({"type":"session.idle","properties":{"sessionID":"ses_1"}}),
        ] {
            events.send(event.to_string()).await.unwrap();
        }
        session.wait_idle().await.unwrap();
        session.shutdown().await.unwrap();
        server.abort();
    }
    let lines = || std::fs::read_to_string(&log).unwrap_or_default();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !lines().ends_with('\n') { tokio::time::sleep(std::time::Duration::from_millis(10)).await; }
    }).await.expect("usage is reported");
}

mod owned_server {
    use super::*;
    use omgui_base_api::delegation::AccessLevel;
    use omgui_harness_runtime::qualification::{self, Os, Profile, Versions};
    use omgui_harness_runtime::LevelStatus;
    use omgui_util_api::error::Errc;
    use serde_json::Value;
    use std::path::{Path, PathBuf};

    const CAVEAT: &str = "OpenCode's native permission config is not guaranteed to enforce the requested access.";
    const VERSION: &str = "1.19.6";
    const UNLISTED: &str = "1.19.7";
    const ACCESS: &[AccessLevel] = &AccessLevel::ALL;

    const FAKE_SERVER: &str = r#"
import base64, hashlib, http.server, json, os, sys, threading, queue, time
HERE = os.path.dirname(os.path.abspath(__file__))
LOG = os.path.join(HERE, "requests.jsonl")
SESSIONS = os.path.join(os.environ.get("XDG_DATA_HOME", HERE), "sessions.json")
RULES = SESSIONS + ".rules"
def permissions():
    try:
        with open(RULES) as f: return json.load(f)
    except Exception: return {}
def mode(name):
    return os.path.exists(os.path.join(HERE, name))
if "--version" in sys.argv:
    print("1.19.6")
    sys.exit(0)
if mode("bad_url"):
    sys.stdout.write("opencode server listening on http://127.0.0.1:not-a-port SECRET-STDOUT\n")
    sys.stdout.flush()
    time.sleep(30)
    sys.exit(0)
if mode("exit_early"):
    sys.stderr.write("SECRET-STDERR\n")
    sys.stderr.flush()
    sys.exit(1)
def log(entry):
    with open(LOG, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")
def fingerprint(text):
    return hashlib.sha256(text.encode()).hexdigest() if text else None
password = os.environ.get("OPENCODE_SERVER_PASSWORD", "")
expected = "Basic " + base64.b64encode(("opencode:" + password).encode()).decode()
safe_env = {k: v for k, v in os.environ.items() if k.startswith(("OPENCODE_", "XDG_", "TMP", "TEMP")) and "PASSWORD" not in k and "AUTH" not in k}
safe_env["OPENCODE_SERVER_PASSWORD_SHA256"] = fingerprint(password)
safe_env["OPENCODE_SERVER_PASSWORD_LEN"] = str(len(password))
log({"event": "start", "argv": sys.argv[1:], "cwd": os.getcwd(), "env": safe_env, "pid": os.getpid()})
try:
    with open(SESSIONS) as f: sessions = set(json.load(f))
except Exception:
    sessions = set()
lock = threading.Lock()
queues = []
def remember(sid):
    with lock:
        sessions.add(sid)
        with open(SESSIONS, "w") as f: json.dump(sorted(sessions), f)
class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *args): pass
    def reply(self, code, body):
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def handle_any(self):
        method = self.command
        length = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(length) if length else b""
        try: body = json.loads(raw) if raw else None
        except Exception: body = raw.decode("utf-8", "replace")
        auth = self.headers.get("Authorization")
        log({"event": "request", "method": method, "path": self.path, "auth_ok": auth == expected, "auth_sha256": fingerprint(auth), "body": body})
        if auth != expected and not mode("no_auth"):
            return self.reply(401, {"error": "unauthorized", "detail": "Authorization: " + str(auth) + " password=" + password})
        path = self.path.split("?")[0]
        if method == "GET" and path == "/global/health":
            if mode("hang_health"):
                time.sleep(30)
            if mode("error_body"):
                return self.reply(500, {"error": "password=" + password, "header": "Authorization: " + str(auth)})
            return self.reply(200, {"healthy": True, "version": "1.19.6"})
        if method == "GET" and path == "/config/providers":
            return self.reply(200, {"providers": []})
        if method == "GET" and path == "/config":
            return self.reply(200, json.loads(os.environ.get("OPENCODE_CONFIG_CONTENT") or "{}"))
        if method == "GET" and path == "/event":
            q = queue.Queue()
            with lock: queues.append(q)
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()
            try:
                self.wfile.write(b": connected\n\n"); self.wfile.flush()
                while True:
                    try: item = q.get(timeout=0.2)
                    except queue.Empty:
                        continue
                    self.wfile.write(("data: " + json.dumps(item) + "\n\n").encode()); self.wfile.flush()
            except Exception:
                return
        if method == "POST" and path == "/session":
            if mode("hang_session"):
                time.sleep(30)
            remember("ses_1")
            return self.reply(200, {"id": "ses_1", "time": {"created": 100}, "directory": os.getcwd()})
        if path.startswith("/session/"):
            rest = path[len("/session/"):]
            sid = rest.split("/")[0]
            with lock: known = sid in sessions
            if not known:
                return self.reply(404, {"error": {"message": "session not found"}})
            if method == "GET" and rest == sid:
                return self.reply(200, {"id": sid, "time": {"created": 100}, "permission": permissions().get(sid)})
            if method == "PATCH" and rest == sid:
                rules = permissions()
                rules[sid] = (rules.get(sid) or []) + body["permission"]
                with open(RULES, "w") as f: json.dump(rules, f)
                return self.reply(200, {"id": sid, "permission": rules[sid]})
            if method == "POST" and rest == sid + "/fork":
                remember("ses_fork")
                return self.reply(200, {"id": "ses_fork", "time": {"created": 100}})
            if method == "POST" and rest == sid + "/prompt_async":
                with lock:
                    for q in queues:
                        q.put({"type": "permission.asked", "properties": {"id": "perm_1", "sessionID": sid, "permission": "bash", "patterns": ["*"], "always": ["*"]}})
                return self.reply(200, {})
            return self.reply(200, {"id": sid})
        if method == "POST" and path == "/mcp" and mode("mcp_failed"):
            return self.reply(200, {body["name"]: {"status": "failed", "error": "refused"}})
        if method == "DELETE" and path.startswith("/mcp/") and mode("hang_revoke"):
            time.sleep(30)
        return self.reply(200, {})
    do_GET = do_POST = do_DELETE = do_PATCH = handle_any
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
port = server.server_address[1]
sys.stdout.write("opencode server listening on http://127.0.0.1:%d\n" % port)
sys.stdout.flush()
log({"event": "listening", "port": port, "pid": os.getpid()})
server.serve_forever()
"#;

    fn cli(version: &str) -> (tempfile::TempDir, OpenCodeAdapter, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli_reporting(dir.path(), version);
        (dir, OpenCodeAdapter::with_executable(&exe), exe)
    }

    fn fake_cli_reporting(dir: &Path, version: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("fake.py"), FAKE_SERVER.replacen(VERSION, version, 1)).unwrap();
        #[cfg(windows)]
        let (name, script) = ("opencode.cmd", format!("@echo off\r\npython \"{}\" %*\r\n", dir.join("fake.py").display()));
        #[cfg(not(windows))]
        let (name, script) = ("opencode", format!("#!/bin/sh\nexec python3 \"{}\" \"$@\"\n", dir.join("fake.py").display()));
        let path = omgui_fs::testing::fixture_file(dir.join(name), script);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn entries(dir: &Path) -> Vec<Value> {
        std::fs::read_to_string(dir.join("requests.jsonl")).unwrap_or_default()
            .lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
    }

    fn wait_for(f: impl Fn() -> bool) -> bool {
        for _ in 0..200 {
            if f() { return true; }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        false
    }

    fn launches<const N: usize>(log: &[Value]) -> ([&Value; N], [u64; N]) {
        let starts: Vec<_> = log.iter().filter(|e| e["event"] == "start").collect();
        let ports: Vec<_> = log.iter().filter(|e| e["event"] == "listening").map(|e| e["port"].as_u64().unwrap()).collect();
        (starts.try_into().unwrap(), ports.try_into().unwrap())
    }

    fn health_before_mcp(log: &[Value], require_auth: bool) -> Vec<&Value> {
        let requests: Vec<_> = log.iter().filter(|e| e["event"] == "request").collect();
        let health = requests.iter().position(|e| e["path"] == "/global/health" && (!require_auth || e["auth_ok"] == true)).expect("health probe");
        let mcp = requests.iter().position(|e| e["method"] == "POST" && e["path"] == "/mcp").expect("mcp registration");
        assert!(health < mcp, "health must precede MCP registration");
        requests
    }

    static CANDIDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    type CandidateGuard = (qualification::CandidateGuard, tokio::sync::MutexGuard<'static, ()>);

    async fn candidate_for(caller: bool) -> CandidateGuard {
        let lock = CANDIDATE_LOCK.lock().await;
        let profile = qualification::install_candidate(Profile {
            harness: "opencode", agent: None, os: Os::current(), versions: Versions::Exact(VERSION.into()),
            target: ACCESS, caller, auto_approval: false, usage: false, evidence: "#1295 (test)",
        });
        (profile, lock)
    }

    async fn owned_adapter() -> (CandidateGuard, tempfile::TempDir, OpenCodeAdapter) {
        let guard = candidate_for(true).await;
        let (dir, adapter, _) = cli(VERSION);
        (guard, dir, adapter)
    }

    fn private_config(dir: &Path, session: &str, access: impl Into<Option<AccessLevel>>) -> SessionConfig {
        SessionConfig {
            session_id: session.into(), cwd: dir.into(), delegated_access: access.into(),
            private_dir: Some(dir.join(format!("private-{session}"))), ..SessionConfig::default()
        }
    }

    fn caller_config(dir: &Path) -> SessionConfig {
        let env = [("XDG_DATA_HOME".to_owned(), dir.to_string_lossy().into_owned())].into();
        SessionConfig { env, private_dir: None, ..loa_config(dir, "caller", None) }
    }

    fn loa_config(dir: &Path, session: &str, access: Option<AccessLevel>) -> SessionConfig {
        SessionConfig { mcp_servers: mcp_loa(Default::default()), ..private_config(dir, session, access) }
    }

    #[tokio::test]
    async fn owned_session_spawns_isolated_authenticated_server_and_registers_loa_after_health() {
        let (_guard, dir, adapter) = owned_adapter().await;
        adapter.ensure_capabilities().await;
        assert_eq!(adapter.delegation_access(), ACCESS);
        assert_eq!(adapter.interop_restriction(), None);
        assert_eq!(adapter.caller_restriction(), None);

        let mut config = loa_config(dir.path(), "child", Some(AccessLevel::ReadOnly));
        config.env.insert("OPENCODE_TEST_SECRET".into(), "must-not-pass".into());
        let session = adapter.start(config, Arc::new(MemorySink::new())).await.unwrap();
        let log = entries(dir.path());
        let ([start], _) = launches::<1>(&log);
        let env = &start["env"];
        assert_eq!(start["argv"], json!(["serve", "--port", "0", "--hostname", "127.0.0.1"]));
        assert_eq!(env["OPENCODE_SERVER_USERNAME"], "opencode");
        assert!(env.get("OPENCODE_SERVER_PASSWORD").is_none(), "raw password is not logged");
        assert!(env["OPENCODE_SERVER_PASSWORD_LEN"].as_str().unwrap().parse::<usize>().unwrap() >= 32);
        assert_eq!(env["OPENCODE_SERVER_PASSWORD_SHA256"].as_str().unwrap().len(), 64);
        assert_eq!(env["OPENCODE_PURE"], "1");
        assert_eq!(env["OPENCODE_DISABLE_PROJECT_CONFIG"], "1");
        assert_eq!(env["OPENCODE_DISABLE_AUTOUPDATE"], "true");
        for key in ["OPENCODE_CONFIG_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "TMPDIR", "OPENCODE_TEST_HOME"] {
            assert!(env[key].as_str().unwrap().contains("private-child"), "{key}={}", env[key]);
        }
        let permission: Value = serde_json::from_str(env["OPENCODE_CONFIG_CONTENT"].as_str().unwrap()).unwrap();
        let policy = permission["permission"].as_object().unwrap();
        assert_eq!(policy.keys().next().map(String::as_str), Some("*"), "restrictive wildcard comes first");
        for key in ["*", "edit", "write", "bash", "webfetch", "websearch", "external_directory", "mcp_*", "loa_*"] {
            assert_eq!(policy[key], json!("deny"), "{key}");
        }
        assert_eq!(policy["read"], json!("allow"));
        assert!(env.get("OPENCODE_TEST_SECRET").is_none(), "session env is not passed through");
        assert!(env.get("XDG_CONFIG_HOME").is_some());

        let requests = health_before_mcp(&log, true);
        let unauthenticated: Vec<_> = requests.iter().filter(|e| e["auth_ok"] != true).collect();
        assert_eq!(unauthenticated.len(), 1, "only the pre-session auth probe is unauthenticated: {requests:?}");
        assert_eq!((unauthenticated[0]["method"].as_str(), unauthenticated[0]["path"].as_str()), (Some("GET"), Some("/global/health")));
        futures::future::try_join(session.shutdown(), session.shutdown()).await.unwrap();
        let deletes: Vec<_> = entries(dir.path()).into_iter().filter(|e| e["method"] == "DELETE" && e["path"] == "/mcp/loa").collect();
        assert_eq!(deletes.len(), 1, "registered MCP server is revoked on close");
    }

    #[tokio::test]
    async fn concurrent_owned_sessions_in_one_directory_get_distinct_servers_and_credentials() {
        let (_guard, dir, adapter) = owned_adapter().await;
        let a = adapter.start(private_config(dir.path(), "a", AccessLevel::Full), Arc::new(MemorySink::new())).await.unwrap();
        let b = adapter.start(private_config(dir.path(), "b", AccessLevel::Full), Arc::new(MemorySink::new())).await.unwrap();
        let log = entries(dir.path());
        let (starts, ports) = launches::<2>(&log);
        let passwords = starts.map(|e| e["env"]["OPENCODE_SERVER_PASSWORD_SHA256"].as_str().unwrap());
        assert_ne!(passwords[0], passwords[1]);
        assert_ne!(ports[0], ports[1]);
        a.shutdown().await.unwrap();
        b.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn closing_an_owned_session_kills_its_server_and_removes_private_state() {
        let (_guard, dir, adapter) = owned_adapter().await;
        let config = private_config(dir.path(), "close", AccessLevel::Ask);
        let private = config.private_dir.clone().unwrap();
        let session = adapter.start(config, Arc::new(MemorySink::new())).await.unwrap();
        let (_, [port]) = launches::<1>(&entries(dir.path()));
        assert!(std::net::TcpStream::connect(("127.0.0.1", port as u16)).is_ok());
        assert!(private.join("opencode").exists());
        session.shutdown().await.unwrap();
        assert!(private.join("opencode").join("data").exists(), "native history is kept across restarts");
        for transient in ["tmp", "cache", "state"] {
            assert!(!private.join("opencode").join(transient).exists(), "transient state {transient} is removed on close");
        }
        assert!(wait_for(|| std::net::TcpStream::connect(("127.0.0.1", port as u16)).is_err()), "the server process is stopped");
    }

    #[tokio::test]
    async fn resume_starts_a_fresh_server_with_fresh_credentials() {
        let (_guard, dir, adapter) = owned_adapter().await;
        let config = loa_config(dir.path(), "resume", Some(AccessLevel::Ask));
        resume_owned(&adapter, &config).await;
    }

    async fn resume_owned(adapter: &OpenCodeAdapter, config: &SessionConfig) -> (omgui_core_api::Dom, Arc<MemorySink>) {
        let dir = &config.cwd;
        let sink = Arc::new(MemorySink::new());
        let session = adapter.start(config.clone(), sink.clone()).await.unwrap();
        let before = entries(dir);
        let ([first], _) = launches::<1>(&before);
        let dom = sink.dom();
        session.shutdown().await.unwrap();
        assert!(config.private_dir.as_ref().unwrap().join("opencode/data").exists(), "history is kept across restarts");
        let planted = config.private_dir.as_ref().unwrap().join("opencode/home/.opencode");
        std::fs::create_dir_all(&planted).unwrap();
        let resumed = adapter.resume(config.clone(), &dom, sink.clone()).await.unwrap();
        assert!(!planted.exists(), "a session cannot leave OpenCode settings for its next launch");
        let log = entries(dir);
        let (starts, _) = launches::<2>(&log);
        assert_ne!(starts[0]["env"]["OPENCODE_SERVER_PASSWORD_SHA256"], starts[1]["env"]["OPENCODE_SERVER_PASSWORD_SHA256"]);
        assert_ne!(starts[0]["pid"], starts[1]["pid"]);
        assert_ne!(first["env"]["OPENCODE_SERVER_PASSWORD_SHA256"], starts[1]["env"]["OPENCODE_SERVER_PASSWORD_SHA256"]);
        let second_start = log.iter().rposition(|e| e["event"] == "listening").unwrap();
        let after = health_before_mcp(&log[second_start..], false);
        assert!(after.iter().any(|e| e["path"] == "/session/ses_1" && e["auth_ok"] == true), "resumed session found in kept data");
        resumed.shutdown().await.unwrap();
        (dom, sink)
    }

    #[tokio::test]
    async fn delegated_permission_asked_answers_without_always_below_full() {
        let (_guard, dir, adapter) = owned_adapter().await;
        let sink = Arc::new(MemorySink::new());
        let config = private_config(dir.path(), "perm", AccessLevel::Edits);
        let session = adapter.start(config, sink.clone()).await.unwrap();
        session.send(Prompt { text: "run".into(), ..Prompt::default() }).await.unwrap();
        let (decision, options) = next_decision(&sink, None).await;
        assert_eq!(options, [answer::ALLOW_ONCE, answer::DENY], "always is not offered to delegated sessions below Full");
        let err = session.answer(decision, vote(answer::ALLOW_SESSION)).await.unwrap_err();
        assert_eq!(err.code, Errc::InvalidArgument);
        session.answer(decision, vote(answer::ALLOW_ONCE)).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().any(|e| e["method"] == "POST" && e["path"] == "/permission/perm_1/reply" && e["body"]["reply"] == "once")));
        session.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn edits_allows_workspace_file_creation_and_writing_while_bash_still_asks() {
        let dir = tempfile::tempdir().unwrap();
        for (session, access, edit, bash) in [
            ("edits-perm", AccessLevel::Edits, "allow", "ask"),
            ("ask-perm", AccessLevel::Ask, "ask", "ask"),
            ("ro-perm", AccessLevel::ReadOnly, "deny", "deny"),
            ("full-perm", AccessLevel::Full, "allow", "allow"),
        ] {
            let config = private_config(dir.path(), session, access);
            let mut cmd = tokio::process::Command::new(dir.path().join("opencode"));
            omgui_harness_opencode::configure_isolated(&mut cmd, &config).unwrap();
            let raw = cmd.as_std().get_envs().find(|(key, _)| *key == "OPENCODE_CONFIG_CONTENT").and_then(|(_, value)| value).unwrap();
            let policy = &serde_json::from_str::<Value>(&raw.to_string_lossy()).unwrap()["permission"];
            for key in ["edit", "write"] {
                assert_eq!(policy[key], edit, "{access:?} {key}");
            }
            assert_eq!(policy["bash"], bash, "{access:?}");
            if access != AccessLevel::Full {
                assert_eq!(policy["read"], "allow", "{access:?}");
            }
        }
    }

    #[tokio::test]
    async fn external_url_sessions_remain_restricted_and_default_adapters_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let external = OpenCodeAdapter::new("http://127.0.0.1:4096");
        assert_eq!(external.interop_restriction(), Some("OpenCode shares MCP registrations by directory, not by session."));
        assert!(external.caller_restriction().is_some());
        assert!(external.delegation_access().is_empty());
        assert!(!external.can_be_delegation_target());
        let support = external.delegation_support();
        assert!(support.allowed(true).is_empty());
        assert_eq!(support.status(AccessLevel::Full), &LevelStatus::Unsupported { reason: "requires an OMGUI-owned OpenCode server".into() });
        let missing = OpenCodeAdapter::with_executable(dir.path().join("not-installed"));
        missing.ensure_capabilities().await;
        assert!(missing.delegation_access().is_empty());
        assert!(missing.delegation_reason().is_some());
        assert!(!missing.can_be_delegation_target());
        let malformed = OpenCodeAdapter::with_executable(fake_cli_reporting(&dir.path().join("old"), "not-a-version"));
        malformed.ensure_capabilities().await;
        assert_eq!(malformed.interop_restriction(), None);
        assert!(malformed.caller_restriction().is_some());
        assert!(!malformed.can_be_delegation_target());
        assert!(malformed.delegation_support().allowed(true).is_empty());
        assert!(malformed.delegation_reason().unwrap().contains("Could not identify the OpenCode version"));
    }

    #[tokio::test]
    async fn delegation_support_reflects_profile_opt_in_and_unlisted_versions() {
        let dir = tempfile::tempdir().unwrap();
        {
            let _guard = candidate_for(true).await;
            let adapter = OpenCodeAdapter::with_executable(fake_cli_reporting(dir.path(), VERSION));
            adapter.ensure_capabilities().await;
            let support = adapter.delegation_support();
            assert_eq!(support.allowed(false), ACCESS.to_vec());
            assert_eq!(support.admit(AccessLevel::Full, false), Ok(None));
        }
        let _lock = CANDIDATE_LOCK.lock().await;
        let adapter = OpenCodeAdapter::with_executable(fake_cli_reporting(dir.path(), UNLISTED));
        assert!(adapter.delegation_support().allowed(true).is_empty(), "unprobed owned OpenCode advertises nothing");
        adapter.ensure_capabilities().await;
        let support = adapter.delegation_support();
        for level in AccessLevel::ALL {
            assert_eq!(support.status(level), &LevelStatus::Unverified { caveat: CAVEAT.into(), effective: level }, "{level:?}");
        }
        assert!(support.allowed(false).is_empty());
        assert_eq!(support.allowed(true), ACCESS.to_vec());
        assert!(support.admit(AccessLevel::ReadOnly, false).is_err());
        assert_eq!(support.admit(AccessLevel::ReadOnly, true), Ok(Some(CAVEAT.into())));
        assert_eq!(adapter.interop_restriction(), None);
        assert_eq!(adapter.delegation_reason(), None);
        assert!(adapter.delegation_access().is_empty(), "default-off projection keeps unverified levels out");
    }

    async fn unsupported(adapter: &OpenCodeAdapter, config: SessionConfig, expected: &str) -> String {
        let dir = config.cwd.clone();
        let err = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, Errc::Unsupported);
        assert!(err.message.contains(expected), "{}", err.message);
        assert!(!entries(&dir).iter().any(|e| e["event"] == "start"), "rejected launch spawned a server");
        err.message
    }

    #[tokio::test]
    async fn unverified_owned_delegation_requires_opt_in_and_matching_caveat() {
        let _lock = CANDIDATE_LOCK.lock().await;
        let (dir, adapter, _) = cli(UNLISTED);
        let mut config = private_config(dir.path(), "unverified", AccessLevel::ReadOnly);
        unsupported(&adapter, config.clone(), "target_access_unsupported").await;
        config.allow_unverified = true;
        config.delegated_caveat = Some(CAVEAT.into());
        let session = adapter.start(config, Arc::new(MemorySink::new())).await.unwrap();
        session.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cold_owned_target_is_discoverable_without_external_server() {
        let _guard = candidate_for(true).await;
        let (_dir, adapter, exe) = cli(VERSION);
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let adapter = adapter.with_base(format!("http://{closed}"));
        assert!(adapter.can_be_delegation_target(), "owned adapter is probeable before qualification");
        assert_eq!(adapter.interop_restriction(), None);
        assert!(adapter.delegation_support().allowed(true).is_empty(), "nothing advertised before the probe");
        assert!(adapter.delegation_access().is_empty());
        assert_eq!(adapter.delegation_reason(), None);
        let availability = adapter.availability().await;
        assert_eq!(availability.status, AvailabilityStatus::Ready, "{availability:?}");
        assert_eq!(availability.executable.as_deref(), Some(exe.as_path()));
        assert_eq!(availability.version.as_deref(), Some(VERSION));
        assert_eq!(adapter.delegation_support().allowed(false), ACCESS.to_vec(), "probe verifies the candidate CLI");
        assert!(adapter.can_be_delegation_target());
    }

    #[tokio::test]
    async fn target_only_candidate_allows_targets_but_restricts_caller() {
        let _guard = candidate_for(false).await;
        let (dir, adapter, _) = cli(VERSION);
        adapter.ensure_capabilities().await;
        assert_eq!(adapter.delegation_access(), ACCESS);
        assert!(adapter.can_be_delegation_target());
        assert_eq!(adapter.interop_restriction(), None);
        assert_eq!(adapter.caller_restriction(), Some("OpenCode shares MCP registrations by directory, not by session."));
        let config = loa_config(dir.path(), "caller", None);
        unsupported(&adapter, config, "shares MCP registrations").await;
    }

    #[tokio::test]
    async fn failed_probe_clears_cached_qualification_and_launch_uses_launch_time_probe() {
        let _guard = candidate_for(true).await;
        let (dir, adapter, exe) = cli(VERSION);
        adapter.ensure_capabilities().await;
        assert_eq!(adapter.delegation_access(), ACCESS);
        std::fs::remove_file(&exe).unwrap();
        adapter.ensure_capabilities().await;
        assert!(adapter.delegation_access().is_empty(), "failed probe clears stale access");
        assert!(adapter.delegation_reason().is_some());
        let err = adapter.start(private_config(dir.path(), "gone", AccessLevel::ReadOnly), Arc::new(MemorySink::new())).await.err().unwrap();
        assert!(err.message.contains("not available"), "{}", err.message);
    }

    async fn startup_error(dir: &Path, adapter: &OpenCodeAdapter, mode: &str, id: &str, code: Errc, expected: &str) -> (PathBuf, String) {
        std::fs::write(dir.join(mode), "").unwrap();
        let config = private_config(dir, id, AccessLevel::ReadOnly);
        let store = config.private_dir.as_ref().unwrap().join("opencode");
        let err = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, code, "{mode}");
        assert_eq!(err.message, expected, "{mode}");
        (store, err.message)
    }

    #[tokio::test]
    async fn owned_launch_rejects_a_server_that_accepts_unauthenticated_requests() {
        let (_guard, dir, adapter) = owned_adapter().await;
        let (store, _) = startup_error(dir.path(), &adapter, "no_auth", "noauth", Errc::Protocol, "the owned OpenCode server did not require authentication").await;
        let log = entries(dir.path());
        let (_, [port]) = launches::<1>(&log);
        assert!(!log.iter().any(|e| e["method"] == "POST" && e["path"] == "/session"), "no session data is sent");
        assert!(!log.iter().any(|e| e["method"] == "POST" && e["path"] == "/mcp"), "no MCP registration is sent");
        assert!(!log.iter().any(|e| e["path"] == "/event"), "no event stream is opened");
        assert!(wait_for(|| !store.exists()), "failed startup removes the private store");
        assert!(wait_for(|| std::net::TcpStream::connect(("127.0.0.1", port as u16)).is_err()), "the unauthenticated server is stopped");
    }

    #[tokio::test]
    async fn versions_without_startup_isolation_are_unsupported_targets() {
        let _guard = candidate_for(true).await;
        let (dir, adapter, _) = cli("1.19.5");
        adapter.ensure_capabilities().await;
        let support = adapter.delegation_support();
        for level in AccessLevel::ALL {
            assert!(matches!(support.status(level), LevelStatus::Unsupported { reason } if reason.contains("isolation") && reason.contains("1.19.6")), "{level:?}");
        }
        assert!(support.allowed(true).is_empty());
        assert!(adapter.delegation_access().is_empty());
        assert!(adapter.delegation_reason().unwrap().contains("1.19.6"));
        assert!(!adapter.can_be_delegation_target());
        assert!(adapter.caller_restriction().is_some());
        let mut config = private_config(dir.path(), "old", AccessLevel::ReadOnly);
        config.allow_unverified = true;
        config.delegated_caveat = Some(CAVEAT.into());
        let message = unsupported(&adapter, config, "target_access_unsupported").await;
        assert!(message.contains("1.19.6"), "{message}");
    }

    #[tokio::test]
    async fn external_sessions_on_an_executable_adapter_still_fork_natively() {
        use omgui_harness_api::Feature;
        let (dir, adapter, _) = cli(VERSION);
        let (base, server, events_tx, mut requests) = serve().await;
        let adapter = adapter.with_base(base);
        assert!(adapter.capabilities().has(Feature::Fork), "the adapter still serves forkable external sessions");
        let sink = Arc::new(MemorySink::new());
        let config = SessionConfig { session_id: "external".into(), cwd: "/work".into(), model: Some("p/m".into()), ..SessionConfig::default() };
        let session = adapter.start(config.clone(), sink.clone()).await.unwrap();
        assert_eq!(requests.recv().await.unwrap().0, "session");
        assert!(!entries(dir.path()).iter().any(|e| e["event"] == "start"), "an ordinary external session spawns no owned server");
        let dom = sink.dom();
        assert!(adapter.prepare_fork(&dom).unwrap().is_empty(), "external sessions prepare a native fork");
        let forked = adapter.fork(config, &dom, Arc::new(MemorySink::from_dom(dom.clone()))).await.unwrap();
        assert_eq!(requests.recv().await.unwrap(), ("session/ses_1/fork".into(), json!({})));
        forked.shutdown().await.unwrap();
        session.shutdown().await.unwrap();
        drop(events_tx);
        server.abort();
    }

    #[tokio::test]
    async fn owned_launch_refuses_workspace_startup_files() {
        let (_guard, dir, adapter) = owned_adapter().await;
        adapter.ensure_capabilities().await;
        assert!(adapter.launch_review(dir.path()).unwrap().is_empty());
        std::fs::write(dir.path().join("opencode.json"), "{}").unwrap();
        assert_eq!(adapter.launch_review(dir.path()).unwrap().len(), 1);
        let err = adapter.start(private_config(dir.path(), "review", AccessLevel::ReadOnly), Arc::new(MemorySink::new())).await.err().unwrap();
        assert!(err.message.starts_with("launch_review_required"), "{}", err.message);
        assert!(!entries(dir.path()).iter().any(|e| e["event"] == "start"), "no server spawned");
    }

    #[tokio::test]
    async fn cancelled_shutdown_and_startup_still_reap_process_and_transient_state() {
        let (_guard, dir, adapter) = owned_adapter().await;
        adapter.ensure_capabilities().await;
        let config = loa_config(dir.path(), "cancel", Some(AccessLevel::Ask));
        let private = config.private_dir.clone().unwrap();
        let session = adapter.start(config.clone(), Arc::new(MemorySink::new())).await.unwrap();
        let (_, [port]) = launches::<1>(&entries(dir.path()));
        std::fs::write(dir.path().join("hang_revoke"), "").unwrap();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(100), session.shutdown()).await;
        drop(session);
        assert!(wait_for(|| entries(dir.path()).iter().any(|e| e["method"] == "DELETE" && e["path"] == "/mcp/loa")),
            "cancelled shutdown reaches the stalled MCP revocation");
        assert!(wait_for(|| std::net::TcpStream::connect(("127.0.0.1", port as u16)).is_err()), "cancelled shutdown still stops the server");
        assert!(wait_for(|| !private.join("opencode").join("tmp").exists()), "cancelled shutdown removes transient state");
        std::fs::remove_file(dir.path().join("hang_revoke")).unwrap();

        std::fs::write(dir.path().join("hang_health"), "").unwrap();
        let cancelled = tokio::time::timeout(std::time::Duration::from_millis(300), adapter.start(private_config(dir.path(), "cancel-start", AccessLevel::Ask), Arc::new(MemorySink::new()))).await;
        assert!(cancelled.is_err(), "start hangs at health");
        assert!(wait_for(|| !dir.path().join("private-cancel-start").join("opencode").join("tmp").exists()), "cancelled startup removes transient state");
    }

    #[tokio::test]
    async fn a_caller_runs_the_users_own_opencode_and_always_asks_before_app_tools() {
        let (_guard, dir, adapter) = owned_adapter().await;
        std::fs::write(dir.path().join("opencode.json"), "{}").unwrap();
        let mut config = caller_config(dir.path());
        let ask = json!([{"permission": "loa_*", "pattern": "*", "action": "ask"}]);
        let sink = Arc::new(MemorySink::new());
        adapter.start(config.clone(), sink.clone()).await.unwrap().shutdown().await.unwrap();
        let log = entries(dir.path());
        let ([start], _) = launches::<1>(&log);
        let env = &start["env"];
        assert_eq!(env["XDG_DATA_HOME"], json!(dir.path()), "the user's own folder");
        assert_eq!(env["OPENCODE_DISABLE_AUTOUPDATE"], "true");
        for key in ["OPENCODE_CONFIG_DIR", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "OPENCODE_TEST_HOME", "OPENCODE_PURE", "OPENCODE_DISABLE_PROJECT_CONFIG"] {
            assert_eq!(env.get(key).and_then(Value::as_str).map(str::to_owned), std::env::var(key).ok(), "{key} is the user's own");
        }
        let content: Value = serde_json::from_str(env["OPENCODE_CONFIG_CONTENT"].as_str().unwrap()).unwrap();
        assert_eq!(content, json!({"permission": {"loa_*": "ask"}}));
        let requests = health_before_mcp(&log, true);
        let at = |method: &str, path: &str| requests.iter().position(|e| e["method"] == method && e["path"] == path).unwrap();
        assert!(at("PATCH", "/session/ses_1") < at("POST", "/mcp"), "asking is set before the tools exist");
        assert_eq!(requests[at("PATCH", "/session/ses_1")]["body"], json!({"permission": ask}));
        assert!(requests[at("POST", "/mcp")]["body"]["config"]["timeout"].as_u64().unwrap() > 25 * 60_000, "a delegation may wait 25 minutes");

        let dom = sink.dom();
        adapter.resume(config.clone(), &dom, sink.clone()).await.unwrap().shutdown().await.unwrap();
        assert!(adapter.prepare_fork(&dom).unwrap().is_empty());
        adapter.fork(config.clone(), &dom, Arc::new(MemorySink::from_dom(dom.clone()))).await.unwrap().shutdown().await.unwrap();
        let log = entries(dir.path());
        let patched: Vec<_> = log.iter().filter(|e| e["method"] == "PATCH").map(|e| e["path"].as_str().unwrap()).collect();
        assert_eq!(patched, ["/session/ses_1", "/session/ses_fork"], "a resumed chat keeps its rule and a fork gets its own");

        config.mcp_servers.clear();
        adapter.resume(config, &dom, sink).await.unwrap().shutdown().await.unwrap();
        let log = entries(dir.path());
        assert_eq!(log.iter().filter(|e| e["event"] == "start").count(), 4, "turning the tools off keeps the chat on its own server");
        assert_eq!(log.iter().filter(|e| e["method"] == "POST" && e["path"] == "/mcp").count(), 3);
    }

    #[tokio::test]
    async fn a_caller_that_cannot_reach_the_apps_tools_fails_and_stops_its_server() {
        let (_guard, dir, adapter) = owned_adapter().await;
        std::fs::write(dir.path().join("mcp_failed"), "").unwrap();
        let mut config = caller_config(dir.path());
        config.env.insert("OPENCODE_CONFIG_CONTENT".into(), r#"{"model":"mine"}"#.into());
        let error = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.message, "OpenCode could not connect to the app's tools");
        let log = entries(dir.path());
        let ([start], [port]) = launches::<1>(&log);
        assert_eq!(start["env"]["OPENCODE_CONFIG_CONTENT"], r#"{"model":"mine"}"#, "the user's own setting is kept");
        assert!(wait_for(|| std::net::TcpStream::connect(("127.0.0.1", port as u16)).is_err()), "the server process is stopped");
    }

    #[tokio::test]
    async fn a_chat_from_another_server_resumes_there_without_app_tools() {
        let (_guard, dir, adapter) = owned_adapter().await;
        let (base, server, events_tx, mut requests) = serve().await;
        let adapter = adapter.with_base(base);
        let sink = Arc::new(MemorySink::new());
        let config = SessionConfig { mcp_servers: Vec::new(), ..caller_config(dir.path()) };
        adapter.start(config.clone(), sink.clone()).await.unwrap().shutdown().await.unwrap();
        let dom = sink.dom();
        assert!(dom.root().unwrap().attr("x-omgui-host-opencode-owned").is_none());
        while requests.try_recv().is_ok() {}
        let resumed = adapter.resume(SessionConfig { mcp_servers: mcp_loa(Default::default()), ..config }, &dom, sink.clone()).await.unwrap();
        resumed.send(Prompt { text: "continue".into(), ..Prompt::default() }).await.unwrap();
        assert_eq!(requests.recv().await.unwrap().0, "session/ses_1/prompt_async", "no tools are registered on the shared server");
        assert!(sink.dom().root().unwrap().attr("x-omgui-host-opencode-owned").is_none());
        let (_, [port]) = launches::<1>(&entries(dir.path()));
        assert!(wait_for(|| std::net::TcpStream::connect(("127.0.0.1", port as u16)).is_err()), "the unused server is stopped");
        resumed.shutdown().await.unwrap();
        drop(events_tx);
        server.abort();
    }

    #[tokio::test]
    async fn a_delegated_session_cannot_be_forked() {
        let (_guard, dir, adapter) = owned_adapter().await;
        let config = loa_config(dir.path(), "child", Some(AccessLevel::ReadOnly));
        let sink = Arc::new(MemorySink::new());
        adapter.start(config.clone(), sink.clone()).await.unwrap().shutdown().await.unwrap();
        let dom = sink.dom();
        for err in [adapter.prepare_fork(&dom).err().unwrap(), adapter.fork(config, &dom, sink).await.err().unwrap()] {
            assert_eq!(err.code, Errc::Unsupported);
            assert!(err.message.contains("forking a delegated OpenCode session is not supported"), "{}", err.message);
        }
    }

    #[tokio::test]
    async fn owned_startup_failures_are_content_free_and_clean_private_state() {
        let _guard = candidate_for(true).await;
        for (mode, expected) in [
            ("bad_url", "OpenCode printed an unexpected server address"),
            ("exit_early", "OpenCode exited before it was listening"),
        ] {
            let (dir, adapter, _) = cli(VERSION);
            let (store, message) = startup_error(dir.path(), &adapter, mode, mode, Errc::Io, expected).await;
            for leaked in ["SECRET-STDOUT", "SECRET-STDERR", "not-a-port", "127.0.0.1"] {
                assert!(!message.contains(leaked), "{mode}: {leaked} leaked in {message}");
            }
            assert!(wait_for(|| !store.exists()), "{mode}: failed startup removes the private store");
        }
    }

    #[tokio::test]
    async fn owned_response_errors_do_not_echo_server_text() {
        let (_guard, dir, adapter) = owned_adapter().await;
        let (root, _) = startup_error(dir.path(), &adapter, "error_body", "errbody", Errc::Protocol, "GET /global/health: HTTP 500 Internal Server Error").await;
        assert!(root.join("data").exists(), "authenticated store survives a health error");
        assert!(!root.join("tmp").exists(), "failed attachment removes transient state");
    }

    #[tokio::test]
    async fn external_adapter_rejects_delegated_configs() {
        let dir = tempfile::tempdir().unwrap();
        let external = OpenCodeAdapter::new("http://127.0.0.1:9");
        let config = loa_config(dir.path(), "ext", Some(AccessLevel::ReadOnly));
        let err = external.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, Errc::Unsupported);
    }
}
