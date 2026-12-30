mod limits;
use limits::check_delegation_limits;
pub(crate) mod admission;
#[doc(hidden)]
pub mod child_decisions;
mod checkout;
mod launch_review;
mod resources;
pub(crate) use resources::Route;
#[doc(hidden)]
pub mod session_tools;

use crate::read_journal;
use checkout::Checkout;
mod runtime;
pub(crate) mod sessions;
pub(crate) use runtime::Orchestration;
pub use runtime::OrchestrationEvent;
pub(crate) use runtime::Runtime;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omgui_bus::SessionWriter;
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_runtime::delegation::mode_access;
use omgui_harness_runtime::{DelegationSupport, LevelStatus, SessionConfig};
use omgui_harness_api::{Feature, LaunchReviewFile, Prompt, UsageParent, same_launch_review};
use omgui_tools_api::{CallCtx, ToolOutput, ToolSpec};
use omgui_tools::supports_session_subagent;
pub use omgui_tools::interop_tool;
use omgui_core_api::schema::native_attr;
use omgui_core_api::{CallStatus, DecisionKind, DecisionStatus, Dom, Draft, ElementKind, JobKind, JobStatus, MessageKind, Node, PatchSink, Role, Value, answer, attr};
use omgui_core_api::NodeId;
use omgui_mcp::HttpHost;
use omgui_session_view::session_activity::{job_detached, job_kind, job_status, linked_call};
use omgui_settings::app::InteropSettings;
use omgui_settings_api::selector::{Selector, THINKING_LEVELS};
use omgui_util_api::{LockExt, time::now_ms};
use omgui_workload::{Owner, track};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use tokio::sync::{mpsc, oneshot, watch};

