use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak, atomic::{AtomicU64, Ordering}};

use futures::FutureExt;
use omgui_bus::SessionWriter;
use omgui_tools_api::{CallCtx, ToolSpec};
use omgui_tools::{host_tool_key, supports_session_subagent};
use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_harness_api::{Answer, AvailabilityStatus, Capabilities, Prompt};
use omgui_core_api::{Dom, JobStatus, TurnStatus, attr};
use omgui_core_api::NodeId;
use omgui_mcp::{HttpHost, ToolServer};
use omgui_settings_api::ProjectTools;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error};
use tokio::runtime::Handle;
use tokio::sync::{broadcast, mpsc};

use crate::{AppEvent, Application};
use super::{AccessLevel, Delegate, DelegatedSend, Interop, InteropSettings, Operation, Outcome, Reply, Request, admission, child_decisions, launch_review, sessions};
use omgui_ext_api::EventKind;

#[derive(Clone, Debug)]
pub enum OrchestrationEvent {
    Notice(String),
    Detached(String),
}

struct TargetInfo {
    label: String,
    available: bool,
    executable: Option<PathBuf>,
    adapter: std::sync::Weak<dyn Adapter>,
}

impl TargetInfo {
    fn is_current(&self, adapter: &Arc<dyn Adapter>) -> bool {
        self.adapter.ptr_eq(&Arc::downgrade(adapter))
    }
}

pub(crate) struct Orchestration {
    state: Mutex<State>,
    inbox: Mutex<Option<mpsc::Receiver<Request>>>,
    events: broadcast::Sender<OrchestrationEvent>,
    executor: OnceLock<Handle>,
    host_start: tokio::sync::Mutex<()>,
    target_probe: tokio::sync::Mutex<()>,
}

impl Orchestration {
    pub(crate) fn new(data: &Path) -> Self {
        let (send, inbox) = mpsc::channel(32);
        let (events, _) = broadcast::channel(128);
        Self { state: Mutex::new(State::new(send, data)), inbox: Mutex::new(Some(inbox)), events, executor: OnceLock::new(), host_start: Default::default(), target_probe: Default::default() }
    }
}

pub(crate) struct State {
    pub interop: Interop,
    pub admission: admission::Queue,
    targets: BTreeMap<String, TargetInfo>,
    pub sent: HashMap<String, Arc<Option<NodeId>>>,
    pub waiting_notice: HashSet<String>,
    observed: HashMap<String, Cursor>,
}

struct Cursor {
    writer: Weak<SessionWriter>,
    revision: Arc<AtomicU64>,
    seq: Option<u64>,
    turn: Option<(NodeId, bool)>,
    waiting: HashSet<NodeId>,
}

impl Cursor {
    fn new(writer: &Arc<SessionWriter>, revision: &Arc<AtomicU64>) -> Self {
        Self { writer: Arc::downgrade(writer), revision: revision.clone(), seq: None, turn: None, waiting: HashSet::new() }
    }
}

impl State {
    fn needs_probe(&self, id: &str, adapter: &Arc<dyn Adapter>) -> bool {
        probe_eligible(adapter.as_ref()) && self.targets.get(id).is_none_or(|target| !target.is_current(adapter))
    }

    fn new(send: mpsc::Sender<Request>, data: &Path) -> Self {
        Self { interop: Interop::new(send, data), admission: Default::default(), targets: BTreeMap::new(), sent: HashMap::new(), waiting_notice: HashSet::new(), observed: HashMap::new() }
    }
}

pub(crate) struct Runtime<'a> {
    pub handle: &'a Application,
    pub state: &'a mut State,
    jobs: Vec<Job>,
}

