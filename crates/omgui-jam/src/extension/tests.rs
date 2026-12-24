

#[test]
fn accepts_uppercase_invocations_without_lowercasing_arguments() {
    let (graph, args) = invocation("  JAMMIN Deploy Path=\"Some File\"").unwrap();
    assert_eq!(graph, "Deploy");
    assert_eq!(invocation("/jammin Deploy").unwrap().0, "Deploy");
    assert_eq!(args["Path"], "Some File");
    assert!(invocation("Please jammin").is_none());
}

use super::*;
use omgui_ext_api::{SessionEvent, ToolContext};
use std::{cell::RefCell, collections::VecDeque, path::{Path, PathBuf}};
use crate::{tests as source, board::Boards, run::{Run, RunStore}};

pub(super) use source::file;
use source::instance;

mod jam_access;
mod jam_actions;
mod jam_board;
mod jam_programs;
mod jam_runner;
mod parity_access;
mod parity_board;
mod parity_programs;
mod parity_runner;
mod snapshots;

#[cfg(unix)]
fn linked_workdirs(app: &Fixture, root: &Path) -> [PathBuf; 3] {
    let [cwd, first, second] = ["current", "first", "second"].map(|name| root.join(name));
    for path in [&first, &second] { std::fs::create_dir(path).unwrap(); }
    std::os::unix::fs::symlink(&first, &cwd).unwrap();
    app.host.borrow_mut().cwd = cwd.clone();
    [cwd, first, second]
}

#[derive(Default)]
pub(super) struct TestHost {
    data: PathBuf,
    pub(super) cwd: PathBuf,
    sequence: usize,
    queue: VecDeque<Value>,
    launches: Vec<Value>,
    settings: Vec<String>,
    answers: Vec<(String, u64, Value)>,
    runner_messages: Option<Vec<String>>,
    busy_worker: Option<String>,
    closed: Vec<String>,
    cards: Vec<Value>,
    approvals: Vec<Value>,
    invocations: Vec<Value>,
    notices: Vec<omgui_ext_api::Message>,
    blocked: bool,
    native: bool,
    pub(super) overrides: Value,
    denied: bool,
    roles: Option<Vec<String>>,
}

fn test_agent(source: &str) -> RpcResult {
    let agent = omgui_settings_api::front_matter::split_front_matter(source).map_err(|e| e.to_string())?;
    let field = |name| agent.front.lines().filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| (key == name).then(|| value.trim().trim_matches(['"', '\''])));
    let model = field("model").and_then(|model| model.trim_matches(['[', ']']).split(',').next()).map(str::trim);
    Ok(json!({"body": agent.body, "model": model, "effort": field("thinkingLevel")}))
}

impl TestHost {
    #[track_caller]
    fn worker_launch(&self, worker: &str, model: &str, effort: &str) -> &Value {
        let index = worker.strip_prefix("worker-").unwrap().parse::<usize>().unwrap() - 1;
        let launch = &self.launches[index];
        assert_eq!(launch["model"], model);
        assert_eq!(launch["effort"], effort);
        launch
    }
}