pub(crate) fn owns_decision(node: &Node) -> bool {
    node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID).is_some_and(|request| {
        matches!(request, launch_review::REQUEST | child_decisions::QUESTION_REQUEST)
            || crate::extensions::card_owner(request).is_some()
    })
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Isolation { #[default] Shared, Worktree }

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode { #[default] Wait, Async }

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
#[doc(hidden)]
pub struct Delegate {
    pub task: String,
    pub harness: String,
    pub title: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub role: Option<String>,
    pub access: Option<String>,
    pub cwd: Option<String>,
    #[serde(default)]
    pub isolation: Isolation,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub answer_by: child_decisions::AnswerBy,
    pub timeout_ms: Option<u64>,
    pub request_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[doc(hidden)]
pub struct Subagent {
    task: String,
    title: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    role: Option<String>,
    access: Option<String>,
    cwd: Option<String>,
    #[serde(default)]
    isolation: Isolation,
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    answer_by: child_decisions::AnswerBy,
    timeout_ms: Option<u64>,
    request_id: Option<String>,
}

impl Subagent {
    fn for_harness(self, harness: String) -> Delegate {
        let Self { task, title, model, effort, role, access, cwd, isolation, mode, answer_by, timeout_ms, request_id } = self;
        Delegate { harness, task, title, model, effort, role, access, cwd, isolation, mode, answer_by, timeout_ms, request_id }
    }
}

enum Launch<'a> {
    Call(&'static str),
    Resume(&'a str, NodeId),
    Extension(&'a str),
}

#[derive(Clone, Debug)]
pub enum Operation { Info, Capabilities, Workload, Delegate(Delegate), Subagent(Delegate), Status(String), Observe(String), Acknowledge { id: String, snapshot: Json, status: watch::Receiver<Json>, delivery: Arc<Mutex<Delivery>> }, Cancel(String), Answer(child_decisions::Args), Question(child_decisions::QuestionArgs), Session(session_tools::Operation), Extension { id: String, call: omgui_ext_api::ToolCall }, Wake(String, Arc<Mutex<Delivery>>), LaunchReview(String) }

type StartedJob = (String, watch::Receiver<Json>, Arc<Mutex<Delivery>>);

pub type Outcome = Result<StartedJob, &'static str>;

pub type Observation = (watch::Receiver<Json>, Arc<Mutex<Delivery>>);

#[derive(Clone, Debug)]
pub enum Reply { Info(Result<Json, &'static str>), Capabilities(Json), Workload(Result<Json, &'static str>), Delegate(Outcome), Status(Result<Json, &'static str>), Observe(Result<Observation, &'static str>), Acknowledged(Json), Cancel(Result<Json, &'static str>), Answer(Result<Json, &'static str>), Question(Result<Json, &'static str>), Session(Result<session_tools::Answer, &'static str>), Extension(ToolOutput) }

#[derive(Debug)]
pub struct Request {
    pub session: String,
    pub operation: Operation,
    pub reply: Option<oneshot::Sender<Reply>>,
    pub retries: u8,
}

impl Request {
    fn notify(send: &mpsc::Sender<Self>, session: String, operation: Operation) -> Result<(), &'static str> {
        let request = Self { session, operation, reply: None, retries: 0 };
        match send.try_send(request) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => Err("interop_busy"),
            Err(mpsc::error::TrySendError::Full(request)) => {
                let executor = tokio::runtime::Handle::try_current().map_err(|_| "interop_busy")?;
                let send = send.clone();
                executor.spawn(async move { let _ = send.send(request).await; });
                Ok(())
            }
        }
    }

    fn complete_launch(mut self, app: &mut Runtime, outcome: Outcome) {
        if matches!(outcome, Err("parent_call_pending")) && self.retries < 80 {
            self.retries += 1;
            app.defer(move |app| async move {
                tokio::time::sleep(Duration::from_millis(25)).await;
                app.handle_interop(self);
            });
        } else {
            self.reply(Reply::Delegate(outcome));
        }
    }

    fn reply(self, value: Reply) {
        if let Some(reply) = self.reply { let _ = reply.send(value); }
    }
}

pub struct Child {
    parent: ParentJournal,
    job: NodeId,
    pub status: watch::Sender<Json>,
    delivery: Arc<Mutex<Delivery>>,
    queued_delegate: bool,
    answer_by: child_decisions::AnswerBy,
    opening_send: bool,
    pub follow_up: bool,
    previous_turn: Option<NodeId>,
    since: NodeId,
    announced: HashSet<NodeId>,
    pub question: Option<child_decisions::Question>,
    extension: Option<(String, Option<omgui_ext_api::BoardJoin>)>,
}

impl Child {
    fn observe(&self) -> Observation { (self.status.subscribe(), self.delivery.clone()) }

    fn parent_access(&self, app: &Runtime, config: &omgui_settings::app::Config, graph: bool,
        extension_floor: AccessLevel) -> Result<AccessLevel, &'static str> {
        let id = self.parent.id();
        if !graph { return caller_access(app, id, Some(config)); }
        let (owner, _) = self.extension.as_ref().ok_or("extension_disabled")?;
        let cap = app.state.interop.extensions.access(owner, id)?;
        if cap < extension_floor { return Err("access_escalation_denied"); }
        let source = graph_access(app, id, &config.interop);
        self.parent.with_dom(|dom| dom.root().map(|root| cap.min(source(dom, root)))).ok_or("parent_not_active")
    }

    fn clear_waiting(&mut self, app: &Runtime, id: &str) {
        if let Some(question) = self.question.take() {
            child_decisions::cancel_question_in(app.writer(id).as_deref(), question);
        }
        child_decisions::set_notice(self, false);
    }
}

pub struct PendingResult { id: String, job: NodeId, delivery: Arc<Mutex<Delivery>>, followed_up: bool }

#[derive(Default)]
pub(crate) struct Starting {
    cancelled: bool,
}

struct Caller {
    ctx: CallCtx,
    project: Option<String>,
}

pub(crate) struct Interop {
    pub(crate) extensions: crate::extensions::Registry,
    pub host: Option<Arc<HttpHost>>,
    resources: Option<resources::Resources>,
    callers: HashMap<String, Caller>,
    send: mpsc::Sender<Request>,
    pub(crate) starting: HashMap<String, Starting>,
    pub live: HashMap<String, Child>,
    pub idle: HashMap<String, Child>,
    pub pending: HashMap<String, VecDeque<PendingResult>>,
    launches: HashMap<String, launch_review::Pending>,
    session_tools: session_tools::State,
}

impl Interop {
    fn new(send: mpsc::Sender<Request>, data: &Path) -> Self {
        Self { extensions: crate::extensions::Registry::default(), host: None, resources: resources::Resources::configured(data), callers: Default::default(), send, starting: HashMap::new(), live: HashMap::new(), idle: HashMap::new(), pending: HashMap::new(), launches: HashMap::new(), session_tools: Default::default() }
    }

    fn caller(&self, id: &str) -> Option<&CallCtx> {
        self.callers.get(id).map(|caller| &caller.ctx)
    }

    fn child(&self, id: &str) -> Option<&Child> {
        self.live.get(id).or_else(|| self.idle.get(id))
    }

    fn live_child(&self, parent: &str, id: &str) -> Option<&Child> {
        self.live.get(id).filter(|child| child.parent.id() == parent)
    }

    fn can_deliver(&self, parent: &str, id: &str, delivery: &Arc<Mutex<Delivery>>, state: Delivery) -> bool {
        if state != Delivery::Wake { return false; }
        if let Some(child) = self.live.get(id) { return child.follow_up && child.parent.id() == parent; }
        self.idle.get(id).is_none_or(|child| child.parent.id() == parent && (child.follow_up || Arc::ptr_eq(&child.delivery, delivery)))
    }

    fn with_job<T>(&self, writer: &SessionWriter, id: &str, read: impl FnOnce(&Dom, &Node) -> Option<T>) -> Option<T> {
        let known = self.child(id)
            .filter(|child| matches!(&child.parent, ParentJournal::Open(open) if std::ptr::eq(open.as_ref(), writer)))
            .map(|child| child.job)
            .or_else(|| self.pending_result(writer.session().as_str(), id).map(|result| result.job));
        writer.with_dom(|dom| read(dom, known_job(dom, known, id)?))
    }

    fn attached_job(&self, writer: &SessionWriter, id: &str) -> Result<NodeId, &'static str> {
        self.with_job(writer, id, |_, job| {
            (!job_detached(job)).then_some(job.id)
        }).ok_or("task_not_found")
    }

    fn pending_result(&self, parent: &str, id: &str) -> Option<&PendingResult> {
        self.pending.get(parent)?.iter().find(|result| result.id == id)
    }

    fn acknowledge_pending(&mut self, parent: &str, id: &str) {
        let Some(pending) = self.pending.get_mut(parent) else { return };
        if let Some(index) = pending.iter().position(|result| result.id == id)
            && let Some(result) = pending.remove(index)
        {
            *result.delivery.locked() = Delivery::Acknowledged;
        }
        if pending.is_empty() { self.pending.remove(parent); }
    }
}

pub fn response(value: Json) -> ToolOutput { ToolOutput::text(value.to_string()) }
pub fn problem(code: &str) -> ToolOutput {
    let detail = match code {
        "too_many_children" => Some("An app delegation limit is full. Wait for a delegated task to finish, stop one of your children, or review the limits in Settings → Interop. These limits do not count native omp task workers."),
        "too_many_children_disabled" => Some("New delegated children are disabled by a zero limit in Settings → Interop."),
        "target_interop_restricted" => Some("This harness cannot safely be used as an interop target. Choose a target listed by interop_capabilities."),
        "target_access_unsupported" => Some("This harness cannot enforce a delegation level at or below the requested access. Check interop_capabilities for available targets and levels."),
        _ => None,
    };
    let value = match detail {
        Some(message) => json!({"code":code, "message":message}),
        None => json!({"code":code}),
    };
    ToolOutput::error(value.to_string())
}

pub async fn submit(send: mpsc::Sender<Request>, session: String, operation: Operation) -> Option<Reply> {
    let (reply, recv) = oneshot::channel();
    let request = Request { session, operation, reply: Some(reply), retries: 0 };
    send.try_send(request).ok()?;
    recv.await.ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery { Waiting, Wake, Acknowledged }

#[derive(Clone, Debug)]
pub struct DelegatedSend(pub Option<Arc<Mutex<Delivery>>>);

pub fn working(id: &str) -> Json { json!({"id": id, "status": "working"}) }

const HOST_CAPACITY: &str = "host_capacity";

fn queued(id: &str, reason: &str) -> Json { json!({"id": id, "status": "queued", "reason": reason}) }

fn launch_wait_reason(app: &mut Runtime) -> Option<&'static str> {
    let memory_pressure = app.state.admission.should_defer();
    app.session_room().err().or(memory_pressure.then_some("memory_pressure"))
}

fn show_queued(app: &Runtime, id: &str, reason: &str) {
    if let Some(child) = app.state.interop.live.get(id) {
        child.status.send_if_modified(|status| {
            if status["reason"].as_str() == Some(reason) { return false; }
            *status = queued(id, reason);
            true
        });
    }
}

fn unsettled(id: &str, status: &Json) -> Json {
    if status["status"] == "queued" { status.clone() } else { working(id) }
}

pub fn terminal(result: &Json) -> bool { matches!(result["status"].as_str(), Some("done" | "failed" | "cancelled" | "detached")) }

#[doc(hidden)]
pub async fn delegate_result(send: mpsc::Sender<Request>, parent: String, id: String, mut status: watch::Receiver<Json>, delivery: Arc<Mutex<Delivery>>, mode: Mode, timeout: Duration) -> Json {
    if matches!(mode, Mode::Async) {
        let current = status.borrow();
        if terminal(&current) {
            *delivery.locked() = Delivery::Acknowledged;
            return current.clone();
        }
        return unsettled(&id, &current);
    }
    let result = wait_for_status(&id, &mut status, timeout).await;
    if terminal(&result) {
        *delivery.locked() = Delivery::Acknowledged;
        return result;
    }
    let _ = Request::notify(&send, parent, Operation::Wake(id, delivery));
    result
}

async fn wait_for_status(id: &str, status: &mut watch::Receiver<Json>, timeout: Duration) -> Json {
    let settled = |value: &Json| terminal(value) || value["status"] == "waiting_for_input";
    {
        let current = status.borrow_and_update();
        if settled(&current) { return current.clone(); }
    }
    let result = tokio::time::timeout(timeout, status.wait_for(settled)).await.ok().and_then(Result::ok).map(|value| value.clone());
    result.unwrap_or_else(|| unsettled(id, &status.borrow()))
}

pub fn wait_timeout(timeout_ms: Option<u64>) -> Duration {
    Duration::from_millis(timeout_ms.unwrap_or(600_000).min(1_500_000))
}

async fn task_wait(send: mpsc::Sender<Request>, parent: String, TaskWait { id, timeout_ms }: TaskWait) -> ToolOutput {
    let (mut status, delivery) = match submit(send.clone(), parent.clone(), Operation::Observe(id.clone())).await {
        Some(Reply::Observe(Ok(observation))) => observation,
        Some(Reply::Observe(Err(code))) => return problem(code),
        _ => return problem("interop_busy"),
    };
    let result = wait_for_status(&id, &mut status, wait_timeout(timeout_ms)).await;
    if terminal(&result)
        && let Some(Reply::Acknowledged(value)) = submit(send, parent, Operation::Acknowledge { id, snapshot: result.clone(), status, delivery }).await {
        return response(value);
    }
    response(result)
}

async fn execute_tool(send: mpsc::Sender<Request>, session: String, operation: Operation) -> ToolOutput {
    if let Operation::Delegate(args) | Operation::Subagent(args) = &operation {
        let mode = args.mode.clone();
        let timeout = Duration::from_millis(args.timeout_ms.unwrap_or(45_000).min(45_000));
        return match submit(send.clone(), session.clone(), operation).await {
            Some(Reply::Delegate(Ok((id, status, delivery)))) =>
                response(delegate_result(send, session, id, status, delivery, mode, timeout).await),
            Some(Reply::Delegate(Err(code))) => problem(code),
            _ => problem("interop_busy"),
        };
    }
    match submit(send, session, operation).await {
        Some(Reply::Info(result) | Reply::Workload(result) | Reply::Status(result) | Reply::Cancel(result)
            | Reply::Answer(result) | Reply::Question(result)) => result.map_or_else(problem, response),
        Some(Reply::Capabilities(value)) if value.get("code").is_some() => ToolOutput::error(value.to_string()),
        Some(Reply::Capabilities(value)) => response(value),
        reply => session_tools::output(reply),
    }
}

impl Interop {
    fn tool<A, F>(&self, name: &str, description: &str, run: impl Fn(mpsc::Sender<Request>, String, A) -> F + Send + Sync + 'static) -> ToolSpec
    where A: serde::de::DeserializeOwned + JsonSchema + Send + 'static, F: Future<Output = ToolOutput> + Send + 'static {
        let send = self.send.clone();
        omgui_tools::typed(name, description, move |ctx, args| {
            let output = run(send.clone(), ctx.session_id, args);
            async move { Ok(output.await) }
        })
    }

    fn request<A>(&self, name: &str, description: &str, operation: fn(A) -> Operation) -> ToolSpec
    where A: serde::de::DeserializeOwned + JsonSchema + Send + 'static {
        self.tool(name, description, move |send, session, args| execute_tool(send, session, operation(args)))
    }

    pub(crate) fn core_tools(&self) -> Vec<ToolSpec> {
        use session_tools::Operation as Session;
        vec![
            self.request("session_info", "Read the calling session's identity, harness, approval mode, effective caller access and parent.", |_: NoArgs| Operation::Info).read_only(),
            self.request("interop_capabilities", "List available delegation targets, unavailable harnesses with reasons, known models and grantable access.", |_: NoArgs| Operation::Capabilities).read_only(),
            self.request("workload_status", "Read current memory pressure, the largest workload's memory charge and the background launch queue.", |_: NoArgs| Operation::Workload).read_only(),
            self.request("subagent", "Start a worker on your current harness, if that harness supports restricted child sessions. Use this for ordinary subagent work; use delegate to explicitly start an independent session. Set mode to async to return the child ID immediately, or answer_by to parent to receive the child's questions.",
                |args: Subagent| Operation::Subagent(args.for_harness(String::new()))),
            self.request("delegate", "Start an independent child session with an explicitly selected harness. Optional `cwd` selects an absolute folder in the caller's Git checkout or a registered worktree of the same repository, or, when the caller's folder is not in a Git repository, that folder or any folder inside it; it cannot be combined with `isolation: worktree`. Use interop_capabilities to see target access. Set answer_by to parent to receive the child's questions. For Antigravity, `read-only` pre-approves safe workspace reads and refuses edits, commands and MCP calls. Access `edits` pre-approves workspace reads and writes; `full` also runs allowed build and test commands with your OS privileges. An allow-listed npx runner may download its package.", Operation::Delegate),
            self.request("task_status", "Read a delegated task’s status and acknowledge its result when it finishes. `denied` in a result lists actions the child was refused, so check it even when the status is done.", |args: TaskId| Operation::Status(args.id)).read_only(),
            self.tool("task_wait", "Wait for a task you delegated to finish or need input, up to the timeout, and return its result. Returns working if it is still running when the wait ends. `denied` in a result lists actions the child was refused, so check it even when the status is done. The default timeout is 10 minutes and the cap is 25 minutes.", task_wait).read_only(),
            self.request("task_cancel", "Interrupt and close a task you delegated, including its descendants.", |args: TaskId| Operation::Cancel(args.id)).destructive(),
            self.request("task_answer", "Answer a waiting question from a task you delegated with answer_by: parent. Use the decision ID from the notice or task_status, with a string answer or an array of selected options.", Operation::Answer),
            self.request("sessions_list", "List the sessions you delegated, including indirect descendants.", |_: NoArgs| Operation::Session(Session::List)).read_only(),
            self.request(session_tools::READ, "Read a descendant's transcript in UTF-8 byte pages.", |args| Operation::Session(Session::Read(args))).read_only(),
            self.request("session_send", "Send to a descendant. Queue follows the current turn. Steer sends during the current turn when supported.", |args| Operation::Session(Session::Send(args))),
            self.tool("session_wait", "Wait for any of the specified descendants to finish or need input, up to 45 seconds.", session_tools::wait).read_only(),
            self.request("session_interrupt", "Interrupt a descendant's current turn.", |args: TaskId| Operation::Session(Session::Interrupt(args.id))).destructive(),
        ]
    }

    fn tools(&self, harness: Option<&str>, questions: bool) -> Vec<ToolSpec> {
        let mut tools = self.core_tools();
        self.extensions.tools(&self.send, &mut tools);
        if harness.is_some_and(|name| !supports_session_subagent(name)) {
            tools.retain(|tool| tool.name != "subagent");
        }
        if questions {
            tools.push(self.request("task_question", "Ask a question when you need input to finish your delegated task. The tool waits for the user or your authorized parent to answer.", Operation::Question));
        }
        tools
    }

    fn register(&mut self, config: &mut SessionConfig, harness: &str, capabilities: &omgui_harness_api::Capabilities, parent: Option<String>) -> bool {
        let approval_mode = config.delegated_access.map(|access| access.as_str().to_owned()).or_else(|| config.approval_mode.clone());
        let mcp = capabilities.mcp_servers
            || harness == "omp" && config.delegated_access.is_none() && capabilities.has(Feature::McpPluginDirs);
        let ctx = CallCtx {
            session_id: config.session_id.clone(),
            harness: Some(harness.to_owned()),
            approval_mode,
            parent,
            mcp,
        };
        let caller = self.callers.entry(ctx.session_id.clone()).insert_entry(Caller { ctx, project: config.project.clone() });
        let Some(host) = self.host.as_ref().filter(|_| mcp) else { return false };
        host.forget(&config.session_id);
        config.mcp_servers.push(host.spec("loa", "loa", &host.token(caller.get().ctx.clone())));
        config.allowed_tools.extend(self.tools(None, false).into_iter()
            .filter(|tool| tool.read_only)
            .map(|tool| format!("mcp__loa__{}", tool.name)));
        true
    }

    fn forget(&mut self, session: &str) {
        self.callers.remove(session);
        if let Some(resources) = &mut self.resources { resources.forget(session); }
        if let Some(host) = &self.host { host.forget(session); }
    }

}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskId { id: String }

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskWait { id: String, timeout_ms: Option<u64> }

pub fn source_access(mode: Option<&str>, harness: &str, dom: &Dom) -> AccessLevel {
    use AccessLevel::ReadOnly;
    let Some(root) = dom.root() else { return ReadOnly; };
    if root.attr(attr::MODE).is_some() && root.str_attr(attr::MODE) != Some("normal") { return ReadOnly; }
    if root.attr(attr::DELEGATED_ACCESS).is_some() {
        if !root.int_attr(attr::PARENT_CALL).is_some_and(|call| call > 0)
            || !root.str_attr(attr::PARENT_SESSION).is_some_and(|parent| !parent.is_empty())
        { return ReadOnly; }
        return grant(root).unwrap_or(ReadOnly);
    }
    if root.attr(attr::PARENT_CALL).is_some() || (root.attr(attr::PARENT_SESSION).is_some() && root.attr(attr::FORKED_AT).is_none()) { return ReadOnly; }
    mode_access(harness, mode)
}

#[doc(hidden)]
pub(crate) fn caller_access(app: &Runtime, id: &str, config: Option<&omgui_settings::app::Config>) -> Result<AccessLevel, &'static str> {
    let caller = app.state.interop.caller(id).ok_or("parent_not_active")?;
    let harness = caller.harness.as_deref().ok_or("parent_not_active")?;
    let session = app.session(id).ok_or("parent_not_active")?;
    let live = session.live_harness().filter(|live| live.harness() == harness).ok_or("parent_not_active")?;
    let policy = &config.filter(|config| config.interop.inject(harness)).ok_or("interop_disabled")?.interop;
    if app.handle.adapter(harness).is_none_or(|adapter| adapter.caller_restriction().is_some()) {
        return Err("interop_disabled");
    }
    let mode = live_caller_mode(live.as_ref(), caller, policy);
    Ok(session.with_journal(|dom| source_access(mode.as_deref(), harness, dom)))
}