impl Runtime<'_> {
    pub(super) fn observed_working(&self, id: &str, session: &sessions::Session, dom: &Dom) -> bool {
        self.state.observed.get(id).is_some_and(|cursor| {
            cursor.seq == Some(dom.seq())
                && Arc::as_ptr(&session.writer) == cursor.writer.as_ptr()
                && cursor.waiting.is_empty()
                && cursor.turn.is_none_or(|(turn, _)| dom.get(turn).and_then(|node| node.str_attr(attr::STATUS)) != Some(TurnStatus::Waiting.as_str()))
        })
    }
    fn target(&self, id: &str) -> Option<&TargetInfo> {
        let target = self.state.targets.get(id)?;
        let adapter = self.handle.adapter(id)?;
        target.is_current(&adapter).then_some(target)
    }
    pub(super) fn target_adapter(&self, id: &str) -> Result<Arc<dyn Adapter>, &'static str> {
        let adapter = self.handle.adapter(id).ok_or("target_unavailable")?;
        if adapter.interop_restriction().is_some() { return Err("target_interop_restricted"); }
        if !probe_eligible(adapter.as_ref()) { return Err("target_access_unsupported"); }
        self.state.targets.get(id).filter(|target| target.available && target.is_current(&adapter))
            .map(|_| adapter).ok_or("target_unavailable")
    }
    pub(super) fn target_label(&self, id: &str) -> Option<&str> {
        self.target(id).map(|target| target.label.as_str())
    }
    pub(super) fn target_executable(&self, id: &str) -> Option<PathBuf> {
        self.target(id).and_then(|target| target.executable.clone())
            .or_else(|| self.handle.config().load_shared().ok()?.harness.executables.get(id).cloned())
    }
    pub(super) fn available_targets(&self) -> impl Iterator<Item = (&str, Arc<dyn Adapter>)> + '_ {
        self.state.targets.iter().filter(|(_, target)| target.available).filter_map(|(id, target)| {
            let adapter = self.handle.adapter(id)?;
            (target.is_current(&adapter) && probe_eligible(adapter.as_ref()))
                .then_some((id.as_str(), adapter))
        })
    }
    pub(super) fn unavailable_targets(&self) -> Vec<(&'static str, String)> {
        let policy = self.handle.config().load_shared().ok();
        let adapters = self.handle.0.adapters.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut unavailable: Vec<_> = adapters.iter()
            .filter(|&(id, _)| policy.as_ref().is_none_or(|config| config.interop.target(id)))
            .filter_map(|(&id, row)| {
                let reason = row.adapter.delegation_reason().or_else(|| row.adapter.interop_restriction().map(str::to_owned))?;
                Some((id, reason))
            })
            .collect();
        unavailable.sort_by_key(|(id, _)| *id);
        unavailable
    }

    pub fn needs_target_probe(&self, id: &str) -> bool {
        self.handle.adapter(id).is_some_and(|adapter| self.state.needs_probe(id, &adapter))
    }
    pub(super) fn has_unprobed_targets(&self, policy: &omgui_settings::app::InteropSettings) -> bool {
        self.handle.0.adapters.read().unwrap_or_else(std::sync::PoisonError::into_inner).iter()
            .any(|(&id, row)| policy.target(id) && self.state.needs_probe(id, &row.adapter))
    }
    pub(super) fn configured_access(&self, id: &str) -> Option<String> {
        self.handle.config().load_shared().ok()?.harness.approval_modes.get(id).map(|preference| preference.mode.clone())
    }
    pub(crate) fn spawn<F: Future<Output = ()> + Send + 'static>(&self, run: impl FnOnce(Application) -> F) {
        if let Some(executor) = self.executor() { executor.spawn(run(self.handle.clone()).boxed()); }
    }

    pub(super) fn defer<F: Future<Output = ()> + Send + 'static>(&mut self, run: impl FnOnce(Application) -> F + Send + 'static) {
        self.jobs.push(Box::new(move |app| run(app).boxed()));
    }

    pub(crate) fn batch<R>(&mut self, run: impl FnOnce(&mut Runtime<'_>) -> R) -> R {
        self.handle.orchestrate(self.state, run)
    }

    fn executor(&self) -> Option<Handle> {
        let executor = Handle::try_current().ok().or_else(|| self.handle.0.orchestration.executor.get().cloned());
        if executor.is_none() { self.notify("Orchestration requires a Tokio runtime"); }
        executor
    }

    pub fn notify(&self, text: impl Into<String>) { self.handle.orchestration_notice(text); }

    fn finish_delegation(&mut self, id: &str, status: JobStatus, text: String) {
        super::finish(self, id, status, text);
        if status == JobStatus::Error { crate::extensions::hooks(self, id, "sendFailed", serde_json::Value::Null); }
    }

    pub(crate) fn reserve_send(&mut self, id: &str) -> (Arc<Option<NodeId>>, Option<DelegatedSend>) {
        (self.mark_sent(id), super::begin_send(self, id))
    }

    pub(crate) fn send_failed(&mut self, id: &str, owner: Option<Arc<Option<NodeId>>>, opening: Option<(DelegatedSend, &Error)>) -> bool {
        let current = owner.is_none_or(|owner| self.state.sent.get(id).is_some_and(|pending| Arc::ptr_eq(pending, &owner)));
        if current { self.state.sent.remove(id); }
        let failed = opening.filter(|(send, _)| super::opens_current_turn(send, self, id));
        if let Some((_, error)) = &failed { self.finish_delegation(id, JobStatus::Error, error.to_string()); }
        if current { release(self, id); }
        failed.is_some()
    }
}

pub(super) fn probe_eligible(adapter: &dyn Adapter) -> bool {
    !adapter.delegation_support().supports_any(true) && adapter.harness() == "opencode" && adapter.delegation_reason().is_none()
        || adapter.interop_restriction().is_none() && (adapter.can_be_delegation_target() || adapter.delegation_support().supports_any(true))
}

fn interop_tool_disabled(project: &ProjectTools, disabled: &[String], tool: &str) -> bool {
    let bare = host_tool_key(tool);
    let loa = project.disabled_mcp_tools.get("loa").into_iter().flatten();
    disabled.iter().chain(loa).any(|name| host_tool_key(name) == bare)
}

fn current_tool_enabled(app: &Application, project: Option<&str>, name: &str) -> omgui_util_api::error::Result<bool> {
    let config = app.config().load_shared().map_err(|_| omgui_util_api::error::err(Errc::PermissionDenied, "tool settings are unavailable"))?;
    Ok(config.projects.get(project.unwrap_or_default()).is_none_or(|settings|
        !interop_tool_disabled(settings, &omgui_mcp::session_disabled_tools(settings), name)))
}