impl Host for TestHost {
    fn call(&mut self, call: HostCall) -> RpcResult {
        match call {
            HostCall::Mount {} => return Ok(json!({"root":self.data.join("extensions/jam"),"home":self.data,"global":self.data.join("jams")})),
            HostCall::Subscribe { .. } | HostCall::Changed { .. } | HostCall::Recover { .. } | HostCall::Policy { .. } | HostCall::Awaiting { .. } => (),
            HostCall::Notify { message } => {
                if let Some(messages) = &mut self.runner_messages { messages.push(message); }
            }
            HostCall::Unique {} => { self.sequence += 1; return Ok(json!(format!("run-{}", self.sequence))); }
            HostCall::Ancestors { session } => return match session.as_str() {
                "unknown" => Err("parent_not_active".into()),
                "member" | "worker" => Ok(json!([session,"lead"])),
                _ if session.starts_with("worker-") => Ok(json!([session,"lead"])),
                _ => Ok(json!([session])),
            },
            HostCall::Agents { source: None, .. } => {
                let mut defaults = json!({});
                if let Ok(files) = std::fs::read_dir(self.cwd.join(".omp/agents")) {
                    for entry in files {
                        let path = entry.unwrap().path();
                        if path.extension().is_some_and(|ext| ext == "md") {
                            defaults[path.file_stem().unwrap().to_str().unwrap()] = test_agent(&std::fs::read_to_string(&path).unwrap())?;
                        }
                    }
                }
                return Ok(json!({"defaults":defaults,"roles":self.roles.as_deref().unwrap_or_default(),"complete":self.roles.is_some()}));
            }
            HostCall::Agents { source: Some(source), .. } => return test_agent(&source),
            HostCall::Context { .. } => {
                let limit = if self.runner_messages.is_some() { 4 } else { 8 };
                return Ok(json!({"enabled":true,"limit":limit,"cwd":self.cwd,"overrides":self.overrides}));
            }
            HostCall::Admit { request, program, .. } => {
                self.queue.retain(|q| q["request"] != request);
                self.queue.push_back(json!({"request":request,"program":program}));
            }
            HostCall::Withdraw { request } => self.queue.retain(|q| q["request"] != request),
            HostCall::Spawn(spawn) => {
                let join = spawn.board_join.as_ref().unwrap();
                assert_eq!(join.root, spawn.session);
                assert_eq!(spawn.args["title"], join.label);
                assert_eq!(spawn.by, "jam");
                assert!(!spawn.native);
                if self.denied { return Err("access_escalation_denied".into()); }
                self.launches.push(spawn.args);
                return Ok(json!({"session":format!("worker-{}",self.launches.len())}));
            }
            HostCall::Native { operation, args, .. } => {
                if !self.native { return Err("native_worker_owner_unavailable".into()); }
                if operation == "start" { self.launches.push(args); }
                else if operation == "cancel" { self.closed.push(args["attempt"].as_str().unwrap().into()); }
            }
            HostCall::Interrupt { session, close: true } => self.closed.push(session),
            HostCall::Approval { action, .. } => {
                self.approvals.push(action);
                return Ok(json!({"review":format!("approval-{}",self.approvals.len())}));
            }
            HostCall::Exec { invocation, review, .. } => {
                assert_eq!(self.approvals.last(),Some(&invocation));
                self.invocations.push(invocation);
                return Ok(json!({"request":review}));
            }
            HostCall::Cancel { request } => self.closed.push(request),
            HostCall::Card { session, request, card } => {
                if let Some(messages) = &mut self.runner_messages && card.get("options").is_some() {
                    assert_eq!(session, ROOT);
                    messages.push(request);
                }
                self.cards.push(card);
                return Ok(json!(self.cards.len()));
            }
            HostCall::Notice(message) => {
                if self.blocked || self.busy_worker.as_ref() == Some(&message.session) { return Ok(json!("blocked")); }
                self.notices.push(message);
                return Ok(json!("queued"));
            }
            HostCall::SaveSettings { settings } => self.settings.push(settings.to_string()),
            HostCall::Answer { session, decision, answer } => self.answers.push((session, decision, answer)),
            call => panic!("unexpected host call: {call:?}"),
        }
        Ok(Value::Null)
    }
}

pub(super) struct Fixture {
    jam: RefCell<Jam>,
    pub(super) host: RefCell<TestHost>,
}

const ROOT: &str = "lead";

#[track_caller]
fn assert_visibility(text: &str, visible: &[&str], hidden: &[&str]) {
    for &fragment in visible {
        assert!(text.contains(fragment), "missing {fragment:?} in {text:?}");
    }
    for &fragment in hidden {
        assert!(!text.contains(fragment), "leaked {fragment:?}");
    }
}