fn current_access(app: &Runtime, id: &str) -> Result<AccessLevel, &'static str> {
    caller_access(app, id, app.handle.config().load_shared().ok().as_deref())
}

fn live_caller_mode(live: &dyn omgui_harness_runtime::HarnessSession, caller: &CallCtx, policy: &InteropSettings) -> Option<String> {
    let harness = caller.harness.as_deref()?;
    match harness {
        "omp" => caller.approval_mode.clone(),
        "antigravity" | "claude-code" | "codex" if live.harness() == harness && policy.inject(harness) && policy.follows_caller_mode(harness) => {
            live.delegation_approval_mode()
        }
        _ => None,
    }
}

fn bind_launch(app: &Runtime, request: &mut Request) -> Result<&'static str, &'static str> {
    let Operation::Subagent(args) = &mut request.operation else { return Ok("delegate") };
    let harness = app.state.interop.caller(&request.session).and_then(|caller| caller.harness.as_deref()).ok_or("parent_not_active")?;
    if !supports_session_subagent(harness) { return Err("subagent_unavailable"); }
    harness.clone_into(&mut args.harness);
    Ok("subagent")
}

pub(crate) fn handle(app: &mut Runtime, mut request: Request, probe_targets: bool) {
    match request.operation {
        Operation::Wake(id, delivery) => return wake_result(app, &request.session, &id, &delivery),
        Operation::LaunchReview(id) => return launch_review::settle(app, &id),
        Operation::Acknowledge { id, snapshot, status, delivery } => {
            if let Some(reply) = request.reply.filter(|reply| !reply.is_closed()) {
                acknowledge_result(app, &request.session, &id, &snapshot, &status, &delivery);
                let _ = reply.send(Reply::Acknowledged(snapshot));
            }
            return;
        }
        _ => {}
    }
    let config = app.handle.config().load_shared().ok();
    if matches!(request.operation, Operation::Delegate(_) | Operation::Subagent(_))
        && request.reply.as_ref().is_none_or(oneshot::Sender::is_closed) { return; }
    let tool = bind_launch(app, &mut request);
    let probe = config.as_deref().filter(|_| probe_targets).and_then(|config| match &request.operation {
        Operation::Delegate(args) | Operation::Subagent(args)
            if tool.is_ok() && config.interop.target(&args.harness) && app.needs_target_probe(&args.harness) => Some(Some(args.harness.clone())),
        Operation::Capabilities if app.has_unprobed_targets(&config.interop) => Some(None),
        _ => None,
    });
    let access = caller_access(app, &request.session, config.as_deref());
    if let Some(target) = probe && access.is_ok() {
        return app.defer(move |app| async move {
            app.probe_delegation_targets(target.as_deref()).await;
            app.with_orchestration(|runtime| handle(runtime, request, false));
        });
    }
    let session = &request.session;
    let caller = access.and_then(|access| config.as_deref().map(|config| (access, &config.interop)).ok_or("interop_disabled"));
    let result = match request.operation {
        Operation::Answer(args) => match access.and_then(|level| child_decisions::answer(app, session, args, level, &mut request.reply)) {
            Ok(()) => return,
            Err(code) => Reply::Answer(Err(code)),
        },
        Operation::Question(args) => match access.and_then(|_| child_decisions::raise(app, session, args, &mut request.reply)) {
            Ok(()) => return,
            Err(code) => Reply::Question(Err(code)),
        },
        Operation::Workload => return workload(app, request, access),
        Operation::Extension { id, call } => Reply::Extension(match access {
            Ok(_) => crate::extensions::tool(app, &id, session, call),
            Err(code) => ToolOutput::error(code),
        }),
        Operation::Info => Reply::Info(access.and_then(|access| {
            let caller = app.state.interop.caller(session).ok_or("parent_not_active")?;
            let open = app.session(session);
            let live_mode = open.as_ref().and_then(|session| session.live_harness()).and_then(|live| live.effective_approval_mode());
            let approval_mode = match caller.harness.as_deref() {
                Some("antigravity" | "claude-code" | "codex") => live_mode,
                _ => live_mode.or_else(|| caller.approval_mode.clone()),
            };
            let delegated_caveat = open.and_then(|session| session.with_journal(|dom| dom.root()
                .and_then(|root| root.str_attr(attr::DELEGATED_ACCESS_CAVEAT)).map(str::to_owned)));
            Ok(json!({
                "session": caller.session_id, "harness": caller.harness, "approval_mode": approval_mode,
                "parent": caller.parent, "caller_access": access.as_str(),
                "delegated_caveat": delegated_caveat,
            }))
        })),
        Operation::Capabilities => Reply::Capabilities(match caller {
            Ok((access, policy)) => targets(app, policy, access),
            Err(code) => json!({"code":code}),
        }),
        Operation::Delegate(ref args) | Operation::Subagent(ref args) => {
            let outcome = caller.and_then(|(level, policy)| start(app, session, args, tool?, policy, level));
            return request.complete_launch(app, outcome);
        }
        Operation::Status(id) => Reply::Status(access.and_then(|level| task_status(app, session, &id, level))),
        Operation::Observe(id) => Reply::Observe(access.and_then(|_| observe(app, session, &id))),
        Operation::Cancel(id) => Reply::Cancel(access.and_then(|level| task_cancel(app, session, &id, level))),
        Operation::Session(operation) => Reply::Session(access.and_then(|level| session_tools::handle(app, session, operation, level))),
        Operation::Wake(..) | Operation::Acknowledge { .. } | Operation::LaunchReview(..) => unreachable!(),
    };
    if let Some(reply) = request.reply { let _ = reply.send(result); }
}

fn workload(app: &mut Runtime, request: Request, access: Result<AccessLevel, &'static str>) {
    if let Err(code) = access { return request.reply(Reply::Workload(Err(code))); }
    if request.reply.as_ref().is_none_or(oneshot::Sender::is_closed) { return; }
    let pressure = app.state.admission.read();
    let mut status = json!({"pressure": pressure, "admission": app.state.admission.status(pressure)});
    if let Some(resources) = &app.state.interop.resources {
        status["resources"] = resources.status();
    }
    app.defer(move |_| async move {
        let snapshot = tokio::task::spawn_blocking(omgui_workload::snapshot).await;
        status["largest_workload"] = snapshot.ok().and_then(|snapshot| {
            let group = snapshot.largest_workload()?;
            Some(json!({
                "group_id": group.id.to_string(),
                "charged_bytes": group.usage.memory,
                "total_charged_bytes": snapshot.total.memory,
            }))
        }).unwrap_or(Json::Null);
        request.reply(Reply::Workload(Ok(status)));
    });
}

fn start(app: &mut Runtime, parent_id: &str, args: &Delegate, tool: &'static str, policy: &InteropSettings, caller_access: AccessLevel) -> Outcome {
    let writer = app.writer(parent_id).ok_or("parent_not_active")?;
    if let Some(session) = args.request_id.as_deref().and_then(|id| writer.with_dom(|dom| prior_request(dom, id, tool))) {
        let (updates, delivery) = match app.state.interop.live_child(parent_id, &session).filter(|child| !child.follow_up) {
            Some(child) => child.observe(),
            None => {
                let status = acknowledge_opening_result(app, &writer, &session)?;
                (watch::channel(status).1, Arc::new(Mutex::new(Delivery::Acknowledged)))
            }
        };
        return Ok((session, updates, delivery));
    }
    let id = start_job(app, ParentJournal::Open(writer), Launch::Call(tool), args, policy, caller_access)?;
    let (updates, delivery) = app.state.interop.live[&id].observe();
    Ok((id, updates, delivery))
}

fn delegate_prompt(app: &mut Runtime, parent: &str, args: &Delegate, role: &str) -> String {
    let mut text = format!("Act as the {role} sub-agent.\n\n{}", args.task.trim());
    for context in crate::extensions::hooks(app, parent, "delegate", Json::Null) {
        text.push_str("\n\n");
        text.push_str(&context);
    }
    text
}

fn append_target_tool_rules(text: &mut String, harness: &str, access: AccessLevel, commands: Option<&[String]>) {
    if harness == "antigravity" {
        omgui_harness_antigravity::policy::append_delegated_tool_rules(text, access, commands);
    }
}

pub(crate) fn opt_in_for(support: &DelegationSupport, harness: &str, level: AccessLevel, setting: bool) -> bool {
    setting || harness == "antigravity" && level == AccessLevel::Ask
        && matches!(support.status(level), LevelStatus::Unverified { .. })
}

pub(crate) fn legacy_agy_ask_caveat(harness: &str, access: AccessLevel, saved_caveat: Option<&str>, caveat: Option<&str>) -> bool {
    saved_caveat.is_none() && harness == "antigravity" && access == AccessLevel::Ask && caveat.is_some()
}

