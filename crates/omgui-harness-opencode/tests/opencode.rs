use axum::extract::{Path as UrlPath, State};
use axum::response::sse::{Event as SseEvent, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_harness_api::{Answer, AvailabilityStatus, Prompt, SessionState};
use omgui_core::MemorySink;
use omgui_core_api::{ElementKind as K, attr};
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

async fn serve(fake: Fake) -> (String, tokio::task::JoinHandle<()>) {
    async fn events(State(fake): State<Fake>) -> Sse<std::pin::Pin<Box<dyn futures::Stream<Item = Result<SseEvent, Infallible>> + Send>>> {
        let stream: std::pin::Pin<Box<dyn futures::Stream<Item = Result<SseEvent, Infallible>> + Send>> = match fake.events.lock().unwrap().take() {
            Some(rx) => Box::pin(futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|data| (Ok(SseEvent::default().data(data)), rx)) })),
            None => Box::pin(futures::stream::pending()),
        };
        Sse::new(stream)
    }
    async fn record(UrlPath(path): UrlPath<String>, State(fake): State<Fake>, body: Option<Json<Value>>) -> Json<Value> {
        fake.requests.send((path, body.map_or(Value::Null, |b| b.0))).unwrap();
        Json(json!({"id":"ses_1", "time":{"created":100}, "directory":"/work"}))
    }
    let providers = json!({"providers": [
        {"id": "anthropic", "models": {"claude-haiku": {"id": "claude-haiku", "name": "Claude Haiku"}}},
        {"id": "openai", "models": {"gpt-mini": {"id": "gpt-mini"}}}
    ]});
    let router = Router::new()
        .route("/global/health", get(|| async { Json(json!({"healthy": true, "version": "1.4.2"})) }))
        .route("/config/providers", get(move || async move { Json(providers) }))
        .route("/event", get(events))
        .route("/{*path}", post(record))
        .with_state(fake);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    (format!("http://{addr}"), tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }))
}