fn save_indexed(runs: &RunStore, boards: &Boards, root: &str, run: &Run, title: &str) {
    runs.save(root, run).unwrap();
    boards.index_run(root, &run.id, title, run.status.as_str()).unwrap();
}

fn chain() -> String {
    [
        source::agent("first", "First step.", &["ok"]),
        source::agent("next", "Next step.", &["ok"]),
        source::edge("first", "ok", "next"),
    ].concat()
}

fn single(command: &str) -> String { source::program("gate", command, &["pass", "fail"]) }

impl Fixture {
    pub(super) fn temporary() -> (tempfile::TempDir, Self) {
        let dir = tempfile::tempdir().unwrap();
        let app = Self::new(dir.path());
        (dir, app)
    }

    fn opened() -> (tempfile::TempDir, Self) {
        let (dir, app) = Self::temporary();
        app.open();
        (dir, app)
    }

    fn with_board(mode: &str) -> (tempfile::TempDir, Self) {
        let (dir, app) = Self::temporary();
        app.boards().create(ROOT, "lead", mode).unwrap();
        (dir, app)
    }

    fn permissions(&self, mode: &str) {
        self.library(ROOT, json!({"kind":"permissions", "mode":mode})).unwrap();
    }

    fn with_permissions(mode: &str) -> (tempfile::TempDir, Self) {
        let (dir, app) = Self::opened();
        app.boards().set_permissions(ROOT, mode).unwrap();
        (dir, app)
    }

    fn runtime<T>(&self, f: impl FnOnce(&mut Runtime) -> T) -> T {
        let mut jam = self.jam.borrow_mut();
        let (services, state) = jam.active.as_mut().unwrap();
        let mut host = self.host.borrow_mut();
        let mut runtime = Runtime { host: RefCell::new(&mut *host), services, state, closing: Vec::new() };
        let result = f(&mut runtime);
        runtime.flush();
        result
    }

    fn initialized(dir: &Path) -> Self {
        std::fs::create_dir_all(dir).unwrap();
        let app = Self { jam: RefCell::default(), host: RefCell::new(TestHost {
            data: dir.into(), cwd: dir.into(), overrides: json!({}), ..Default::default()
        }) };
        app.request(ExtensionCall::Initialize { protocol: PROTOCOL, manifest: Box::new(manifest()), grants: manifest().permissions, settings: json!({}) }).unwrap();
        app
    }

    fn mount(&self) {
        let services = runtime::Services::open(&mut *self.host.borrow_mut(), Default::default()).unwrap();
        self.jam.borrow_mut().active = Some((services, State::default()));
    }