pub(crate) fn select_level(support: &DelegationSupport, harness: &str, setting: bool, requested: Option<AccessLevel>, limit: AccessLevel)
    -> Result<(AccessLevel, Option<String>), &'static str>
{
    if let Some(level) = requested {
        if level > limit || support.effective(level) > limit { return Err("access_escalation_denied"); }
        let opt_in = opt_in_for(support, harness, level, setting);
        return support.admit(level, opt_in).map(|caveat| (level, caveat)).map_err(|_| "target_access_unsupported");
    }
    AccessLevel::ALL.into_iter().rev()
        .filter(|&level| level <= limit && support.effective(level) <= limit)
        .find_map(|level| support.admit(level, opt_in_for(support, harness, level, false)).ok().map(|caveat| (level, caveat)))
        .ok_or("target_access_unsupported")
}

pub(crate) fn targets(app: &Runtime, policy: &InteropSettings, access: AccessLevel) -> Json {
    let targets: Vec<_> = app.available_targets().filter(|(id, _)| policy.target(id)).filter_map(|(id, adapter)| {
        let support = adapter.delegation_support();
        let setting = policy.allow_unverified_levels(id);
        let levels: Vec<_> = AccessLevel::ALL.into_iter()
            .filter(|&level| select_level(&support, id, setting, Some(level), access).is_ok()).map(AccessLevel::as_str).collect();
        let statuses: Vec<_> = AccessLevel::ALL.into_iter().map(|level| match support.status(level) {
            LevelStatus::Verified => json!({"level": level.as_str(), "status": "verified", "effective": level.as_str()}),
            LevelStatus::Unverified { caveat, effective } => json!({"level": level.as_str(), "status": "unverified", "effective": effective.as_str(), "caveat": caveat}),
            LevelStatus::Unsupported { reason } => json!({"level": level.as_str(), "status": "unsupported", "effective": level.as_str(), "reason": reason}),
        }).collect();
        (!levels.is_empty()).then(|| json!({
            "harness": id, "access": levels, "allow_unverified": setting,
            "levels": statuses,
            "models": [],
        }))
    }).collect();
    let unavailable: Vec<_> = app.unavailable_targets().into_iter().map(|(id, reason)| json!({
        "harness": id, "reason": reason,
    })).collect();
    json!({"caller_access":access.as_str(),"targets":targets,"unavailable":unavailable})
}

pub(crate) fn spawn_extension(app: &mut Runtime, owner: &str, spawn: omgui_ext_api::Spawn) -> Result<String, String> {
    if spawn.by != owner { return Err("invalid extension origin".into()); }
    let args: Delegate = serde_json::from_value(spawn.args).map_err(|error| error.to_string())?;
    let config = app.handle.config().load_shared().map_err(|error| error.to_string())?;
    let graph = spawn.board_join.is_some() && app.state.interop.extensions.lookup(owner)?.manifest.trust == omgui_ext_api::Trust::Bundled;
    let access = if graph {
        if args.harness != "omp" { return Err("target_access_unsupported".into()); }
        app.state.interop.extensions.access(owner, &spawn.session)?
    } else { caller_access(app, &spawn.session, Some(&config))? };
    let policy = &config.interop;
    if !policy.target(&args.harness) || !policy.inject(&args.harness) { return Err("target_disabled".into()); }
    app.session_room()?;
    if let Some(join) = &spawn.board_join
        && ancestors(app, &spawn.session)?.last() != Some(&join.root) {
        return Err("invalid join root".into());
    }
    if app.needs_target_probe(&args.harness) {
        app.spawn(move |app| async move { app.probe_delegation_targets(Some(&args.harness)).await; });
        return Err("session_starting".into());
    }
    let writer = if graph {
        ParentJournal::Graph(Arc::clone(app.handle.library()), spawn.session)
    } else {
        ParentJournal::Open(app.writer(&spawn.session).ok_or("parent_not_active")?)
    };
    let id = start_job(app, writer, Launch::Extension(owner), &args, policy, access)?;
    app.state.interop.live.get_mut(&id).unwrap().extension = Some((owner.to_owned(), spawn.board_join));
    Ok(id)
}

type NativeOwner = (Arc<dyn omgui_harness_runtime::HarnessSession>, AccessLevel);

pub(super) fn native_run_owner(
    app: &Runtime, root: &str, args: &Delegate, config: &omgui_settings::app::Config,
) -> Result<Option<NativeOwner>, &'static str> {
    let policy = &config.interop;
    if !policy.inject("omp") || !policy.target("omp") { return Err("target_disabled"); }
    validate(args)?;
    let access = requested_access(args, true)?.unwrap_or(AccessLevel::ReadOnly);
    let Some(session) = app.session(root) else { return Ok(None) };
    let Some(owner) = session.live_harness().filter(|live| live.harness() == "omp") else { return Ok(None) };
    if let Some(reason) = session.binding_send_block() { return Err(reason); }
    let harness = owner.harness();
    session.with_journal(|dom| {
        let node = dom.root().ok_or("parent_not_active")?;
        if access > run_source_access(app, root, dom, node, Some(harness), None) { return Err("access_escalation_denied"); }
        let disabled = config.projects.get(node.str_attr(attr::PROJECT).unwrap_or_default()).is_some_and(|project|
            !project.disabled_tools.is_empty() || project.disabled_mcp_tools.get("loa").is_some_and(|tools| !tools.is_empty()));
        Ok((!disabled).then_some((owner, access)))
    })
}

fn graph_access(app: &Runtime, parent: &str, policy: &InteropSettings) -> impl FnOnce(&Dom, &Node) -> AccessLevel {
    let live = app.session(parent).and_then(|session| session.live_harness());
    let harness = live.as_ref().map(|live| live.harness());
    let mode = app.state.interop.caller(parent).filter(|caller| caller.harness.as_deref() != Some("omp"))
        .and_then(|caller| live_caller_mode(live.as_deref()?, caller, policy));
    move |dom, root| run_source_access(app, parent, dom, root, harness, mode.as_deref())
}

fn run_source_access(app: &Runtime, id: &str, dom: &Dom, root: &Node, live: Option<&str>, native_mode: Option<&str>) -> AccessLevel {
    let harness = root.str_attr(attr::HARNESS).unwrap_or_default();
    if harness != "omp" { return source_access(native_mode, harness, dom); }
    let configured = app.configured_access(harness);
    let configured = source_access(configured.as_deref(), harness, dom);
    let Some(live) = live else { return configured };
    if live != harness { return AccessLevel::ReadOnly; }
    let Some(caller) = app.state.interop.caller(id).filter(|caller| caller.harness.as_deref() == Some(harness)) else {
        return AccessLevel::ReadOnly;
    };
    configured.min(source_access(caller.approval_mode.as_deref(), harness, dom))
}

enum ParentJournal {
    Open(Arc<SessionWriter>),
    Graph(Arc<omgui_session::library::Library>, String),
}

impl ParentJournal {
    fn id(&self) -> &str {
        match self {
            Self::Open(writer) => writer.session().as_str(),
            Self::Graph(_, id) => id,
        }
    }

    fn graph(&self) -> bool { matches!(self, Self::Graph(..)) }

    fn read<T>(&self, read: impl FnOnce(&Dom) -> T) -> omgui_util_api::error::Result<T> {
        match self {
            Self::Open(writer) => Ok(writer.with_dom(read)),
            Self::Graph(library, id) => read_journal(library, id, read),
        }
    }

    fn with_dom<T: Default>(&self, read: impl FnOnce(&Dom) -> T) -> T {
        self.read(read).unwrap_or_default()
    }

    fn commit(&self, draft: Draft) -> omgui_util_api::error::Result<omgui_core_api::Patch> {
        match self {
            Self::Open(writer) => writer.commit(draft),
            Self::Graph(library, id) => library.commit(id, draft),
        }
    }
}

fn requested_access(args: &Delegate, graph: bool) -> Result<Option<AccessLevel>, &'static str> {
    let Some(value) = args.access.as_deref() else { return Ok(None) };
    let level = AccessLevel::parse(value).map_err(|_| "unknown_access_level")?;
    if graph && level.as_str() != value { return Err("unknown_access_level"); }
    Ok(Some(level))
}

fn check_launch_enabled(policy: &InteropSettings, graph: bool) -> Result<(), &'static str> {
    if policy.max_live == 0 || !graph && policy.max_children == 0 { return Err("too_many_children_disabled"); }
    Ok(())
}