fn scope_interop_tool(tool: &mut ToolSpec, app: &Application, session: &str, project: Option<String>) {
    let scope = Arc::new((Arc::downgrade(&app.0), tool.name.clone(), session.to_owned(), project, tool.run.clone()));
    tool.run = Arc::new(move |ctx: CallCtx, args: serde_json::Value| {
        let scope = scope.clone();
        async move {
            let (weak, name, session, project, run) = scope.as_ref();
            let Some(app) = weak.upgrade() else { return Err(omgui_util_api::error::err(Errc::Closed, "the application is closed")) };
            let app = Application(app);
            if ctx.session_id != *session {
                return Err(omgui_util_api::error::err(Errc::PermissionDenied, format!("tool `{name}` belongs to a different session")));
            }
            if !current_tool_enabled(&app, project.as_deref(), name)? {
                return Err(omgui_util_api::error::err(Errc::PermissionDenied, format!("tool `{name}` is disabled in this project")));
            }
            run(ctx, args).await
        }.boxed()
    });
}

type Job = Box<dyn FnOnce(Application) -> futures::future::BoxFuture<'static, ()> + Send>;

impl Application {
    pub(crate) fn with_orchestration<R>(&self, run: impl FnOnce(&mut Runtime<'_>) -> R) -> R {
        self.orchestrate(&mut self.0.orchestration.state.locked(), run)
    }

    fn orchestrate<R>(&self, state: &mut State, run: impl FnOnce(&mut Runtime<'_>) -> R) -> R {
        let mut runtime = Runtime { state, handle: self, jobs: Vec::new() };
        let result = run(&mut runtime);
        if !runtime.jobs.is_empty() && let Some(executor) = runtime.executor() {
            for job in runtime.jobs { executor.spawn(job(self.clone())); }
        }
        result
    }

    pub fn launch_admission_status(&self) -> omgui_harness_api::workspace::LaunchAdmissionStatus {
        let state = self.0.orchestration.state.locked();
        state.admission.status(state.admission.read())
    }

    pub fn set_delegation_target(&self, adapter: &Arc<dyn Adapter>, label: &str, available: bool, executable: Option<PathBuf>) {
        let id = adapter.harness();
        let mut state = self.0.orchestration.state.locked();
        if self.adapter(id).is_none_or(|current| !Arc::ptr_eq(&current, adapter)) { return; }
        if let Some(target) = state.targets.get_mut(id).filter(|target| target.is_current(adapter)) {
            label.clone_into(&mut target.label);
            target.available = available;
            target.executable = executable;
        } else {
            state.targets.insert(id.to_owned(), TargetInfo {
                label: label.to_owned(), available, executable, adapter: Arc::downgrade(adapter),
            });
        }
    }

    pub fn subscribe_orchestration(&self) -> broadcast::Receiver<OrchestrationEvent> { self.0.orchestration.events.subscribe() }
    pub(crate) fn orchestration_event(&self, event: OrchestrationEvent) { let _ = self.0.orchestration.events.send(event); }
    pub(crate) fn orchestration_notice(&self, message: impl Into<String>) { self.orchestration_event(OrchestrationEvent::Notice(message.into())); }

    pub fn start_orchestration(&self) {
        if self.0.orchestration.executor.get().is_some() { return; }
        let Ok(executor) = Handle::try_current() else { return; };
        let mut inbox_slot = self.0.orchestration.inbox.locked();
        let Some(mut inbox) = inbox_slot.take() else { return; };
        let _ = omgui_workload::pressure_status();
        let _ = self.0.orchestration.executor.set(executor.clone());
        let mut journals = self.subscribe();
        let weak = Arc::downgrade(&self.0);
        executor.spawn(async move {
            loop {
                tokio::select! {
                    request = inbox.recv() => {
                        let Some(app) = weak.upgrade().map(Application) else { break; };
                        let Some(request) = request else { break; };
                        app.handle_interop(request);
                    }
                    event = journals.recv() => {
                        let Some(app) = weak.upgrade().map(Application) else { break; };
                        use broadcast::error::RecvError;
                        match event {
                            Ok(AppEvent::Bound { session }) => app.observe_orchestration(&session),
                            Ok(AppEvent::Journal { session, seq }) => app.observe_revision(&session, Some(seq)),
                            Ok(AppEvent::Closed { session }) => app.orchestration_closed(&session),
                            Err(RecvError::Lagged(_)) => {
                                for session in app.bindings() { app.observe_orchestration(&session); }
                            }
                            Err(RecvError::Closed) => break,
                            _ => {}
                        }
                    }
                }
            }
        });
    }

    pub fn interop_tools(&self) -> Vec<ToolSpec> { self.0.orchestration.state.locked().interop.tools(None, false) }
    pub fn session_interop_tools(&self, harness: &str) -> Vec<ToolSpec> { self.0.orchestration.state.locked().interop.tools(Some(harness), false) }
    pub fn interop_server(&self) -> ToolServer {
        let tools = self.0.orchestration.state.locked().interop.tools(None, true);
        let app = Arc::downgrade(&self.0);
        ToolServer::new(tools, "loa").with_tool_filter(move |name, ctx| {
            let (Some(ctx), Some(app)) = (ctx, app.upgrade()) else { return false };
            let project = {
                let state = app.orchestration.state.locked();
                let Some(caller) = state.interop.callers.get(&ctx.session_id) else { return false };
                if !state.interop.extensions.tool_enabled(name) { return false; }
                match name {
                    "subagent" if !ctx.harness.as_deref().is_some_and(supports_session_subagent) => return false,
                    "task_question" if state.interop.child(&ctx.session_id).is_none() => return false,
                    _ => {}
                }
                caller.project.clone()
            };
            current_tool_enabled(&Application(app), project.as_deref(), name).unwrap_or(false)
        })
    }
    pub fn set_interop_host(&self, host: Arc<HttpHost>) { self.0.orchestration.state.locked().interop.host = Some(host); }
    pub fn has_interop_host(&self) -> bool { self.0.orchestration.state.locked().interop.host.is_some() }

    pub async fn ensure_interop_host(&self) -> omgui_util_api::error::Result<()> {
        self.start_orchestration();
        let _start = self.0.orchestration.host_start.lock().await;
        if !self.has_interop_host() {
            let host = HttpHost::start(vec![("loa".into(), self.interop_server())]).await
                .map_err(|error| omgui_util_api::error::err(Errc::Internal, error.to_string()))?;
            self.set_interop_host(Arc::new(host));
        }
        Ok(())
    }

    pub fn delegated_interop_tools(&self, harness: &str) -> Vec<ToolSpec> { self.0.orchestration.state.locked().interop.tools(Some(harness), true) }

    pub fn interop_injects(&self, harness: &str) -> bool {
        self.adapter(harness).is_some_and(|adapter| adapter.caller_restriction().is_none())
            && self.config().load_shared().is_ok_and(|config| config.interop.inject(harness))
    }

    pub(super) fn with_rust_resources<T>(&self, run: impl FnOnce(&mut Option<super::resources::Resources>) -> T) -> T {
        run(&mut self.0.orchestration.state.locked().interop.resources)
    }

    pub(crate) fn stage_lsp(&self, harness: &str, config: &mut SessionConfig) -> Option<Arc<super::Route>> {
        config.lsp_broker = None;
        if harness != omgui_harness_omp::HARNESS { return None; }
        let mut state = self.0.orchestration.state.locked();
        let interop = &mut state.interop;
        let resources = interop.resources.as_mut()?;
        let ctx = interop.callers.get(&config.session_id).map(|caller| &caller.ctx);
        let child = interop.live.get(&config.session_id).or_else(|| interop.idle.get(&config.session_id));
        resources.register(self, config, ctx, child)
    }

    pub fn prepare_interop(&self, harness: &str, config: &mut SessionConfig) {
        self.start_orchestration();
        let Some(adapter) = self.adapter(harness) else { return; };
        let parent = self.snapshot(&config.session_id).ok().and_then(|dom| dom.root()?.str_attr(attr::PARENT_SESSION).map(str::to_owned));
        self.prepare_interop_config(harness, &adapter.capabilities(), config, parent);
    }

    pub fn prepare_interop_config(&self, harness: &str, caps: &Capabilities, config: &mut SessionConfig, parent: Option<String>) {
        let Ok(settings) = self.config().load_shared() else { return; };
        let defaults = ProjectTools::default();
        let project = settings.projects.get(config.project.as_deref().unwrap_or_default()).unwrap_or(&defaults);
        let delegated = config.delegated_access.is_some();
        let disabled = std::cell::LazyCell::new(|| omgui_mcp::session_disabled_tools(project));
        let disable = |name: &String| {
            if !config.disabled_tools.contains(name) { config.disabled_tools.push(name.clone()); }
        };
        if let Some(access) = config.delegated_access {
            let support = self.adapter(harness).map(|adapter| adapter.delegation_support());
            let setting = settings.interop.allow_unverified_levels(harness);
            config.allow_unverified = support.as_ref().is_some_and(|support|
                super::select_level(support, harness, setting, Some(access), AccessLevel::Full).is_ok_and(|(_, caveat)| caveat.is_some()));
            project.disabled_tools.iter().for_each(disable);
            if config.delegated_caveat.is_some() || matches!(harness, "claude-code" | "codex") && access != AccessLevel::Full {
                self.forget_interop_caller(&config.session_id);
                config.mcp_servers.clear();
                config.host_tools.clear();
                config.allowed_tools.clear();
                return;
            }
            config.delegated_commands = settings.interop.commands(harness);
            config.delegation_source_cwd = parent.as_deref().and_then(|parent|
                self.delegation_source_cwd(parent, access, &settings.interop));
        } else {
            disabled.iter().for_each(disable);
        }
        if !settings.interop.inject(harness) || !(caps.host_tools || caps.mcp_servers)
            || self.adapter(harness).is_none_or(|adapter| adapter.caller_restriction().is_some())
        {
            return;
        }
        let mut state = self.0.orchestration.state.locked();
        let use_mcp = state.interop.register(config, harness, caps, parent);
        let enabled = |name: &str| !interop_tool_disabled(project, &disabled, name);
        config.allowed_tools.retain(|name| enabled(name));
        if caps.host_tools && !use_mcp {
            let questions = delegated && state.interop.live.contains_key(&config.session_id);
            let mut tools = state.interop.tools(Some(harness), questions);
            tools.retain(|tool| enabled(&tool.name));
            for tool in &mut tools {
                scope_interop_tool(tool, self, &config.session_id, config.project.clone());
            }
            config.host_tools.extend(tools);
        }
    }

    fn delegation_source_cwd(&self, parent: &str, access: AccessLevel, policy: &InteropSettings) -> Option<PathBuf> {
        let mut current = parent.to_owned();
        let mut seen = HashSet::new();
        while seen.insert(current.clone()) {
            let dom = self.snapshot(&current).ok()?;
            let root = dom.root()?;
            let harness = root.str_attr(attr::HARNESS)?;
            let delegated = root.attr(attr::DELEGATED_ACCESS).is_some();
            let child = delegated || root.attr(attr::PARENT_CALL).is_some();
            let authorized = match harness {
                "omp" => true,
                "antigravity" | "claude-code" | "codex" => access != AccessLevel::ReadOnly && policy.inject(harness)
                    && if child { delegated } else { policy.follows_caller_mode(harness) },
                _ => false,
            };
            if !authorized { return None; }
            if child {
                if root.int_attr(attr::PARENT_CALL)? <= 0 { return None; }
                current = root.str_attr(attr::PARENT_SESSION)?.to_owned();
                continue;
            }
            if root.attr(attr::PARENT_SESSION).is_some() && root.attr(attr::FORKED_AT).is_none() { return None; }
            let cwd = PathBuf::from(root.str_attr(attr::CWD)?);
            return cwd.is_absolute().then_some(cwd);
        }
        None
    }

    pub fn forget_interop_caller(&self, id: &str) { self.0.orchestration.state.locked().interop.forget(id); }

    pub fn handle_interop(&self, request: Request) {
        self.start_orchestration();
        self.with_orchestration(|runtime| super::handle(runtime, request, true));
    }

    pub async fn interop(&self, session: impl Into<String>, operation: Operation) -> Option<Reply> {
        self.start_orchestration();
        self.0.orchestration.executor.get()?;
        let send = self.0.orchestration.state.locked().interop.send.clone();
        super::submit(send, session.into(), operation).await
    }

    pub async fn delegate(&self, parent: &str, request: Delegate) -> Outcome {
        match self.interop(parent, Operation::Delegate(request)).await {
            Some(Reply::Delegate(result)) => result,
            _ => Err("interop_busy"),
        }
    }

    pub fn answer_delegation_card(&self, id: &str, decision: NodeId, answer: &Answer) -> Option<Result<(), String>> {
        self.with_orchestration(|runtime| {
            let writer = runtime.writer(id)?;
            let (kind, request) = writer.with_dom(|dom| {
                let node = dom.get(decision)?;
                Some((node.kind, node.str_attr(attr::REQUEST_ID)?.to_owned()))
            })?;
            let answer_card = match (kind, request.as_str()) {
                (omgui_core_api::ElementKind::Decision, launch_review::REQUEST) => launch_review::answer_card,
                (omgui_core_api::ElementKind::Decision, child_decisions::QUESTION_REQUEST) => child_decisions::answer_card,
                _ => return crate::extensions::answer_card(runtime, id, decision, answer, &request),
            };
            Some(answer_card(runtime, &writer, id, decision, answer).map_err(str::to_owned))
        })
    }

    pub fn reserve_delegated_turn(&self, id: &str) -> Result<(), &'static str> {
        self.with_orchestration(|runtime| super::reserve_turn(runtime, id))
    }
    pub fn begin_delegated_send(&self, id: &str) -> Option<DelegatedSend> { self.with_orchestration(|runtime| super::begin_send(runtime, id)) }
    pub fn opens_delegated_turn(&self, send: &DelegatedSend, id: &str) -> bool { self.with_orchestration(|runtime| super::opens_current_turn(send, runtime, id)) }
    pub fn starting_delegation(&self, id: &str) -> bool { self.0.orchestration.state.locked().interop.live.contains_key(id) }
    pub fn is_active_child(&self, parent: &str, child: &str) -> bool { self.with_orchestration(|runtime| super::is_active_child(runtime, parent, child)) }
    pub fn detach_delegation(&self, parent: &str, child: &str) { self.with_orchestration(|runtime| super::detach(runtime, parent, child)); }
    pub fn cancel_delegation(&self, parent: &str, child: &str) { self.with_orchestration(|runtime| super::cancel(runtime, parent, child)); }
    pub(crate) fn close_delegations(&self, id: &str, writer: Option<&SessionWriter>) {
        self.with_orchestration(|runtime| {
            runtime.state.sent.remove(id);
            runtime.state.observed.remove(id);
            runtime.state.waiting_notice.remove(id);
            runtime.state.interop.forget(id);
            super::closing(runtime, id, writer);
        });
    }
    pub fn finish_delegation(&self, id: &str, status: JobStatus, text: String) {
        self.with_orchestration(|runtime| runtime.finish_delegation(id, status, text));
    }
    pub fn release_orchestration(&self, id: &str) { self.with_orchestration(|runtime| release(runtime, id)); }

    fn orchestration_closed(&self, session: &str) {
        self.with_orchestration(|runtime| {
            if self.binding(session).is_some() { return; }
            changed(runtime, session, EventKind::Closed);
        });
    }

    pub(super) fn observe_orchestration(&self, session: &str) { self.observe_revision(session, None); }

    fn observe_revision(&self, session: &str, revision: Option<u64>) {
        self.with_orchestration(|runtime| {
            let Some((writer, marker)) = self.orchestration_revision(session) else { return; };
            let cursor = match runtime.state.observed.get_mut(session) {
                Some(cursor) => cursor,
                None => runtime.state.observed.entry(session.to_owned()).or_insert_with(|| Cursor::new(&writer, &marker)),
            };
            let same_binding = Arc::ptr_eq(&cursor.revision, &marker);
            if same_binding {
                if revision.zip(cursor.seq).is_some_and(|(emitted, observed)| observed >= emitted) { return; }
            } else if cursor.writer.as_ptr() == Arc::as_ptr(&writer) {
                cursor.revision = marker;
            } else {
                *cursor = Cursor::new(&writer, &marker);
            }
            let first = cursor.seq.is_none();
            let Some(changes) = writer.with_dom(|dom| {
                let previous_seq = cursor.seq.replace(dom.seq());
                if same_binding && previous_seq == Some(dom.seq()) { return None; }
                let mut changes = Vec::new();
                if same_binding && previous_seq.is_some_and(|seq| seq >= cursor.revision.load(Ordering::Relaxed)) {
                    return Some(changes);
                }
                let previous = cursor.turn;
                cursor.turn = dom.turns().next_back().map(|turn| (turn.id, turn.is_open_turn()));
                if first {
                    changes.push(EventKind::Loaded);
                } else {
                    for node in dom.turns().filter(|node| previous.is_none_or(|(last, _)| node.id >= last)) {
                        let new = previous.is_none_or(|(last, _)| node.id > last);
                        if new { changes.push(EventKind::TurnStarted); }
                        if !node.is_open_turn() && (new || previous.is_some_and(|(_, was_open)| was_open))
                            && let Some(status) = node.str_attr(attr::STATUS).and_then(TurnStatus::parse)
                        {
                            changes.push(EventKind::TurnEnded { turn: node.id.0, status: status.as_str().into() });
                        }
                    }
                }
                let previous = cursor.waiting.len();
                cursor.waiting.retain(|id| dom.get(*id).is_some_and(|node| node.is_waiting_decision()));
                let answered = cursor.waiting.len() != previous;
                for node in dom.waiting_decisions() {
                    if cursor.waiting.insert(node.id) {
                        changes.push(EventKind::DecisionWaiting { decision: node.id.0 });
                    }
                }
                if answered { changes.push(EventKind::DecisionAnswered); }
                Some(changes)
            }) else { return; };
            if let Some((turn, open)) = cursor.turn
                && runtime.state.sent.get(session).is_some_and(|previous| Some(turn) != **previous || !open)
            {
                runtime.state.sent.remove(session);
            }
            for change in changes { runtime.batch(|runtime| changed(runtime, session, change)); }
            if !first { runtime.batch(|runtime| child_decisions::changed(runtime, session)); }
            release(runtime, session);
        });
    }

    pub fn prepare_orchestrated_prompt(&self, id: &str, prompt: &mut Prompt) {
        self.start_orchestration();
        self.with_orchestration(|runtime| crate::extensions::prepare_send(runtime, id, prompt));
    }
}

fn changed(runtime: &mut Runtime<'_>, id: &str, change: EventKind) {
    crate::extensions::changed(runtime, id, &change);
    if matches!(change, EventKind::Loaded) { child_decisions::changed(runtime, id); }
    runtime.state.interop.session_tools.notify();
    match change {
        EventKind::Loaded => super::finish_turn(runtime, id, None),
        EventKind::TurnEnded { turn, .. } => super::finish_turn(runtime, id, Some(NodeId(turn))),
        EventKind::Closed => super::release_ready(runtime),
        _ => {}
    }
}

fn release(runtime: &mut Runtime<'_>, id: &str) {
    crate::extensions::ready(runtime, id);
    super::release_ready(runtime);
}

impl Application {
    pub fn track_orchestration_send(&self, id: &str) {
        self.with_orchestration(|runtime| runtime.mark_sent(id));
    }