#[tokio::test]
async fn a_session_prompts_answers_and_aborts_against_a_fake_server() {
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let down = OpenCodeAdapter::new(format!("http://{closed}")).availability().await;
    assert_eq!(down.status, AvailabilityStatus::Unreachable);
    assert!(down.detail.unwrap().contains("opencode serve"));

    let (events_tx, events_rx) = mpsc::channel(16);
    let (requests_tx, mut requests) = mpsc::unbounded_channel();
    let (base, server) = serve(Fake { events: Arc::new(Mutex::new(Some(events_rx))), requests: requests_tx }).await;
    let adapter = OpenCodeAdapter::new(base);
    let up = adapter.availability().await;
    assert_eq!(up.version.as_deref(), Some("1.4.2"), "{up:?}");
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig {
        session_id: "app_1".into(), cwd: "/work".into(), model: Some("p/m".into()),
        mcp_servers: vec![omgui_account_api::McpServerSpec {
            name: "loa".into(),
            transport: omgui_account_api::McpTransport::Http {
                url: "http://127.0.0.1:9/loa".into(),
                headers: [("Authorization".to_owned(), "Bearer loa-token".to_owned())].into(),
            },
        }],
        ..SessionConfig::default()
    };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    assert_eq!(requests.recv().await.unwrap().0, "session");
    assert_eq!(requests.recv().await.unwrap(), ("mcp".into(), json!({
        "name": "loa",
        "config": {"type": "remote", "url": "http://127.0.0.1:9/loa", "headers": {"Authorization": "Bearer loa-token"}},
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
    let decision = loop {
        if let Some(id) = sink.with_dom(|dom| dom.iter().find(|n| n.kind == K::Decision).map(|n| n.id)) {
            break id;
        }
        tokio::task::yield_now().await;
    };
    let opts = |id| sink.with_dom(|dom| dom.iter().find(|n| n.id == id).unwrap().attr(attr::OPTIONS).unwrap().str_items().map(str::to_owned).collect::<Vec<_>>());
    assert_eq!(opts(decision), [answer::ALLOW_ONCE, answer::DENY]);
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "me".into(), ..Answer::default() }).await.unwrap();
    assert_eq!(requests.recv().await.unwrap(), ("permission/perm_1/reply".into(), json!({"reply":"once"})));
    events_tx.send(json!({"type":"permission.asked","properties":{"id":"perm_2","sessionID":"ses_1","permission":"bash","patterns":["*"],"always":["*"]}}).to_string()).await.unwrap();
    let decision2 = loop {
        if let Some(id) = sink.with_dom(|dom| dom.iter().find(|n| n.kind == K::Decision && n.id != decision).map(|n| n.id)) {
            break id;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(opts(decision2), [answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY]);
    session.answer(decision2, Answer { values: vec![answer::ALLOW_SESSION.into()], by: "me".into(), ..Answer::default() }).await.unwrap();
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

mod owned_server {
    use super::*;
    use omgui_base_api::delegation::AccessLevel;
    use omgui_harness_runtime::qualification::{self, Os, Profile, Versions};
    use serde_json::Value;
    use std::path::{Path, PathBuf};

    const VERSION: &str = "1.19.6";
    const ACCESS: &[AccessLevel] = &AccessLevel::ALL;

    fn fake_python() -> &'static str {
        r#"
import base64, hashlib, http.server, json, os, sys, threading, queue, time
HERE = os.path.dirname(os.path.abspath(__file__))
LOG = os.path.join(HERE, "requests.jsonl")
SESSIONS = os.path.join(os.environ.get("XDG_DATA_HOME", HERE), "sessions.json")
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
safe_env = {k: v for k, v in os.environ.items() if "PASSWORD" not in k and "TOKEN" not in k and "SECRET" not in k and "AUTH" not in k}
safe_env["OPENCODE_SERVER_PASSWORD_SHA256"] = fingerprint(password)
safe_env["OPENCODE_SERVER_PASSWORD_LEN"] = str(len(password))
log({"event": "start", "argv": sys.argv[1:], "cwd": os.getcwd(), "env": safe_env, "pid": os.getpid()})
try:
    with open(SESSIONS) as f: sessions = set(json.load(f))
except Exception:
    sessions = set()
lock = threading.Lock()
queues = []
def save_sessions():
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
    def handle_any(self, method):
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
            with lock:
                sessions.add("ses_1")
                save_sessions()
            return self.reply(200, {"id": "ses_1", "time": {"created": 100}, "directory": os.getcwd()})
        if path.startswith("/session/"):
            rest = path[len("/session/"):]
            sid = rest.split("/")[0]
            with lock: known = sid in sessions
            if not known:
                return self.reply(404, {"error": {"message": "session not found"}})
            if method == "GET" and rest == sid:
                return self.reply(200, {"id": sid, "time": {"created": 100}})
            if method == "POST" and rest == sid + "/fork":
                with lock:
                    sessions.add("ses_fork")
                    save_sessions()
                return self.reply(200, {"id": "ses_fork", "time": {"created": 100}})
            if method == "POST" and rest == sid + "/prompt_async":
                with lock:
                    for q in queues:
                        q.put({"type": "permission.asked", "properties": {"id": "perm_1", "sessionID": sid, "permission": "bash", "patterns": ["*"], "always": ["*"]}})
                return self.reply(200, {})
            return self.reply(200, {"id": sid})
        if method == "POST" and path == "/mcp":
            return self.reply(200, {})
        if method == "DELETE" and path.startswith("/mcp/"):
            if mode("hang_revoke"):
                time.sleep(30)
            return self.reply(200, {})
        if method == "POST" and path.startswith("/permission/"):
            return self.reply(200, {})
        return self.reply(200, {})
    def do_GET(self): self.handle_any("GET")
    def do_POST(self): self.handle_any("POST")
    def do_DELETE(self): self.handle_any("DELETE")
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
port = server.server_address[1]
sys.stdout.write("opencode server listening on http://127.0.0.1:%d\n" % port)
sys.stdout.flush()
log({"event": "listening", "port": port, "pid": os.getpid()})
server.serve_forever()
"#
    }

    fn fake_cli(dir: &Path) -> PathBuf {
        fake_cli_reporting(dir, VERSION)
    }

    fn fake_cli_reporting(dir: &Path, version: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("fake.py"), fake_python().replacen(VERSION, version, 1)).unwrap();
        #[cfg(windows)]
        let (name, script) = ("opencode.cmd", format!("@echo off\r\npython \"{}\" %*\r\n", dir.join("fake.py").display()));
        #[cfg(not(windows))]
        let (name, script) = ("opencode", format!("#!/bin/sh\nexec python3 \"{}\" \"$@\"\n", dir.join("fake.py").display()));
        let path = dir.join(name);
        std::fs::write(&path, script).unwrap();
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

    fn wait_for<F: Fn() -> bool>(f: F) -> bool {
        for _ in 0..200 {
            if f() { return true; }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        false
    }

    static CANDIDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    struct CandidateGuard {
        _profile: qualification::CandidateGuard,
        _lock: tokio::sync::MutexGuard<'static, ()>,
    }

    async fn candidate_for(caller: bool) -> CandidateGuard {
        let lock = CANDIDATE_LOCK.lock().await;
        let profile = qualification::install_candidate(Profile {
            harness: "opencode", agent: None, os: Os::current(), versions: Versions::Exact(VERSION.into()),
            target: ACCESS, caller, auto_approval: false, usage: false, evidence: "#1295 (test)",
        });
        CandidateGuard { _profile: profile, _lock: lock }
    }

    async fn candidate() -> CandidateGuard {
        candidate_for(true).await
    }

    fn private_config(dir: &Path, session: &str, access: AccessLevel) -> SessionConfig {
        SessionConfig {
            session_id: session.into(), cwd: dir.into(), delegated_access: Some(access),
            private_dir: Some(dir.join(format!("private-{session}"))), ..SessionConfig::default()
        }
    }

    fn mcp_loa() -> Vec<omgui_account_api::McpServerSpec> {
        vec![omgui_account_api::McpServerSpec {
            name: "loa".into(),
            transport: omgui_account_api::McpTransport::Http {
                url: "http://127.0.0.1:9/loa".into(), headers: Default::default(),
            },
        }]
    }

    #[tokio::test]
    async fn owned_session_spawns_isolated_authenticated_server_and_registers_loa_after_health() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        adapter.ensure_capabilities().await;
        assert_eq!(adapter.delegation_access(), ACCESS);
        assert_eq!(adapter.interop_restriction(), None);
        assert_eq!(adapter.caller_restriction(), None);

        let mut config = private_config(dir.path(), "child", AccessLevel::ReadOnly);
        config.mcp_servers = mcp_loa();
        config.env.insert("OPENCODE_TEST_SECRET".into(), "must-not-pass".into());
        let sink = Arc::new(MemorySink::new());
        let session = adapter.start(config, sink).await.unwrap();
        let log = wait_for(|| entries(dir.path()).iter().any(|e| e["event"] == "listening")).then(|| entries(dir.path())).unwrap();
        let start = log.iter().find(|e| e["event"] == "start").unwrap();
        let env = &start["env"];
        assert_eq!(start["argv"], json!(["serve", "--port", "0", "--hostname", "127.0.0.1"]));
        assert_eq!(env["OPENCODE_SERVER_USERNAME"], "opencode");
        assert!(env.get("OPENCODE_SERVER_PASSWORD").is_none(), "raw password is not logged");
        assert!(env["OPENCODE_SERVER_PASSWORD_LEN"].as_str().unwrap().parse::<usize>().unwrap() >= 32);
        assert_eq!(env["OPENCODE_SERVER_PASSWORD_SHA256"].as_str().unwrap().len(), 64);
        assert_eq!(env["OPENCODE_PURE"], "1");
        assert_eq!(env["OPENCODE_DISABLE_PROJECT_CONFIG"], "1");
        assert_eq!(env["OPENCODE_DISABLE_AUTOUPDATE"], "true");
        for key in ["OPENCODE_CONFIG_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "TMPDIR"] {
            assert!(env[key].as_str().unwrap().contains("private-child"), "{key}={}", env[key]);
        }
        let permission: Value = serde_json::from_str(env["OPENCODE_CONFIG_CONTENT"].as_str().unwrap()).unwrap();
        let policy = permission["permission"].as_object().unwrap();
        assert_eq!(policy.keys().next().map(String::as_str), Some("*"), "restrictive wildcard comes first");
        assert_eq!(policy["*"], json!("deny"));
        assert_eq!(policy["edit"], json!("deny"));
        assert_eq!(policy["write"], json!("deny"));
        assert_eq!(policy["bash"], json!("deny"));
        assert_eq!(policy["webfetch"], json!("deny"));
        assert_eq!(policy["websearch"], json!("deny"));
        assert_eq!(policy["external_directory"], json!("deny"));
        assert_eq!(policy["mcp_*"], json!("deny"));
        assert_eq!(policy["loa_*"], json!("deny"));
        assert_eq!(policy["read"], json!("allow"));
        assert!(env.get("OPENCODE_TEST_SECRET").is_none(), "session env is not passed through");
        assert!(env.get("XDG_CONFIG_HOME").is_some());

        let requests: Vec<_> = log.iter().filter(|e| e["event"] == "request").collect();
        let unauthenticated: Vec<_> = requests.iter().filter(|e| e["auth_ok"] != true).collect();
        assert_eq!(unauthenticated.len(), 1, "only the pre-session auth probe is unauthenticated: {requests:?}");
        assert_eq!((unauthenticated[0]["method"].as_str(), unauthenticated[0]["path"].as_str()), (Some("GET"), Some("/global/health")));
        let health = requests.iter().position(|e| e["path"] == "/global/health" && e["auth_ok"] == true).expect("health probe");
        let mcp = requests.iter().position(|e| e["method"] == "POST" && e["path"] == "/mcp").expect("mcp registration");
        assert!(health < mcp, "health must precede MCP registration");
        session.shutdown().await.unwrap();
        let deletes: Vec<_> = entries(dir.path()).into_iter().filter(|e| e["method"] == "DELETE" && e["path"] == "/mcp/loa").collect();
        assert_eq!(deletes.len(), 1, "registered MCP server is revoked on close");
    }

    #[tokio::test]
    async fn concurrent_owned_sessions_in_one_directory_get_distinct_servers_and_credentials() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        let a = adapter.start(private_config(dir.path(), "a", AccessLevel::Full), Arc::new(MemorySink::new())).await.unwrap();
        let b = adapter.start(private_config(dir.path(), "b", AccessLevel::Full), Arc::new(MemorySink::new())).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().filter(|e| e["event"] == "start").count() == 2));
        let log = entries(dir.path());
        let starts: Vec<_> = log.iter().filter(|e| e["event"] == "start").collect();
        let passwords: Vec<_> = starts.iter().map(|e| e["env"]["OPENCODE_SERVER_PASSWORD_SHA256"].as_str().unwrap()).collect();
        assert_ne!(passwords[0], passwords[1]);
        let ports: Vec<_> = log.iter().filter(|e| e["event"] == "listening").map(|e| e["port"].as_u64().unwrap()).collect();
        assert_eq!(ports.len(), 2);
        assert_ne!(ports[0], ports[1]);
        a.shutdown().await.unwrap();
        b.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn closing_an_owned_session_kills_its_server_and_removes_private_state() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        let sink = Arc::new(MemorySink::new());
        let config = private_config(dir.path(), "close", AccessLevel::Ask);
        let private = config.private_dir.clone().unwrap();
        let session = adapter.start(config, sink).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().any(|e| e["event"] == "listening")));
        let port = entries(dir.path()).iter().find(|e| e["event"] == "listening").unwrap()["port"].as_u64().unwrap();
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
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        let sink = Arc::new(MemorySink::new());
        let mut config = private_config(dir.path(), "resume", AccessLevel::Ask);
        config.mcp_servers = mcp_loa();
        let session = adapter.start(config.clone(), sink.clone()).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().any(|e| e["event"] == "listening")));
        let first: Value = entries(dir.path()).into_iter().find(|e| e["event"] == "start").unwrap();
        let dom = sink.dom();
        session.shutdown().await.unwrap();
        let resumed = adapter.resume(config, &dom, sink).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().filter(|e| e["event"] == "start").count() == 2));
        let starts: Vec<Value> = entries(dir.path()).into_iter().filter(|e| e["event"] == "start").collect();
        assert_ne!(starts[0]["env"]["OPENCODE_SERVER_PASSWORD_SHA256"], starts[1]["env"]["OPENCODE_SERVER_PASSWORD_SHA256"]);
        assert_ne!(starts[0]["pid"], starts[1]["pid"]);
        assert_ne!(first["env"]["OPENCODE_SERVER_PASSWORD_SHA256"], starts[1]["env"]["OPENCODE_SERVER_PASSWORD_SHA256"]);
        let log = entries(dir.path());
        let second_start = log.iter().rposition(|e| e["event"] == "listening").unwrap();
        let after: Vec<_> = log[second_start..].iter().filter(|e| e["event"] == "request").collect();
        let health = after.iter().position(|e| e["path"] == "/global/health").expect("health probe");
        let mcp = after.iter().position(|e| e["method"] == "POST" && e["path"] == "/mcp").expect("LOA re-registered on resume");
        assert!(health < mcp, "health must precede MCP registration");
        assert!(after.iter().any(|e| e["path"] == "/session/ses_1" && e["auth_ok"] == true), "resumed session found in kept data");
        resumed.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn delegated_permission_asked_answers_without_always_below_full() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        let sink = Arc::new(MemorySink::new());
        let config = private_config(dir.path(), "perm", AccessLevel::Edits);
        let session = adapter.start(config, sink.clone()).await.unwrap();
        session.send(Prompt { text: "run".into(), ..Prompt::default() }).await.unwrap();
        let decision = loop {
            if let Some(id) = sink.with_dom(|dom| dom.iter().find(|n| n.kind == K::Decision).map(|n| n.id)) { break id; }
            tokio::task::yield_now().await;
        };
        let options: Vec<_> = sink.with_dom(|dom| dom.iter().find(|n| n.id == decision).unwrap().attr(attr::OPTIONS).unwrap().str_items().map(str::to_owned).collect());
        assert_eq!(options, [answer::ALLOW_ONCE, answer::DENY], "always is not offered to delegated sessions below Full");
        let err = session.answer(decision, Answer { values: vec![answer::ALLOW_SESSION.into()], by: "me".into(), ..Answer::default() }).await.unwrap_err();
        assert_eq!(err.code, omgui_util_api::error::Errc::InvalidArgument);
        session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "me".into(), ..Answer::default() }).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().any(|e| e["method"] == "POST" && e["path"] == "/permission/perm_1/reply" && e["body"]["reply"] == "once")));
        session.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn edits_allows_workspace_file_creation_and_writing_while_bash_still_asks() {
        let dir = tempfile::tempdir().unwrap();
        let permission = |session: &str, access: AccessLevel| -> Value {
            let config = private_config(dir.path(), session, access);
            let mut cmd = tokio::process::Command::new(dir.path().join("opencode"));
            omgui_harness_opencode::configure_isolated(&mut cmd, &config).unwrap();
            let raw = cmd.as_std().get_envs().find(|(key, _)| *key == "OPENCODE_CONFIG_CONTENT").and_then(|(_, value)| value).unwrap().to_string_lossy().into_owned();
            serde_json::from_str::<Value>(&raw).unwrap()["permission"].clone()
        };
        let edits = permission("edits-perm", AccessLevel::Edits);
        assert_eq!(edits["edit"], json!("allow"), "Edits auto-approves edits");
        assert_eq!(edits["write"], json!("allow"), "Edits auto-approves the file-creation tool");
        assert_eq!(edits["read"], json!("allow"));
        assert_eq!(edits["bash"], json!("ask"), "Edits still asks before running commands");
        let ask = permission("ask-perm", AccessLevel::Ask);
        assert_eq!(ask["edit"], json!("ask"));
        assert_eq!(ask["write"], json!("ask"), "Ask asks before creating files");
        assert_eq!(ask["bash"], json!("ask"));
        let read_only = permission("ro-perm", AccessLevel::ReadOnly);
        assert_eq!(read_only["write"], json!("deny"), "ReadOnly denies file creation");
        assert_eq!(read_only["edit"], json!("deny"));
        let full = permission("full-perm", AccessLevel::Full);
        assert_eq!(full["write"], json!("allow"));
        assert_eq!(full["bash"], json!("allow"));
    }

    #[tokio::test]
    async fn external_url_sessions_remain_restricted_and_default_adapters_fail_closed() {
        use omgui_harness_runtime::LevelStatus;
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
        use omgui_harness_runtime::LevelStatus;
        const CAVEAT: &str = "OpenCode's native permission config is not guaranteed to enforce the requested access.";
        let dir = tempfile::tempdir().unwrap();
        {
            let _guard = candidate().await;
            let adapter = OpenCodeAdapter::with_executable(fake_cli(dir.path()));
            adapter.ensure_capabilities().await;
            let support = adapter.delegation_support();
            assert_eq!(support.allowed(false), ACCESS.to_vec());
            assert_eq!(support.admit(AccessLevel::Full, false), Ok(None));
        }
        let _lock = CANDIDATE_LOCK.lock().await;
        let adapter = OpenCodeAdapter::with_executable(fake_cli(dir.path()));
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

    #[tokio::test]
    async fn unverified_owned_delegation_requires_opt_in_and_matching_caveat() {
        let _lock = CANDIDATE_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        let mut config = private_config(dir.path(), "unverified", AccessLevel::ReadOnly);
        let err = adapter.start(config.clone(), Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, omgui_util_api::error::Errc::Unsupported);
        assert!(err.message.contains("target_access_unsupported"), "{}", err.message);
        assert!(!entries(dir.path()).iter().any(|e| e["event"] == "start"), "unadmitted launch spawns nothing");
        config.allow_unverified = true;
        config.delegated_caveat = Some("OpenCode's native permission config is not guaranteed to enforce the requested access.".into());
        let session = adapter.start(config, Arc::new(MemorySink::new())).await.unwrap();
        session.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn cold_owned_target_is_discoverable_without_external_server() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let adapter = OpenCodeAdapter::with_executable(&exe).with_base(format!("http://{closed}"));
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
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        adapter.ensure_capabilities().await;
        assert_eq!(adapter.delegation_access(), ACCESS);
        assert!(adapter.can_be_delegation_target());
        assert_eq!(adapter.interop_restriction(), None);
        assert_eq!(adapter.caller_restriction(), Some("OpenCode shares MCP registrations by directory, not by session."));
        let config = SessionConfig {
            session_id: "caller".into(), cwd: dir.path().into(), mcp_servers: mcp_loa(),
            private_dir: Some(dir.path().join("private-caller")), ..SessionConfig::default()
        };
        let err = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, omgui_util_api::error::Errc::Unsupported);
        assert!(err.message.contains("shares MCP registrations"), "{}", err.message);
        assert!(!entries(dir.path()).iter().any(|e| e["event"] == "start"), "target-only adapter never launches an owned caller");
    }

    #[tokio::test]
    async fn failed_probe_clears_cached_qualification_and_launch_uses_launch_time_probe() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        adapter.ensure_capabilities().await;
        assert_eq!(adapter.delegation_access(), ACCESS);
        std::fs::remove_file(&exe).unwrap();
        adapter.ensure_capabilities().await;
        assert!(adapter.delegation_access().is_empty(), "failed probe clears stale access");
        assert!(adapter.delegation_reason().is_some());
        let err = adapter.start(private_config(dir.path(), "gone", AccessLevel::ReadOnly), Arc::new(MemorySink::new())).await.err().unwrap();
        assert!(err.message.contains("not available"), "{}", err.message);
    }

    #[tokio::test]
    async fn owned_launch_rejects_a_server_that_accepts_unauthenticated_requests() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        std::fs::write(dir.path().join("no_auth"), "").unwrap();
        let config = private_config(dir.path(), "noauth", AccessLevel::ReadOnly);
        let private = config.private_dir.clone().unwrap();
        let err = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, omgui_util_api::error::Errc::Protocol);
        assert_eq!(err.message, "the owned OpenCode server did not require authentication");
        let log = entries(dir.path());
        let port = log.iter().find(|e| e["event"] == "listening").expect("server started")["port"].as_u64().unwrap();
        assert!(!log.iter().any(|e| e["method"] == "POST" && e["path"] == "/session"), "no session data is sent");
        assert!(!log.iter().any(|e| e["method"] == "POST" && e["path"] == "/mcp"), "no MCP registration is sent");
        assert!(!log.iter().any(|e| e["path"] == "/event"), "no event stream is opened");
        assert!(wait_for(|| !private.join("opencode").exists()), "failed startup removes the private store");
        assert!(wait_for(|| std::net::TcpStream::connect(("127.0.0.1", port as u16)).is_err()), "the unauthenticated server is stopped");
    }

    #[tokio::test]
    async fn versions_without_startup_isolation_are_unsupported_targets() {
        use omgui_harness_runtime::LevelStatus;
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli_reporting(dir.path(), "1.19.5");
        let adapter = OpenCodeAdapter::with_executable(&exe);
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
        config.delegated_caveat = Some("OpenCode's native permission config is not guaranteed to enforce the requested access.".into());
        let err = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, omgui_util_api::error::Errc::Unsupported);
        assert!(err.message.contains("target_access_unsupported") && err.message.contains("1.19.6"), "{}", err.message);
        assert!(!entries(dir.path()).iter().any(|e| e["event"] == "start"), "unsupported version spawns nothing");
    }

    #[tokio::test]
    async fn external_sessions_on_an_executable_adapter_still_fork_natively() {
        use omgui_harness_api::Feature;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let (events_tx, events_rx) = mpsc::channel(16);
        let (requests_tx, mut requests) = mpsc::unbounded_channel();
        let (base, server) = serve(Fake { events: Arc::new(Mutex::new(Some(events_rx))), requests: requests_tx }).await;
        let adapter = OpenCodeAdapter::with_executable(&exe).with_base(base);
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
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        adapter.ensure_capabilities().await;
        let files = adapter.launch_review(dir.path()).unwrap();
        assert!(files.is_empty());
        std::fs::write(dir.path().join("opencode.json"), "{}").unwrap();
        assert_eq!(adapter.launch_review(dir.path()).unwrap().len(), 1);
        let err = adapter.start(private_config(dir.path(), "review", AccessLevel::ReadOnly), Arc::new(MemorySink::new())).await.err().unwrap();
        assert!(err.message.starts_with("launch_review_required"), "{}", err.message);
        assert!(!entries(dir.path()).iter().any(|e| e["event"] == "start"), "no server spawned");
    }

    #[tokio::test]
    async fn cancelled_shutdown_and_startup_still_reap_process_and_transient_state() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        adapter.ensure_capabilities().await;
        let mut config = private_config(dir.path(), "cancel", AccessLevel::Ask);
        config.mcp_servers = mcp_loa();
        let private = config.private_dir.clone().unwrap();
        let session = adapter.start(config.clone(), Arc::new(MemorySink::new())).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().any(|e| e["event"] == "listening")));
        let port = entries(dir.path()).iter().find(|e| e["event"] == "listening").unwrap()["port"].as_u64().unwrap();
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
    async fn owned_caller_persists_state_for_resume_and_rejects_fork() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        let sink = Arc::new(MemorySink::new());
        let config = SessionConfig {
            session_id: "caller-resume".into(), cwd: dir.path().into(), mcp_servers: mcp_loa(),
            private_dir: Some(dir.path().join("private-caller-resume")), ..SessionConfig::default()
        };
        let private = config.private_dir.clone().unwrap();
        let session = adapter.start(config.clone(), sink.clone()).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().any(|e| e["event"] == "listening")));
        let dom = sink.dom();
        session.shutdown().await.unwrap();
        assert!(private.join("opencode").join("data").exists(), "owned caller history is kept across restarts");
        let resumed = adapter.resume(config.clone(), &dom, sink.clone()).await.unwrap();
        assert!(wait_for(|| entries(dir.path()).iter().filter(|e| e["event"] == "listening").count() == 2));
        let log = entries(dir.path());
        let second_start = log.iter().rposition(|e| e["event"] == "listening").unwrap();
        assert!(log[second_start..].iter().any(|e| e["path"] == "/session/ses_1" && e["auth_ok"] == true), "owned caller resumes in its retained store");
        resumed.shutdown().await.unwrap();
        assert!(dom.root().is_some_and(|root| root.attr("x-omgui-host-opencode-owned").is_some()), "owned root is marked for fork refusal");
        let err = adapter.prepare_fork(&dom).err().unwrap();
        assert_eq!(err.code, omgui_util_api::error::Errc::Unsupported);
        assert!(err.message.contains("forking an owned OpenCode session is not supported"), "{}", err.message);
        let err = adapter.fork(config, &dom, sink).await.err().unwrap();
        assert_eq!(err.code, omgui_util_api::error::Errc::Unsupported);
        assert!(err.message.contains("forking an owned OpenCode session is not supported"), "{}", err.message);
    }

    #[tokio::test]
    async fn owned_startup_failures_are_content_free_and_clean_private_state() {
        let _guard = candidate().await;
        for (mode, expected) in [
            ("bad_url", "OpenCode printed an unexpected server address"),
            ("exit_early", "OpenCode exited before it was listening"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let exe = fake_cli(dir.path());
            let adapter = OpenCodeAdapter::with_executable(&exe);
            std::fs::write(dir.path().join(mode), "").unwrap();
            let config = private_config(dir.path(), mode, AccessLevel::ReadOnly);
            let private = config.private_dir.clone().unwrap();
            let err = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
            assert_eq!(err.code, omgui_util_api::error::Errc::Io);
            assert_eq!(err.message, expected);
            for leaked in ["SECRET-STDOUT", "SECRET-STDERR", "not-a-port", "127.0.0.1"] {
                assert!(!err.message.contains(leaked), "{mode}: {leaked} leaked in {}", err.message);
            }
            assert!(wait_for(|| !private.join("opencode").exists()), "{mode}: failed startup removes the private store");
        }
    }

    #[tokio::test]
    async fn owned_response_errors_do_not_echo_server_text() {
        let _guard = candidate().await;
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_cli(dir.path());
        let adapter = OpenCodeAdapter::with_executable(&exe);
        std::fs::write(dir.path().join("error_body"), "").unwrap();
        let err = adapter.start(private_config(dir.path(), "errbody", AccessLevel::ReadOnly), Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, omgui_util_api::error::Errc::Protocol);
        assert_eq!(err.message, "GET /global/health: HTTP 500 Internal Server Error", "owned errors omit the response body");
    }

    #[tokio::test]
    async fn external_adapter_rejects_delegated_configs() {
        let dir = tempfile::tempdir().unwrap();
        let external = OpenCodeAdapter::new("http://127.0.0.1:9");
        let mut config = private_config(dir.path(), "ext", AccessLevel::ReadOnly);
        config.mcp_servers = mcp_loa();
        let err = external.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(err.code, omgui_util_api::error::Errc::Unsupported);
    }
}