fn start_job(
    app: &mut Runtime, writer: ParentJournal, launch: Launch<'_>, args: &Delegate,
    policy: &InteropSettings, access_cap: AccessLevel,
) -> Result<String, &'static str> {
    let parent_id = writer.id();
    let graph = writer.graph();
    let origin = match launch { Launch::Extension(owner) => Some(owner), _ => None };
    let resume = match launch { Launch::Resume(id, _) => Some(id), _ => None };
    if app.state.admission.stopped { return Err("parent_not_active"); }
    if !policy.target(&args.harness) { return Err("target_disabled"); }
    let adapter = app.target_adapter(&args.harness)?;
    let requested = requested_access(args, graph)?.or(graph.then_some(AccessLevel::ReadOnly));
    let support = adapter.delegation_support();
    let setting = policy.allow_unverified_levels(&args.harness);

    let source = graph.then(|| graph_access(app, parent_id, policy));
    let (access, caveat, call, root, cwd, project, usage_parent, add_caveat) = writer.read(|dom| -> Result<_, &'static str> {
        let saved = resume.and_then(|id| task_job(dom, id));
        let requested = if resume.is_some() {
            Some(saved.and_then(grant).ok_or("task_not_found")?)
        } else { requested };
        let root = dom.root().ok_or("parent_not_active")?;
        let limit = source.map_or(access_cap, |read| access_cap.min(read(dom, root)));
        let (access, caveat) = select_level(&support, &args.harness, setting, requested, limit)?;
        let saved_caveat = saved.and_then(|job| job.str_attr(attr::DELEGATED_ACCESS_CAVEAT));
        if saved.is_some() && saved_caveat != caveat.as_deref()
            && !legacy_agy_ask_caveat(&args.harness, access, saved_caveat, caveat.as_deref()) { return Err("target_access_unsupported"); }
        validate(args)?;
        let call = match launch {
            Launch::Resume(_, call) => {
                let valid_call = dom.get(call).is_some_and(|node| node.kind == ElementKind::Call
                    && matches!(node.str_attr(attr::STATUS).and_then(CallStatus::parse), Some(CallStatus::Running | CallStatus::Done)));
                if !valid_call || saved.is_none_or(|job| job.parent != call) { return Err("parent_call_inactive"); }
                Some(call)
            }
            Launch::Call(tool) => Some(call_node(dom, args, tool).ok_or("parent_call_pending")?),
            Launch::Extension(_) => None,
        };
        let cwd = root.str_attr(attr::CWD).filter(|cwd| !cwd.is_empty()).ok_or("parent_cwd_unavailable")?;
        let usage_parent = root.str_attr(attr::NATIVE_ID).map(|session_id| UsageParent {
            session_id: session_id.to_owned(),
            session_file: root.str_attr(native_attr::OMP_SESSION_FILE).filter(|file| !file.is_empty()).map(PathBuf::from),
        });
        let add_caveat = saved.filter(|_| saved_caveat.is_none()).map(|job| job.id);
        Ok((access, caveat, call, root.id, PathBuf::from(cwd), root.str_attr(attr::PROJECT).map(str::to_owned), usage_parent, add_caveat))
    }).map_err(|_| "parent_not_active")??;
    if !cwd.is_absolute() || !cwd.is_dir() { return Err("parent_cwd_unavailable"); }
    check_launch_enabled(policy, graph)?;
    let wait = if !graph && resume.is_none() { launch_wait_reason(app) } else { None };
    if let Some(reason) = wait && origin.is_some() { return Err(reason); }
    let id = resume.map_or_else(|| omgui_id::unique("omgui"), str::to_owned);
    if let Err(code) = check_capacity(app, parent_id, &id, policy, graph)
        && !(wait.is_some() && code == "too_many_children")
    {
        return Err(code);
    }
    let role = args.role.as_deref().unwrap_or("general");
    let title = args.title.as_deref().map(str::trim).filter(|title| !title.is_empty()).unwrap_or(role);
    let record = |app: &mut Runtime, writer| {
        let draft = args.job(&id, root, call, access, caveat.as_deref(), (title, role));
        record_job(app, writer, &id, args, draft, wait)
    };
    if wait.is_some() && app.state.admission.delegate_queue_full() { return Err("launch_queue_full"); }
    if args.cwd.as_deref().is_some_and(|dir| dir.trim().is_empty() || !graph && !Path::new(dir).is_absolute()) { return Err("invalid_cwd"); }
    let parent = parent_id.to_owned();
    if wait.is_some() {
        let call = call.expect("a delegation is anchored to its parent call");
        record(app, writer)?;
        app.state.admission.push(admission::Entry::Delegate { id: id.clone(), parent, call, args: Box::new(args.clone()) });
        admission::wake(app);
        return Ok(id);
    }
    let checkout = args.cwd.as_deref().map(|dir| Checkout::resolve(&cwd, &cwd.join(dir), graph)).transpose()?;
    let mut config = SessionConfig {
        session_id: id.clone(), node: app.handle.node().to_owned(), cwd: checkout.as_ref().map_or(cwd, |checkout| checkout.cwd.clone()), project,
        private_dir: Some(app.handle.delegated_harness_dir(&id)),
        executable: app.target_executable(&args.harness),
        model: args.model.clone(), effort: args.effort.clone(), delegated_access: Some(access), named: true,
        allow_unverified: opt_in_for(&support, &args.harness, access, setting), delegated_caveat: caveat.clone(),
        delegated_commands: policy.commands(&args.harness), usage_parent,
        ..Default::default()
    };
    if graph && args.harness == "omp" && std::env::var_os("TOKIO_WORKER_THREADS").is_none()
        && std::thread::available_parallelism().is_ok_and(|cpus| cpus.get() > 4)
    {
        config.env.insert("TOKIO_WORKER_THREADS".into(), "4".into());
    }
    let mut text = if origin.is_some() { args.task.clone() } else { delegate_prompt(app, parent_id, args, role) };
    append_target_tool_rules(&mut text, &args.harness, access, config.delegated_commands.as_deref());
    let prompt = Prompt { text, by: origin.unwrap_or("delegate").into(), ..Default::default() };
    let review = child_launch_review(adapter.as_ref(), &config.cwd, access)?;
    let decision = (!review.is_empty()).then(|| launch_review::raise(app, &writer, &args.harness, &review)).transpose()?;
    if let Some(caveat) = caveat.as_deref() && let Some(job) = add_caveat {
        let _ = writer.commit(Draft::set(job, attr::DELEGATED_ACCESS_CAVEAT, caveat));
    }
    let job = if resume.is_some() {
        let child = app.state.interop.live.get_mut(&id).expect("a queued delegation owns its job");
        child.queued_delegate = false;
        child.status.send_replace(working(&id));
        child.job
    } else {
        record(app, writer)?
    };
    let spawn = Spawn {
        parent, adapter, isolation: args.isolation.clone(),
        checkout, call: call.unwrap_or(job), title: title.to_owned(), config, files: review,
    };
    if let Some(decision) = decision {
        app.state.interop.launches.insert(id.clone(), launch_review::Pending { spawn, prompt, decision, approved: None, graph });
    } else {
        sessions::spawn(app, spawn, prompt);
        if !graph && resume.is_none() { app.state.admission.launched_direct(); }
    }
    Ok(id)
}

impl Delegate {
    fn job(&self, id: &str, root: NodeId, call: Option<NodeId>, access: AccessLevel,
        caveat: Option<&str>, (title, role): (&str, &str)) -> Draft {
        let mut attrs = vec![(attr::KIND, JobKind::Subagent.into()), (attr::STATUS, JobStatus::Running.into()),
            (attr::ID, Value::from(id)), (attr::SESSION, id.into()), (attr::DELEGATED_ACCESS, access.as_str().into()),
            (attr::TITLE, title.into()), (attr::AGENT, role.into()), (attr::STARTED, now_ms().into()), (attr::HARNESS, self.harness.as_str().into())];
        attrs.extend(caveat.map(|caveat| (attr::DELEGATED_ACCESS_CAVEAT, caveat.into())));
        attrs.extend(self.model.as_deref().map(|model| (attr::MODEL, model.into())));
        attrs.extend(call.map(|call| (attr::CALL, call.into())));
        attrs.extend(self.request_id.as_deref().map(|value| (attr::REQUEST_ID, value.into())));
        Draft::insert(call.unwrap_or(root), ElementKind::Job, attrs, "")
    }
}

fn record_job(app: &mut Runtime, parent: ParentJournal, id: &str, args: &Delegate,
    draft: Draft, wait: Option<&str>) -> Result<NodeId, &'static str> {
    let job = parent.commit(draft).map_err(|_| "parent_journal_unavailable")?.node;
    let status = watch::channel(wait.map_or_else(|| working(id), |reason| queued(id, reason))).0;
    let delivery = Arc::new(Mutex::new(if parent.graph() { Delivery::Acknowledged } else if matches!(args.mode, Mode::Async) { Delivery::Wake } else { Delivery::Waiting }));
    app.state.interop.live.insert(id.to_owned(), Child { parent, job, status, delivery, queued_delegate: wait.is_some(),
        answer_by: args.answer_by, opening_send: true, follow_up: false, previous_turn: None, since: NodeId(0), announced: HashSet::new(), question: None, extension: None });
    Ok(job)
}

fn resume_delegate(app: &mut Runtime, id: &str, parent: &str, call: NodeId, args: &Delegate) -> Result<admission::Attempt, &'static str> {
    let Some(child) = app.state.interop.live_child(parent, id).filter(|child| child.queued_delegate) else {
        return Ok(admission::Attempt::Done);
    };
    let writer = app.writer(parent)
        .filter(|writer| matches!(&child.parent, ParentJournal::Open(original) if Arc::ptr_eq(writer, original)))
        .ok_or("parent_not_active")?;
    let config = app.handle.config().load_shared().map_err(|_| "interop_disabled")?;
    let access = caller_access(app, parent, Some(&config))?;
    check_launch_enabled(&config.interop, false)?;
    app.session_room()?;
    start_job(app, ParentJournal::Open(writer), Launch::Resume(id, call), args, &config.interop, access)?;
    Ok(if app.state.interop.starting.contains_key(id) { admission::Attempt::Launched } else { admission::Attempt::Done })
}

fn runner_job(dom: &Dom, job: &Node) -> bool {
    dom.root().is_some_and(|root| job.parent == root.id) && job.attr(attr::CALL).is_none()
}

pub(super) fn runner_child(app: &Runtime, parent: &str, child: &str) -> bool {
    session_tools::with_local_dom(app, parent, |dom| task_job(dom, child).is_some_and(|job| runner_job(dom, job))).unwrap_or(false)
}

fn runner_child_live(child: &Child) -> bool {
    if child.extension.is_some() { return false; }
    child.parent.with_dom(|dom| dom.get(child.job).is_some_and(|job| runner_job(dom, job)))
}

pub(crate) fn recover_graph_jobs(app: &Runtime, parent: &str) {
    for child in app.state.interop.live.values().filter(|child| child.parent.id() == parent && !child.follow_up) {
        if child.parent.with_dom(|dom| dom.get(child.job).is_some_and(|job|
            runner_job(dom, job) && job.str_attr(attr::STATUS) == Some(JobStatus::Cancelled.as_str())
        )) {
            let _ = child.parent.commit(Draft::set(child.job, attr::STATUS, JobStatus::Running));
            let _ = child.parent.commit(Draft::clear(child.job, attr::ENDED));
        }
    }
}

pub(crate) fn running_counts(app: &Runtime, parent_id: &str, id: &str) -> (usize, usize) {
    let live = &app.state.interop.live;
    let cancelled = app.state.interop.starting.keys().filter(|start| start.as_str() != id && !live.contains_key(start.as_str())).count();
    let mut total = app.state.interop.extensions.native_count() + cancelled;
    let mut siblings = 0;
    for (live_id, child) in live {
        if child.queued_delegate || live_id == id || app.state.interop.launches.get(live_id).is_some_and(|pending| pending.approved == Some(true)) { continue; }
        total += 1;
        if child.parent.id() == parent_id && !runner_child_live(child) { siblings += 1; }
    }
    let count_queued = !app.state.interop.extensions.awaiting(id);
    for (session_id, session) in app.open_sessions() {
        if session_id.as_str() == id || live.contains_key(session_id.as_str()) { continue; }
        if count_queued && app.state.interop.extensions.awaiting(session_id.as_str()) {
            total += 1;
            continue;
        }
        let bound = session.live_harness().is_some();
        if app.state.interop.idle.contains_key(session_id.as_str()) && bound { continue; }
        if session.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some())
            && (session.sent || bound && sessions::dom_busy(dom))) {
            total += 1;
            if is_active_child(app, parent_id, session_id.as_str()) && !runner_child(app, parent_id, session_id.as_str()) { siblings += 1; }
        }
    }
    (siblings, total)
}

pub(crate) fn check_capacity(app: &Runtime, parent_id: &str, id: &str, policy: &omgui_settings::app::InteropSettings, graph: bool) -> Result<(), &'static str> {
    let ancestors = ancestors(app, parent_id)?;
    let (siblings, total) = running_counts(app, if graph { "" } else { parent_id }, id);
    check_delegation_limits(&ancestors, id, siblings, total, policy.max_depth,
        if graph { usize::MAX } else { policy.max_children }, policy.max_live)
}