    pub fn clear_orchestration_send(&self, id: &str) {
        self.with_orchestration(|runtime| runtime.send_failed(id, None, None));
    }

    pub fn shutdown_orchestration(&self) {
        self.with_orchestration(|runtime| {
            runtime.state.admission.stopped = true;
            if let Some(resources) = &mut runtime.state.interop.resources { resources.shutdown(); }
            crate::extensions::shutdown(runtime);
        });
    }

    pub fn delegation_ancestors(&self, session: &str) -> Result<Vec<String>, &'static str> {
        self.with_orchestration(|runtime| super::ancestors(runtime, session))
    }

    pub(crate) fn delegation_launchers(&self, session: &str) -> Result<Vec<String>, &'static str> {
        self.with_orchestration(|runtime| super::launchers(runtime, session))
    }
}

impl Application {
    pub(crate) fn forget_delegation_target(&self, id: &str) { self.0.orchestration.state.locked().targets.remove(id); }

    pub(crate) async fn probe_delegation_targets(&self, target: Option<&str>) -> bool {
        let _probe = self.0.orchestration.target_probe.lock().await;
        let Ok(config) = self.config().load_shared() else { return false };
        let candidates = {
            let state = self.0.orchestration.state.locked();
            let adapters = self.0.adapters.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            adapters.iter().filter(|(id, row)| target.is_none_or(|target| target == **id)
                && config.interop.target(id) && state.needs_probe(id, &row.adapter))
                .map(|(&id, row)| (id, row.adapter.clone())).collect::<Vec<_>>()
        };
        let availability = futures::future::join_all(candidates.into_iter().map(|(id, adapter)| async move {
            let availability = adapter.availability().await;
            (id, adapter, availability)
        })).await;
        let mut state = self.0.orchestration.state.locked();
        let mut complete = true;
        for (id, adapter, availability) in availability {
            if self.adapter(id).is_none_or(|current| !Arc::ptr_eq(&current, &adapter)) { continue; }
            if state.targets.get(id).is_some_and(|target| target.is_current(&adapter)) { continue; }
            let configured = self.config().load_shared().ok().and_then(|config| config.harness.executables.get(id).cloned());
            let cli_probed = adapter.harness() == "opencode" && adapter.delegation_reason().is_none()
                && adapter.interop_restriction().is_none() && (adapter.can_be_delegation_target() || adapter.delegation_support().supports_any(true));
            if availability.status == AvailabilityStatus::Unknown && !cli_probed {
                complete = false;
                continue;
            }
            state.targets.insert(id.to_owned(), TargetInfo {
                label: id.to_owned(),
                available: availability.is_ready() || cli_probed,
                executable: availability.executable.or(configured),
                adapter: Arc::downgrade(&adapter),
            });
        }
        complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core_api::{DecisionStatus, Draft, ElementKind, Value};
    use omgui_core_api::DecisionKind;
    use crate::delegation::tests::{job, scripted};
    use tokio::time::{Duration, timeout};

    #[tokio::test]
    async fn scoped_host_tool_observes_project_alias_revocation_and_restoration() {
        let (_dir, app) = Application::test_local("local");
        let calls = Arc::new(AtomicU64::new(0));
        let observed = calls.clone();
        let mut tool = ToolSpec {
            name: "delegate".into(), description: String::new(), input_schema: serde_json::json!({}),
            read_only: false, destructive: false,
            run: Arc::new(move |_, _| {
                observed.fetch_add(1, Ordering::Relaxed);
                Box::pin(async { Ok(omgui_tools_api::ToolOutput::text("allowed")) })
            }),
        };
        scope_interop_tool(&mut tool, &app, "session", Some("restricted".into()));
        let invoke = |id: &str| (tool.run)(CallCtx { session_id: id.to_owned(), ..Default::default() }, serde_json::Value::Null);
        invoke("session").await.unwrap();
        app.config().edit(|cfg| {
            let project = cfg.projects.entry("restricted".into()).or_default();
            project.disabled_mcp_tools.entry("loa".into()).or_default().insert("loa/delegate".into());
        }).unwrap();
        assert_eq!(invoke("session").await.unwrap_err().code, Errc::PermissionDenied);
        assert!(current_tool_enabled(&app, Some("other"), "delegate").unwrap());
        app.config().edit(|cfg| {
            let project = cfg.projects.get_mut("restricted").unwrap();
            project.disabled_mcp_tools.clear();
            project.disabled_tools.insert("mcp__omgui_1234abcd_loa_delegate".into());
        }).unwrap();
        assert_eq!(invoke("session").await.unwrap_err().code, Errc::PermissionDenied);
        app.config().edit(|cfg| {
            let project = cfg.projects.get_mut("restricted").unwrap();
            project.disabled_tools.clear();
            project.disabled_mcp_tools.entry("unrelated".into()).or_default().insert("delegate".into());
        }).unwrap();
        assert_eq!(invoke("other").await.unwrap_err().code, Errc::PermissionDenied);
        invoke("session").await.unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn reserved_transport_leaves_failed_delivery_to_the_reserving_caller() {
        let (_dir, app, harness) = scripted(&["child"]).await;
        let binding = app.binding("child").unwrap();
        let owner = app.with_orchestration(|runtime| runtime.mark_sent("child"));
        app.library().live("child").unwrap().writer.close();
        let prompt = Prompt { text: "deliver".into(), ..Default::default() };
        let target = crate::session::PromptTarget::Reserved(&binding);
        assert_eq!(app.send_to("child", prompt, target).await.unwrap_err().code, Errc::Closed);
        assert_eq!(harness.seen().prompts.len(), 1);
        app.with_orchestration(|runtime| {
            assert!(Arc::ptr_eq(&runtime.state.sent["child"], &owner));
            runtime.send_failed("child", Some(owner), None);
            assert!(!runtime.state.sent.contains_key("child"));
        });
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn rejected_direct_follow_up_returns_the_child_to_idle_without_a_second_notice() {
        let (_dir, app, harness) = scripted(&["parent", "child"]).await;
        let args = serde_json::from_value(serde_json::json!({"task":"test","harness":"scripted"})).unwrap();
        let parent = app.library().live("parent").unwrap().writer;
        let child = app.library().live("child").unwrap().writer;
        let initial = app.with_orchestration(|runtime| job(runtime, &parent, "child", &args, true));
        crate::delegation::record_lineage(&child, "parent", initial, "child", AccessLevel::ReadOnly).unwrap();
        app.finish_delegation("child", JobStatus::Done, "completed".into());
        let mut events = app.subscribe_orchestration();
        child.close();
        let prompt = Prompt { text: "follow up".into(), ..Default::default() };
        let error = app.send_with_mode("child", prompt, None).await.err().unwrap().into_error();
        assert_eq!(error.code, Errc::Closed);
        assert_eq!(harness.seen().prompts.len(), 1);
        app.with_orchestration(|runtime| {
            assert!(!runtime.state.sent.contains_key("child"));
            assert!(!runtime.state.interop.live.contains_key("child"));
            let idle = &runtime.state.interop.idle["child"];
            assert!(idle.follow_up);
            assert_eq!(idle.status.borrow()["status"], "failed");
            assert_eq!(crate::delegation::running_counts(runtime, "parent", ""), (0, 0));
        });
        assert!(matches!(events.try_recv(), Err(broadcast::error::TryRecvError::Empty)));
        assert_eq!(parent.with_dom(|dom| dom.get(initial).unwrap().text.clone()), "completed");
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn replacement_binding_rejects_and_settles_the_opening_before_transport() {
        let (_dir, app, harness) = scripted(&["parent", "child"]).await;
        let args = serde_json::from_value(serde_json::json!({"task":"test","harness":"scripted"})).unwrap();
        let wrong = app.binding("parent").unwrap();
        let mut status = app.with_orchestration(|runtime| {
            let writer = runtime.writer("parent").unwrap();
            job(runtime, &writer, "child", &args, false);
            let status = runtime.state.interop.live["child"].status.subscribe();
            runtime.send("child", Prompt::default(), sessions::Dispatch::Bound(wrong));
            assert!(runtime.state.sent.contains_key("child"));
            status
        });
        let failed = timeout(Duration::from_secs(3), status.wait_for(|value| value["status"] == "failed")).await.unwrap().unwrap();
        assert!(failed["text"].as_str().unwrap().contains("binding was replaced"));
        drop(failed);
        assert!(harness.seen().prompts.is_empty());
        app.with_orchestration(|runtime| {
            assert!(!runtime.state.sent.contains_key("child"));
            assert!(!runtime.state.interop.live.contains_key("child"));
            assert!(runtime.state.interop.idle.contains_key("child"));
        });
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn stale_notice_failure_cannot_release_a_newer_send_on_the_same_turn() {
        let (_dir, app, _) = scripted(&["parent"]).await;
        let mut notices = app.subscribe_orchestration();
        let newer = app.with_orchestration(|runtime| {
            let reject = sessions::Dispatch::Notice(Box::new(|_| Box::pin(async {
                omgui_util_api::error::fail(Errc::Closed, "old notice rejected")
            })));
            runtime.send("parent", Prompt::default(), reject);
            let old = runtime.state.sent["parent"].clone();
            let newer = runtime.mark_sent("parent");
            assert_eq!(*old, *newer);
            assert!(!Arc::ptr_eq(&old, &newer));
            newer
        });
        let event = timeout(Duration::from_secs(3), notices.recv()).await.unwrap().unwrap();
        assert!(matches!(event, OrchestrationEvent::Notice(text) if text.contains("old notice rejected")));
        app.with_orchestration(|runtime| assert!(Arc::ptr_eq(&runtime.state.sent["parent"], &newer)));
        app.clear_orchestration_send("parent");
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn nested_batches_dispatch_only_their_own_jobs() {
        let (_dir, app) = Application::test_local("local");
        let (sender, events) = std::sync::mpsc::channel();
        let record = |name: &'static str| {
            let sender = sender.clone();
            move |_: Application| {
                sender.send(name).unwrap();
                std::future::ready(())
            }
        };
        app.with_orchestration(|runtime| {
            runtime.defer(record("first"));
            runtime.batch(|nested| nested.defer(record("nested")));
            assert_eq!(events.try_recv().unwrap(), "nested");
            runtime.defer(record("last"));
            assert!(events.try_recv().is_err());
        });
        assert_eq!(events.try_iter().collect::<Vec<_>>(), ["first", "last"]);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn delayed_text_event_observes_intervening_decisions_and_turn_end() {
        let id = "stream";
        let (_dir, app, _) = crate::delegation::tests::scripted(&[id]).await;
        let log = crate::tests::fixture::History::new(app.library().live(id).unwrap().writer);
        let (turn, message) = log.entry(TurnStatus::Running, "");
        app.observe_orchestration(id);
        let status = || app.with_orchestration(|runtime| child_decisions::status(runtime, id, None));
        let busy = || app.with_orchestration(|runtime| crate::delegation::session_tools::busy(runtime, id));
        let append = || {
            log.commit(Draft::append(message, "more"));
            log.writer.with_dom(Dom::seq)
        };
        let emitted = append();
        let attrs = [(attr::KIND, Value::from(DecisionKind::Question)), (attr::STATUS, DecisionStatus::Waiting.into())];
        let decision = log.commit(Draft::insert(log.root, ElementKind::Decision, attrs, "Question")).node;
        append();
        app.observe_revision(id, Some(emitted));
        assert_eq!(status()["status"], "waiting_for_input");

        app.track_orchestration_send(id);
        log.commit(Draft::remove(decision));
        log.status(turn, TurnStatus::Done);
        app.observe_revision(id, Some(append()));
        assert_eq!(status()["status"], "working");
        assert!(!busy());

        app.track_orchestration_send(id);
        assert!(busy());
        app.observe_revision(id, Some(append()));
        assert!(!busy());
        app.shutdown().await.unwrap();
    }
}