    pub(super) fn new(dir: &Path) -> Self {
        let app = Self::initialized(dir);
        app.request(ExtensionCall::Activate {}).unwrap();
        app
    }
    fn request(&self, call: ExtensionCall) -> RpcResult { self.jam.borrow_mut().dispatch(call, &mut *self.host.borrow_mut()) }
    pub(super) fn action(&self, session: &str, action: &str, mut payload: Value, gesture: bool) -> RpcResult {
        payload["session"] = json!(session);
        self.request(ExtensionCall::Action { tile: "jam".into(), action: action.into(), gesture, payload })
    }
    fn open(&self) -> String { self.action("lead", "open", json!({}), false).unwrap().as_str().unwrap().into() }
    fn command(&self, text: &str) -> Value {
        let args = text.trim_start_matches('/').strip_prefix("jammin").unwrap().trim();
        let mut result = self.request(ExtensionCall::Command {
            name: "jammin".into(), args: args.into(), text: text.into(), session: ROOT.into(), origin: crate::USER.into(),
        }).unwrap();
        assert_eq!(result["handled"], true);
        assert!(result.get("prompt").is_none());
        result["context"].take()
    }
    pub(super) fn library(&self, session: &str, request: Value) -> RpcResult {
        self.action(session, "jamLibrary", json!({"request":request}), true)
    }
    fn reviews(&self) -> Value {
        let read = self.action(ROOT, "reviews", json!({}), false).unwrap();
        let text = read.as_str().unwrap();
        assert!(!text.contains("jam-exec-v2"));
        serde_json::from_str(text).unwrap()
    }
    fn review_payload(run: &Value, path: &str, token: &Value, allow: bool) -> Value {
        let action = actions::JamAction::Review {
            run: run.as_str().unwrap().into(), path: path.into(), allow, token: token.as_str().unwrap().into(),
        };
        let wire = json!({"kind":"review", "run":run, "path":path, "allow":allow, "token":token});
        assert_eq!(json!(action), wire);
        json!({"action":wire})
    }
    fn review(&self, snapshot: &Value, allow: bool, gesture: bool) -> RpcResult {
        let payload = Self::review_payload(&snapshot["run"], "gate", &snapshot["programs"][0]["token"], allow);
        self.action(ROOT, "jamReview", payload, gesture)
    }
    #[cfg(unix)]
    fn redirect_review(&self, held: &Value, cwd: &Path, target: &Path) -> Value {
        std::fs::remove_file(cwd).unwrap();
        std::os::unix::fs::symlink(target, cwd).unwrap();
        assert!(self.review(held, true, true).is_err());
        let changed = self.reviews();
        assert_ne!(held["programs"][0]["token"], changed["programs"][0]["token"]);
        assert!(self.review(held, false, true).is_err());
        changed
    }
    fn tool(&self, session: &str, name: &str, args: Value) -> Result<String,String> {
        let ctx = ToolContext { session: session.into(), caller: None, parent: None };
        let reply = self.request(ExtensionCall::Tool(ToolCall { name: name.into(), args, ctx }))?;
        Ok(reply["content"][0]["text"].as_str().unwrap().into())
    }
    fn event(&self, session: &str, kind: EventKind) { self.request(ExtensionCall::Session(SessionEvent { session:session.into(), kind })).unwrap(); }
    fn hook(&self, event: &str, data: Value) -> RpcResult {
        self.request(ExtensionCall::Hook { session: "lead".into(), event: event.into(), data })
    }
    fn admit(&self, room: bool) -> Value {
        let mut queued = self.host.borrow_mut().queue.pop_front().expect("queued request");
        queued["room"] = json!(room);
        let result = self.hook("admit", queued.clone()).unwrap();
        if result == "retry" { self.host.borrow_mut().queue.push_back(queued); }
        result
    }
    pub(super) fn boards(&self) -> Boards { self.jam.borrow().active.as_ref().unwrap().0.boards.clone() }
    pub(super) fn runs(&self) -> RunStore { self.jam.borrow().active.as_ref().unwrap().0.run_store.clone() }
    fn board(&self) -> std::sync::Arc<Board> { self.boards().load(ROOT).unwrap() }
    fn latest(&self) -> Run {
        self.runs().load(ROOT, &self.board().runs.last().unwrap().id).unwrap()
    }
    fn reopen(&self) {
        self.request(ExtensionCall::Deactivate {}).unwrap();
        self.request(ExtensionCall::Activate {}).unwrap();
    }
    fn graph(&self, source: &str) { self.tool("lead", "jam_graph_write", json!({"toml":source})).unwrap(); }
    fn snapshot(&self, id: &str, known: Option<&str>, detail: Option<&str>) -> Option<Value> {
        let value = self.action(id,"snapshot",json!({"known":known,"detail":detail}),false).unwrap();
        (!value.is_null()).then_some(value)
    }
    fn update(&self, id: &str, action: actions::JamAction) -> RpcResult {
        self.action(id, "action", json!({"action":action}), false)
    }
    fn report(&self, id: &str, details: Value) {
        self.tool(id, "jam_done", details).unwrap();
        self.event(id, EventKind::TurnEnded { turn: 1, status: "done".into() });
    }
    fn done(&self, id: &str, outcome: &str) {
        self.report(id, json!({"outcome":outcome,"summary":"finished"}));
    }
}