#[doc(hidden)]
pub(crate) fn reserve_turn(app: &mut Runtime, id: &str) -> Result<(), &'static str> {
    let Some(session) = app.session(id) else { return Ok(()) };
    if let Some(reason) = session.binding_send_block() { return Err(reason); }
    if app.state.interop.live.contains_key(id) { return Ok(()) }
    if !session.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some())) { return Ok(()) }
    if !app.state.interop.idle.contains_key(id) && (session.sent || session.with_journal(sessions::dom_busy)) { return Ok(()) }
    let config = app.handle.config().load_shared().map_err(|_| "interop_disabled")?;
    let Some(child) = app.state.interop.idle.get(id) else {
        let parent = session.with_journal(|dom| dom.root()?.str_attr(attr::PARENT_SESSION).map(str::to_owned));
        if let Some(parent) = parent.filter(|parent| is_active_child(app, parent, id)) {
            return check_capacity(app, &parent, id, &config.interop, runner_child(app, &parent, id));
        }
        return if running_counts(app, "", id).1 < config.interop.max_live { Ok(()) } else { Err("too_many_children") };
    };
    check_capacity(app, child.parent.id(), id, &config.interop, runner_child_live(child))?;
    if session.live_harness().is_none() { return Ok(()) }
    let (previous, since) = session.with_journal(|dom|
        (dom.turns().rfind(|turn| !turn.is_open_turn()).map(|turn| turn.id), dom.next_id()));
    let Some((key, mut child)) = app.state.interop.idle.remove_entry(id) else { return Ok(()) };
    child.opening_send = true;
    child.follow_up = true;
    child.previous_turn = previous;
    child.since = since;
    child.status = watch::channel(working(id)).0;
    child.delivery = Arc::new(Mutex::new(Delivery::Acknowledged));
    for result in app.state.interop.pending.get_mut(child.parent.id()).into_iter().flatten().filter(|result| result.id == id) {
        result.followed_up = true;
    }
    app.state.interop.live.insert(key, child);
    Ok(())
}

pub(crate) fn begin_send(app: &mut Runtime, id: &str) -> Option<DelegatedSend> {
    let child = app.state.interop.live.get_mut(id)?;
    Some(DelegatedSend(std::mem::take(&mut child.opening_send).then(|| child.delivery.clone())))
}

pub(crate) fn opens_current_turn(send: &DelegatedSend, app: &Runtime, id: &str) -> bool {
    app.state.interop.live.get(id).is_some_and(|child|
        send.0.as_ref().is_some_and(|delivery| Arc::ptr_eq(delivery, &child.delivery)))
}

pub fn validate(args: &Delegate) -> Result<(), &'static str> {
    if args.task.trim().is_empty() || args.task.len() > 128 * 1024 { return Err("invalid_task"); }
    if args.model.as_deref().is_some_and(|model| Selector::parse_launch(model).is_err()) { return Err("invalid_model"); }
    if args.effort.as_deref().is_some_and(|effort| effort == "inherit" || !THINKING_LEVELS.contains(&effort)) {
        return Err("invalid_effort");
    }
    if args.role.as_deref().is_some_and(|role| role.trim().is_empty() || role.len() > 128 || role.chars().any(char::is_control)) {
        return Err("invalid_role");
    }
    if args.request_id.as_ref().is_some_and(|id| id.trim().is_empty() || id.len() > 256) { return Err("invalid_request_id"); }
    if args.title.as_ref().is_some_and(|title| title.len() > 256) { return Err("invalid_title"); }
    if args.cwd.is_some() && matches!(args.isolation, Isolation::Worktree) { return Err("cwd_conflicts_with_isolation"); }
    Ok(())
}

fn launch_tool_name(name: &str) -> Option<&str> {
    name.strip_prefix("loa/").or_else(|| name.strip_prefix("loa_")).or_else(|| interop_tool(name))
}

fn call_inputs(dom: &Dom, call: &Node) -> Option<(String, impl Iterator<Item = Json>)> {
    let tool = call.str_attr(attr::TOOL)?;
    let wrapped = tool == "call_mcp_tool";
    let mut values = dom.children_of_kind(call.id, ElementKind::Input).map(move |input| {
        let value: Json = serde_json::from_str(&input.text).ok()?;
        (!wrapped || value.get("ServerName")?.as_str()? == "loa").then_some(value)
    }).peekable();
    let name = if wrapped { values.peek()?.as_ref()?.get("ToolName")?.as_str()? } else { tool };
    let name = launch_tool_name(name)?.to_owned();
    let inputs = values.flatten().map(move |mut value| {
        if wrapped { value.get_mut("Arguments").map_or(Json::Null, Json::take) } else { value }
    });
    Some((name, inputs))
}

pub(crate) fn call_tool_name(dom: &Dom, call: &Node) -> Option<String> {
    call_inputs(dom, call).map(|(name, _)| name)
}

fn call_node(dom: &Dom, args: &Delegate, tool: &str) -> Option<NodeId> {
    let mut calls = dom.iter().filter_map(|node| {
        if node.kind != ElementKind::Call || node.str_attr(attr::STATUS) != Some(CallStatus::Running.as_str())
            || dom.children_of_kind(node.id, ElementKind::Job).next().is_some() { return None; }
        let (name, mut inputs) = call_inputs(dom, node)?;
        if name != tool { return None; }
        inputs.any(|payload| {
            let actual = if tool == "subagent" {
                serde_json::from_value::<Subagent>(payload).ok().map(|actual| actual.for_harness(args.harness.clone()))
            } else {
                serde_json::from_value::<Delegate>(payload).ok()
            };
            actual.as_ref() == Some(args)
        }).then_some(node.id)
    });
    if args.request_id.is_some() { return calls.min(); }
    let call = calls.next()?;
    calls.next().is_none().then_some(call)
}

fn prior_request(dom: &Dom, request_id: &str, tool: &str) -> Option<String> {
    let job = delegations(dom).find(|node| node.str_attr(attr::REQUEST_ID) == Some(request_id)
        && dom.get(node.parent).and_then(|parent| call_tool_name(dom, parent)).as_deref() == Some(tool))?;
    job.str_attr(attr::SESSION).map(str::to_owned)
}

fn grant(node: &Node) -> Option<AccessLevel> {
    AccessLevel::parse(node.str_attr(attr::DELEGATED_ACCESS)?).ok()
}

fn is_delegation(node: &Node) -> bool {
    job_kind(node) == Some(JobKind::Subagent) && node.str_attr(attr::DELEGATED_ACCESS).is_some()
}

#[doc(hidden)]
pub fn delegations(dom: &Dom) -> impl Iterator<Item = &Node> {
    dom.iter().filter(|node| is_delegation(node))
}

pub fn task_job<'a>(dom: &'a Dom, id: &str) -> Option<&'a Node> {
    delegations(dom).find(|job| job.str_attr(attr::SESSION) == Some(id))
}

fn known_job<'a>(dom: &'a Dom, known: Option<NodeId>, id: &str) -> Option<&'a Node> {
    known.and_then(|job| dom.get(job))
        .filter(|job| is_delegation(job) && job.str_attr(attr::SESSION) == Some(id))
        .or_else(|| task_job(dom, id))
}

pub fn stored_result(id: &str, job: &Node) -> Json {
    if job_detached(job) { return json!({"id":id, "status":"detached"}); }
    let denied = job.str_attr(attr::DENIED).and_then(|denied| serde_json::from_str(denied).ok());
    result(id, completed_status(job).unwrap_or(JobStatus::Cancelled), &job.text, job.bool_attr(attr::TRUNCATED).unwrap_or_default(), denied)
}

fn completed_status(node: &Node) -> Option<JobStatus> {
    let status = job_status(node);
    (status != JobStatus::Running).then_some(status)
}

fn task_state(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Done => "done",
        JobStatus::Error => "failed",
        JobStatus::Cancelled => "cancelled",
        JobStatus::Running => "working",
    }
}

pub fn result(id: &str, status: JobStatus, text: &str, truncated: bool, denied: Option<Json>) -> Json {
    let status = task_state(status);
    let mut result = json!({"id": id, "status": status, "text": text, "truncated": truncated, "read": {"id": id}});
    if let Some(denied) = denied { result["denied"] = denied; }
    result
}

const MAX_DENIED: usize = 20;
const MAX_DENIED_CHARS: usize = 256;

fn denied_approval(node: &Node) -> bool {
    node.kind == ElementKind::Decision && node.str_attr(attr::KIND) == Some(DecisionKind::Approval.into())
        && node.str_attr(attr::STATUS) == Some(DecisionStatus::Answered.as_str())
        && node.attr(attr::ANSWER).and_then(|answer| answer.str_items().next()) == Some(answer::DENY)
}

fn denied_actions(dom: &Dom, since: NodeId, end: Option<NodeId>) -> Option<Json> {
    let label = |node: &Node, name| {
        let text = node.str_attr(name)?.trim();
        (!text.is_empty()).then(|| text.chars().take(MAX_DENIED_CHARS).collect::<String>())
    };
    let denied: Vec<_> = dom.iter()
        .filter(|node| node.id >= since && end.is_none_or(|end| node.id < end) && denied_approval(node))
        .take(MAX_DENIED).map(|node| {
            let call = linked_call(dom, node).or_else(|| dom.ancestors(node.id).find(|node| node.kind == ElementKind::Call));
            let mut action = json!({});
            if let Some(tool) = call.and_then(|call| label(call, attr::TOOL)) { action["tool"] = tool.into(); }
            if let Some(title) = label(node, attr::TITLE).or_else(|| label(call?, attr::TITLE)) { action["title"] = title.into(); }
            action
        }).collect();
    (!denied.is_empty()).then_some(Json::Array(denied))
}

fn child_denied(app: &Runtime, id: &str, writer: Option<&SessionWriter>) -> Option<Json> {
    let since = app.state.interop.live.get(id)?.since;
    writer?.with_dom(|dom| denied_actions(dom, since, None))
}

pub(crate) fn ancestors(app: &Runtime, parent: &str) -> Result<Vec<String>, &'static str> {
    lineage(app, parent, false)
}

pub(crate) fn launchers(app: &Runtime, session: &str) -> Result<Vec<String>, &'static str> {
    lineage(app, session, true)
}

fn lineage(app: &Runtime, parent: &str, through_detached: bool) -> Result<Vec<String>, &'static str> {
    let mut ancestors = Vec::new();
    let mut current = Some(parent.to_owned());
    while let Some(id) = current {
        if ancestors.contains(&id) { return Err("ancestor_loop"); }
        let read = |dom: &Dom| dom.root().filter(|root| through_detached || root.bool_attr(attr::DELEGATION_DETACHED) != Some(true)).and_then(|r| r.int_attr(attr::PARENT_CALL).and_then(|_| r.str_attr(attr::PARENT_SESSION))).map(str::to_owned);
        current = match session_tools::with_local_dom(app, &id, read) {
            Some(next) => next,
            None if through_detached => None,
            None => return Err("parent_not_active"),
        };
        ancestors.push(id);
    }
    Ok(ancestors)
}

fn child_launch_review(adapter: &dyn omgui_harness_runtime::Adapter, cwd: &Path, access: AccessLevel) -> Result<Vec<LaunchReviewFile>, &'static str> {
    if access == AccessLevel::ReadOnly && adapter.harness() == "antigravity" {
        omgui_harness_antigravity::check_read_only_startup(cwd).map_err(|_| "read_only_startup_files")?;
        return Ok(Vec::new());
    }
    let files = adapter.launch_review(cwd).map_err(|_| "launch_review_failed")?;
    if adapter.harness() == "opencode" && !files.is_empty() { return Err("launch_review_required"); }
    Ok(files)
}

struct Spawn {
    parent: String,
    adapter: Arc<dyn omgui_harness_runtime::Adapter>,
    isolation: Isolation,
    checkout: Option<Checkout>,
    call: NodeId,
    title: String,
    config: SessionConfig,
    files: Vec<LaunchReviewFile>,
}

async fn start_child(handle: &crate::Application, spawn: Spawn) -> Result<Arc<dyn omgui_harness_runtime::HarnessSession>, String> {
    let Spawn { parent, adapter, isolation, checkout: existing, call, title, mut config, files, .. } = spawn;
    let checkout = if matches!(isolation, Isolation::Worktree) {
        let path = handle.data_dir().join("delegations").join(&config.session_id);
        let cwd = config.cwd.clone();
        let checkout = tokio::task::spawn_blocking(move || Worktree::create(&cwd, &path)).await
            .map_err(|error| error.to_string())??;
        config.cwd = checkout.cwd.clone();
        Some(checkout)
    } else {
        if let Some(existing) = existing {
            tokio::task::spawn_blocking(move || existing.verify()).await.map_err(|error| error.to_string())??;
        }
        None
    };
    let access = config.delegated_access.ok_or("target_access_unsupported")?;
    let found = child_launch_review(adapter.as_ref(), &config.cwd, access)?;
    if !same_launch_review(&found, &files) { return Err("launch_review_changed".into()); }
    let library = handle.library();
    let creation = library.stage(&config.session_id).map_err(|error| error.to_string())?;
    handle.stage_turn_hooks(adapter.harness(), &mut config);
    config.report_usage = handle.reports_usage();
    let caveat = config.delegated_caveat.clone();
    let harness = adapter.start(config, creation.writer.clone()).await.map_err(|error| error.to_string())?;
    let publish = record_lineage_with(&creation.writer, &parent, call, &title, access, caveat.as_deref())
        .and_then(|()| library.publish(creation).map_err(|error| error.to_string()));
    if let Err(error) = publish {
        let _ = harness.shutdown().await;
        return Err(error);
    }
    if let Some(checkout) = checkout { checkout.keep(); }
    Ok(Arc::from(harness))
}

pub fn record_lineage(writer: &SessionWriter, parent: &str, call: NodeId, title: &str, access: AccessLevel) -> Result<(), String> {
    record_lineage_with(writer, parent, call, title, access, None)
}

fn record_lineage_with(writer: &SessionWriter, parent: &str, call: NodeId, title: &str, access: AccessLevel, caveat: Option<&str>) -> Result<(), String> {
    let root = writer.with_dom(|dom| dom.root().map(|root| root.id)).ok_or("child_journal_unavailable")?;
    for (name, value) in [(attr::PARENT_SESSION, Value::from(parent)), (attr::PARENT_CALL, call.into()),
        (attr::TITLE, title.into()), (attr::DELEGATED_ACCESS, access.as_str().into())]
        .into_iter().chain(caveat.map(|value| (attr::DELEGATED_ACCESS_CAVEAT, value.into())))
    {
        writer.commit(Draft::set(root, name, value)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[doc(hidden)]
pub struct Worktree { source: PathBuf, root: PathBuf, pub cwd: PathBuf, keep: bool }

fn git_command(cwd: &Path, args: &[&str], path: Option<&Path>) -> std::process::Command {
    use omgui_workload::process::NoWindow;
    let mut command = std::process::Command::new("git");
    command.no_window().current_dir(cwd).args(args).args(path);
    for key in ["GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_IMPLICIT_WORK_TREE", "GIT_PREFIX",
        "GIT_CEILING_DIRECTORIES", "GIT_CONFIG", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS",
        "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_INDEX_FILE"] {
        command.env_remove(key);
    }
    command
}

pub fn git(cwd: &Path, args: &[&str], path: Option<&Path>) -> Result<String, String> {
    run_git(git_command(cwd, args, path))
}

fn run_git(mut command: std::process::Command) -> Result<String, String> {
    let command = track(&mut command, Owner::Job("Delegated session worktree".into())).map_err(|error| format!("worktree_unavailable: {error}"))?;
    let output = command.output().map_err(|error| format!("worktree_unavailable: {error}"))?;
    if !output.status.success() { return Err(format!("worktree_unavailable: {}", String::from_utf8_lossy(&output.stderr).trim())); }
    String::from_utf8(output.stdout).map_err(|error| format!("worktree_unavailable: {error}"))
}

impl Worktree {
    pub fn create(cwd: &Path, path: &Path) -> Result<Self, String> {
        let cwd = cwd.canonicalize().map_err(|error| error.to_string())?;
        let source = PathBuf::from(git(&cwd, &["rev-parse", "--show-toplevel"], None)?.trim_end_matches(['\r', '\n']));
        let source = source.canonicalize().map_err(|error| error.to_string())?;
        let relative = cwd.strip_prefix(&source).map_err(|error| error.to_string())?;
        let parent = path.parent().ok_or("worktree_unavailable")?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let parent = omgui_exec::paths::canonicalize(parent).map_err(|error| error.to_string())?;
        let root = parent.join(path.file_name().ok_or("worktree_unavailable")?);
        let disabled_hooks = tempfile::tempdir_in(&parent).map_err(|error| error.to_string())?;
        let no_hooks = format!("core.hooksPath={}", disabled_hooks.path().display());
        git(&source, &["-c", &no_hooks, "worktree", "add", "--detach", "--"], Some(&root))?;
        let worktree = Self { source, cwd: root.join(relative), root, keep: false };
        let resolved = worktree.cwd.canonicalize().map_err(|error| error.to_string())?;
        if !resolved.starts_with(worktree.root.canonicalize().map_err(|error| error.to_string())?) || !resolved.is_dir() {
            return Err("worktree_cwd_unavailable".into());
        }
        let mut worktree = worktree;
        worktree.cwd = resolved;
        Ok(worktree)
    }

    fn keep(mut self) { self.keep = true; }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        if !self.keep { let _ = git_command(&self.source, &["worktree", "remove", "--"], Some(&self.root)).output(); }
    }
}

pub const MAX_RESULT_CHARS: usize = 16_384;

pub(crate) fn finish(app: &mut Runtime, id: &str, status: JobStatus, text: String) {
    let denied = child_denied(app, id, app.writer(id).as_deref());
    finish_with(app, id, status, text, denied);
}

fn finish_with(app: &mut Runtime, id: &str, status: JobStatus, mut text: String, denied: Option<Json>) {
    let Some((key, mut child)) = app.state.interop.live.remove_entry(id) else { return };
    app.state.admission.remove_child(id);
    launch_review::cancel(app, child.parent.id(), id, None);
    let cut = text.char_indices().nth(MAX_RESULT_CHARS).map(|(index, _)| index);
    if let Some(cut) = cut {
        text.truncate(cut);
        if !child.follow_up { let _ = child.parent.commit(Draft::set(child.job, attr::TRUNCATED, true)); }
    }
    let text = text.trim();
    if !child.follow_up && !text.is_empty() { let _ = child.parent.commit(Draft::append(child.job, text)); }
    child.clear_waiting(app, id);
    if !child.follow_up {
        if let Some(denied) = &denied { let _ = child.parent.commit(Draft::set(child.job, attr::DENIED, denied.to_string())); }
        let _ = child.parent.commit(Draft::set(child.job, attr::ENDED, now_ms()));
        let _ = child.parent.commit(Draft::set(child.job, attr::STATUS, status));
    }
    child.status.send_replace(result(id, status, text, cut.is_some(), denied));
    app.state.interop.session_tools.notify();
    let wake = queue_result(app, child.parent.id(), id, Some(child.job), &child.delivery).map(|()| child.parent.id().to_owned());
    if app.writer(id).is_some() { app.state.interop.idle.insert(key, child); }
    if let Some(parent) = wake { release_results(app, &parent); }
}

const FOLLOWED_UP: &str = " This is the result of the original task. The child has been sent a follow-up since, so this may not be its latest answer.";

fn wake_result(app: &mut Runtime, parent: &str, id: &str, delivery: &Arc<Mutex<Delivery>>) {
    {
        let mut state = delivery.locked();
        if *state != Delivery::Waiting { return; }
        *state = Delivery::Wake;
    }
    if queue_result(app, parent, id, None, delivery).is_some() { release_results(app, parent); }
}

fn queue_result(app: &mut Runtime, parent: &str, id: &str, job: Option<NodeId>, delivery: &Arc<Mutex<Delivery>>) -> Option<()> {
    if !app.state.interop.can_deliver(parent, id, delivery, *delivery.locked()) { return None; }
    let writer = app.writer(parent)?;
    let job = job.or_else(|| app.state.interop.with_job(&writer, id, |_, job| Some(job.id)))?;
    let followed_up = app.state.interop.child(id).is_some_and(|child| child.follow_up);
    let pending = app.state.interop.pending.entry(parent.to_owned()).or_default();
    pending.push_back(PendingResult { id: id.to_owned(), job, delivery: delivery.clone(), followed_up });
    Some(())
}

#[doc(hidden)]
pub(crate) fn release_results(app: &mut Runtime, parent: &str) {
    if child_decisions::release(app, parent).is_some() { return; }
    if !app.state.interop.pending.contains_key(parent) { return; }
    let Some(session) = app.session(parent) else { return };
    if session.live_harness().is_none() || session.busy() { return; }
    let writer = session.writer;
    let (key, mut pending) = app.state.interop.pending.remove_entry(parent).unwrap();
    for _ in 0..pending.len() {
        let Some(result) = pending.pop_front() else { break };
        let PendingResult { id, job, delivery, followed_up } = &result;
        let mut state = delivery.locked();
        if !app.state.interop.can_deliver(parent, id, delivery, *state) { continue; }
        let Some((job, value)) = writer.with_dom(|dom| {
            let job = known_job(dom, Some(*job), id)?;
            if job_detached(job) || job.bool_attr(attr::RESULT_ACKNOWLEDGED) == Some(true) { return None; }
            let worker_running = job.int_attr(attr::CALL).and_then(|call| dom.get(NodeId(call as u64)))
                .and_then(|call| call.int_attr(native_attr::OMP_WORKER)).and_then(|worker| dom.get(NodeId(worker as u64)))
                .is_some_and(|worker| worker.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()));
            Some((job.id, (!worker_running).then(|| stored_result(id, job))))
        }) else { continue };
        let Some(value) = value else {
            drop(state);
            pending.push_back(result);
            continue;
        };
        if let Some(sender) = app.reserve_notice(parent)
            && reserve_turn(app, parent).is_ok()
            && writer.commit(Draft::set(job, attr::RESULT_ACKNOWLEDGED, true)).is_ok()
        {
            *state = Delivery::Acknowledged;
            drop(state);
            let note = if *followed_up { FOLLOWED_UP } else { "" };
            let text = format!("Delegated task result from the app. The `text` field contains the child's output.{note}\n\n{value}");
            app.send(parent, session_tools::prompt(text), sessions::Dispatch::Notice(sender));
        } else {
            drop(state);
            pending.push_front(result);
        }
        break;
    }
    if !pending.is_empty() { app.state.interop.pending.insert(key, pending); }
}

pub(crate) fn release_ready(app: &mut Runtime) {
    let interop = &app.state.interop;
    let parents: std::collections::BTreeSet<_> = interop.pending.keys().map(String::as_str)
        .chain(interop.live.values().filter(|child| child.answer_by == child_decisions::AnswerBy::Parent)
            .map(|child| child.parent.id())).map(str::to_owned).collect();
    for parent in parents { release_results(app, &parent); }
    let queued: Vec<_> = app.state.interop.session_tools.queued_sessions().cloned().collect();
    for id in queued { session_tools::release(app, &id); }
}

pub(crate) fn task_status(app: &mut Runtime, parent: &str, id: &str, access: AccessLevel) -> Result<Json, &'static str> {
    let writer = app.writer(parent).ok_or("parent_not_active")?;
    if let Some(child) = app.state.interop.live_child(parent, id) {
        app.state.interop.attached_job(&writer, id)?;
        let status = child.status.borrow();
        return Ok(if status["status"] == "queued" { status.clone() } else { child_decisions::status(app, id, Some(access)) });
    }
    if let Some(child) = app.state.interop.idle.get(id).filter(|child| child.follow_up && child.parent.id() == parent) {
        app.state.interop.attached_job(&writer, id)?;
        return Ok(child.status.borrow().clone());
    }
    acknowledge_opening_result(app, &writer, id)
}

pub(crate) fn observe(app: &mut Runtime, parent: &str, id: &str) -> Result<Observation, &'static str> {
    let writer = app.writer(parent).ok_or("parent_not_active")?;
    let interop = &app.state.interop;
    let live = interop.live.get(id).or_else(|| interop.idle.get(id).filter(|child| child.follow_up))
        .filter(|child| child.parent.id() == parent);
    if let Some(child) = live {
        interop.attached_job(&writer, id)?;
        return Ok(child.observe());
    }
    let status = interop.with_job(&writer, id, |_, job| Some(stored_result(id, job))).ok_or("task_not_found")?;
    let delivery = interop.idle.get(id).filter(|child| child.parent.id() == parent).map(|child| child.delivery.clone())
        .or_else(|| interop.pending_result(parent, id).map(|result| result.delivery.clone()))
        .unwrap_or_else(|| Arc::new(Mutex::new(Delivery::Waiting)));
    Ok((watch::channel(status).1, delivery))
}

pub(crate) fn acknowledge_result(app: &mut Runtime, parent: &str, id: &str, snapshot: &Json, status: &watch::Receiver<Json>, delivery: &Arc<Mutex<Delivery>>) {
    if status.has_changed().unwrap_or(false) { return; }
    let Some(writer) = app.writer(parent) else { return };
    let interop = &app.state.interop;
    let child = interop.child(id);
    if child.is_some_and(|child| child.follow_up || child.parent.id() != parent || !Arc::ptr_eq(&child.delivery, delivery)) { return; }
    if child.is_none() && *delivery.locked() != Delivery::Waiting
        && interop.pending_result(parent, id)
            .is_some_and(|result| !Arc::ptr_eq(&result.delivery, delivery)) { return; }
    let Some(job) = interop.with_job(&writer, id, |_, job| {
        if job_detached(job) { return None; }
        let current = match child {
            Some(child) => *child.status.borrow() == *snapshot,
            None => stored_result(id, job) == *snapshot,
        };
        current.then_some(job.id)
    }) else { return };
    if writer.commit(Draft::set(job, attr::RESULT_ACKNOWLEDGED, true)).is_err() { return; }
    *delivery.locked() = Delivery::Acknowledged;
    app.state.interop.acknowledge_pending(parent, id);
}

pub(crate) fn acknowledge_opening_result(app: &mut Runtime, writer: &SessionWriter, id: &str) -> Result<Json, &'static str> {
    let (job, status, acknowledged) = app.state.interop.with_job(writer, id, |_, job| {
        Some((job.id, stored_result(id, job), job.bool_attr(attr::RESULT_ACKNOWLEDGED).unwrap_or_default()))
    }).ok_or("task_not_found")?;
    if !acknowledged {
        writer.commit(Draft::set(job, attr::RESULT_ACKNOWLEDGED, true)).map_err(|_| "parent_journal_unavailable")?;
    }
    app.state.interop.acknowledge_pending(writer.session().as_str(), id);
    Ok(status)
}

fn finish_turn(app: &mut Runtime, id: &str, ended: Option<NodeId>) {
    let Some(child) = app.state.interop.live.get(id) else { return };
    let terminal = app.writer(id).and_then(|writer| writer.with_dom(|dom| {
        let turn = match ended {
            Some(turn) => dom.get(turn)?,
            None => dom.turns().next_back()?,
        };
        if child.previous_turn.is_some_and(|previous| turn.id <= previous) { return None; }
        let status = completed_status(turn)?;
        let text = dom.children_of_kind(turn.id, ElementKind::Message)
            .filter(|message| message.str_attr(attr::ROLE) == Some(Role::Assistant.as_str())
                && message.str_attr(attr::KIND).is_none_or(|kind| kind == MessageKind::Text.as_str()))
            .enumerate().flat_map(|(index, message)| (index > 0).then_some('\n').into_iter().chain(message.text.chars()))
            .take(MAX_RESULT_CHARS + 1).collect::<String>();
        let next = dom.turns().find(|next| next.id > turn.id).map(|next| next.id);
        Some((status, text, denied_actions(dom, child.since, next)))
    }));
    if let Some((status, text, denied)) = terminal { finish_with(app, id, status, text, denied); }
}

pub(crate) fn detach(app: &mut Runtime, parent: &str, id: &str) {
    if !active_lineage(app, parent, id) { return; }
    let Some(child_writer) = app.writer(id) else { return };
    let Some(writer) = app.writer(parent) else { return };
    let Ok(job) = app.state.interop.attached_job(&writer, id) else { return };
    let Some(root) = child_writer.with_dom(|dom| dom.root().map(|root| root.id)) else { return };
    if let Err(error) = child_writer.commit(Draft::set(root, attr::DELEGATION_DETACHED, true)) {
        app.notify(format!("Can't detach this session: {error}"));
        return;
    }
    if let Err(error) = writer.commit(Draft::set(job, attr::DELEGATION_DETACHED, true)) {
        let _ = child_writer.commit(Draft::clear(root, attr::DELEGATION_DETACHED));
        app.notify(format!("Can't detach this session: {error}"));
        return;
    }
    if let Some(mut child) = app.state.interop.live.remove(id).or_else(|| app.state.interop.idle.remove(id)) {
        *child.delivery.locked() = Delivery::Acknowledged;
        child.clear_waiting(app, id);
        child.status.send_replace(json!({"id":id, "status":"detached"}));
    }
    app.state.interop.acknowledge_pending(parent, id);
    app.state.interop.session_tools.notify();
    app.handle.orchestration_event(OrchestrationEvent::Detached(id.to_owned()));
}

pub(crate) fn closing(app: &mut Runtime, id: &str, writer: Option<&SessionWriter>) {
    app.state.interop.pending.remove(id);
    app.state.interop.session_tools.close(id);
    let children = writer.map_or_else(Vec::new, |writer| active_children_in(app, id, writer));
    if let Some(question) = app.state.interop.live.get_mut(id).and_then(|child| child.question.take()) {
        child_decisions::cancel_question_in(writer, question);
    }
    let denied = child_denied(app, id, writer);
    finish_with(app, id, JobStatus::Cancelled, String::new(), denied);
    app.state.interop.idle.remove(id);
    for child in children {
        if let Some(child) = app.state.interop.live.get(&child) { *child.delivery.locked() = Delivery::Acknowledged; }
        cancel_child(app, id, &child, writer);
    }
}

pub(crate) fn cancel(app: &mut Runtime, parent: &str, id: &str) {
    if !is_active_child(app, parent, id) || runner_child(app, parent, id) { return; }
    cancel_child(app, parent, id, None)
}

fn cancel_child(app: &mut Runtime, parent: &str, id: &str, writer: Option<&SessionWriter>) {
    if app.state.interop.live_child(parent, id).is_some_and(|child| child.queued_delegate)
        || writer.is_some() && launch_review::cancel(app, parent, id, writer)
    {
        return finish(app, id, JobStatus::Cancelled, String::new());
    }
    if app.state.interop.starting.contains_key(id) { app.state.interop.forget(id); }
    sessions::interrupt_and_close(app, id)
}

pub(crate) fn is_active_child(app: &Runtime, parent: &str, id: &str) -> bool {
    if let Some(writer) = app.writer(parent)
        && app.state.interop.with_job(&writer, id, |_, job| job.bool_attr(attr::DELEGATION_DETACHED)) == Some(true)
    {
        return false;
    }
    active_lineage(app, parent, id)
}

fn active_lineage(app: &Runtime, parent: &str, id: &str) -> bool {
    app.state.interop.live_child(parent, id).is_some()
        || app.writer(id).is_some_and(|writer| writer.with_dom(|dom| {
            dom.root().is_some_and(|root| root.bool_attr(attr::DELEGATION_DETACHED) != Some(true) && root.str_attr(attr::PARENT_SESSION) == Some(parent)
                && root.str_attr(attr::DELEGATED_ACCESS).is_some())
        }))
}

pub(crate) fn active_children(app: &Runtime, parent: &str) -> Vec<String> {
    let Some(writer) = app.writer(parent) else { return Vec::new() };
    active_children_in(app, parent, &writer)
}

fn active_children_in(app: &Runtime, parent: &str, writer: &SessionWriter) -> Vec<String> {
    let mut ids = writer.with_dom(|dom| delegations(dom)
        .filter(|job| !runner_job(dom, job) && !job_detached(job))
        .filter_map(|job| job.str_attr(attr::SESSION).map(str::to_owned)).collect::<Vec<_>>());
    ids.retain(|id| active_lineage(app, parent, id));
    ids
}

#[doc(hidden)]
pub(crate) fn task_cancel(app: &mut Runtime, parent: &str, id: &str, caller_access: AccessLevel) -> Result<Json, &'static str> {
    if runner_child(app, parent, id) { return Err("graph_node_use_extension_cancel"); }
    let mut tasks = vec![(parent.to_owned(), id.to_owned())];
    let mut seen = HashSet::from([parent.to_owned()]);
    while let Some((parent, child)) = tasks.pop() {
        if !seen.insert(child.clone()) { return Err("ancestor_loop"); }
        let access = app.writer(&parent).and_then(|writer| writer.with_dom(|dom| {
            task_job(dom, &child).filter(|job| !job_detached(job)).and_then(grant)
        })).ok_or("task_not_found")?;
        if access > caller_access { return Err("access_escalation_denied"); }
        tasks.extend(active_children(app, &child).into_iter().map(|id| (child.clone(), id)));
    }
    let status = if let Some(child) = app.state.interop.live.get(id) {
        if !child.follow_up {
            child.parent.commit(Draft::set(child.job, attr::RESULT_ACKNOWLEDGED, true)).map_err(|_| "parent_journal_unavailable")?;
            *child.delivery.locked() = Delivery::Acknowledged;
        }
        result(id, JobStatus::Cancelled, "", false, child_denied(app, id, app.writer(id).as_deref()))
    } else {
        task_status(app, parent, id, caller_access)?
    };
    cancel(app, parent, id);
    Ok(status)
}

#[cfg(test)]
mod tests;
