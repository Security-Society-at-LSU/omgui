use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Poll, Waker};
use std::time::Duration;

use futures::FutureExt as _;
use omgui_bus::{Changes, SessionWriter};
use omgui_p2p::binding::Peers;
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_api::{BtwRecord, DeliveryError, Feature, Prompt, SessionEvent, SessionState};
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_mcp::DropGuard;
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{Dom, Draft, ElementKind, Op, Patch, PatchSink, SessionMode, TextUpdate, TurnStatus, attr};
use omgui_core_api::{Node, NodeId};
use omgui_core_api::answer;
use omgui_session::{library::{Closing, Creating, Live}, plan, rewind};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, Result, fail};
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock};
use omgui_task::OwnedTask;

use crate::policy::{effective_access, missing_resume_folder, plan_access_block};
use crate::decision::DecisionWatch;
use crate::session_activity::spawn_btw_observer;
use crate::session_controls;
use crate::turn_policy::TurnPolicy;
use crate::{AppEvent, Application, RegisteredAdapter};

mod prompt_queue;
mod services;
use omgui_session::workspace::PromptDelivery;
use omgui_harness_api::workspace::{PromptMode, QueuedDelivery};
use prompt_queue::PromptQueue;

use omgui_session::services::Retirement;

struct Retiring {
    shutdown: Retirement,
    writer: Weak<SessionWriter>,
    next_request: NodeId,
}

struct BindingSink {
    writer: Arc<SessionWriter>,
    retired: Mutex<bool>,
}

impl PatchSink for BindingSink {
    fn read(&self, f: &mut dyn FnMut(&Dom)) { self.writer.read(f); }

    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        let _admission = if matches!(draft, Draft::Insert { kind: ElementKind::Turn | ElementKind::Decision, .. }) {
            let retired = self.retired.locked();
            if *retired { return fail(Errc::Closed, "the harness binding was retired"); }
            Some(retired)
        } else { None };
        self.writer.commit_at(draft, ts)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        self.writer.reconcile_text_at(node, update, ts)
    }
}

type Launch = (Arc<dyn HarnessSession>, Option<Creating>, Option<ManagedLaunch>);

enum LaunchMode<'a> {
    ExpectPlanOnly(bool),
    Resume(Option<&'a Arc<SessionWriter>>),
    External,
}

pub(super) async fn check_admission(running: &dyn HarnessSession, admission: Result<()>) -> Result<()> {
    if admission.is_err() { let _ = running.shutdown().await; }
    admission
}

struct OrdinaryLaunch {
    config: SessionConfig,
    tools: Option<DropGuard>,
}

struct ManagedLaunch {
    ordinary: OrdinaryLaunch,
    sink: Arc<BindingSink>,
}

#[derive(Default)]
pub(super) struct Sessions {
    pub(super) slots: HashMap<String, Arc<Slot>>,
    pub(super) model_catalogs: HashMap<String, Vec<omgui_harness_api::workspace::ModelChoice>>,
    stopping: bool,
}

#[derive(Default)]
pub(super) struct Slot {
    pub(super) lane: RwLock<()>,
    send: AsyncMutex<()>,
    state: Arc<Mutex<SlotState>>,
}

#[derive(Default)]
struct SlotState {
    bound: Option<Bound>,
    retiring: Option<Retiring>,
    staged: Staged,
    disconnect: Option<String>,
    closing: bool,
    resume_observer: Option<Waker>,
}

#[derive(Default)]
struct Staged {
    policy: TurnPolicy,
    lsp: Option<Arc<crate::delegation::Route>>,
    btw: Option<tokio::sync::mpsc::UnboundedReceiver<SessionEvent>>,
}

type BtwHistory = Arc<Mutex<Vec<BtwRecord>>>;

struct Bound {
    _observers: (Option<OwnedTask>, OwnedTask, OwnedTask),
    running: Arc<dyn HarnessSession>,
    writer: Arc<SessionWriter>,
    managed: Option<ManagedLaunch>,
    lsp: Option<Arc<crate::delegation::Route>>,
    decisions: Arc<DecisionWatch>,
    orchestration_revision: Arc<AtomicU64>,
    turn_policy: Arc<Mutex<TurnPolicy>>,
    answer: Arc<AsyncMutex<()>>,
    prompts: PromptQueue,
    btw: BtwHistory,
}

impl Bound {
    fn stop_requests(&mut self) -> Option<OrdinaryLaunch> {
        self.lsp = None;
        let launch = self.managed.take()?;
        *launch.sink.retired.locked() = true;
        Some(launch.ordinary)
    }

    async fn settle(&mut self, delete: bool) {
        drop(self.stop_requests());
        if !delete { self.prompts.reject_undelivered(&self.writer); }
        self.decisions.settle(&self.writer, &self.answer).await;
    }

    fn closed_reason(&self) -> Option<String> {
        (self.running.state() == SessionState::Closed).then(|| {
            self.running.disconnect_reason().unwrap_or_else(|| "The harness connection closed.".into())
        })
    }
}

pub(crate) enum PromptTarget<'a> {
    Send(Option<&'a Arc<SessionWriter>>),
    Queue(&'a Slot),
    Steer(Arc<dyn HarnessSession>, NodeId),
    Prepared(Option<&'a Arc<dyn HarnessSession>>, Option<(String, bool)>),
    Reserved(&'a Arc<dyn HarnessSession>),
}

impl SlotState {
    fn ensure_open(&self) -> Result<()> {
        Errc::Closed.reject_if(self.closing, "the session is closing")
    }

    fn unused(&self) -> bool {
        !self.closing && self.bound.is_none() && self.retiring.is_none() && self.disconnect.is_none()
    }

    fn selected_mut(&mut self, running: &Arc<dyn HarnessSession>) -> Option<&mut Bound> {
        self.bound.as_mut().filter(|bound| Arc::ptr_eq(&bound.running, running))
    }

    fn live(&mut self) -> Option<&mut Bound> {
        if self.closing { return None; }
        self.bound.as_mut().filter(|bound| bound.running.state() != SessionState::Closed)
    }

    fn current(&mut self, running: &Arc<dyn HarnessSession>) -> bool {
        self.live().is_some_and(|bound| Arc::ptr_eq(&bound.running, running))
    }

    fn disconnect_reason(&self) -> Option<String> {
        if self.closing { return None; }
        self.bound.as_ref().map_or_else(|| self.disconnect.clone(), Bound::closed_reason)
    }
}

impl Slot {
    pub(super) fn binding(&self) -> Option<Arc<dyn HarnessSession>> { Some(self.state.locked().live()?.running.clone()) }

    pub(super) fn has_queued(&self, running: &Arc<dyn HarnessSession>) -> bool {
        self.state.locked().selected_mut(running).is_some_and(|bound| bound.prompts.pending())
    }
}

pub struct OpenSession {
    pub live: Live,
    pub dom: Dom,
    pub recovery: Result<Option<rewind::Recovery>>,
}

pub struct CloseSession {
    app: Application,
    id: String,
    slot: Arc<Slot>,
    journal: Option<Closing>,
}

impl Drop for CloseSession {
    fn drop(&mut self) {
        let mut sessions = self.app.0.sessions.locked();
        let mut state = self.slot.state.locked();
        drop(self.journal.take());
        state.closing = false;
        if let Some(observer) = state.resume_observer.take() { observer.wake(); }
        if Arc::strong_count(&self.slot) == 2 && state.unused() {
            sessions.slots.remove(&self.id);
        }
    }
}

impl CloseSession {
    pub async fn finish(mut self, delete: bool, interrupt: bool) -> Result<()> {
        if delete && let Some(launch) = self.slot.state.locked().bound.as_mut().and_then(|bound| bound.managed.as_mut()) {
            launch.ordinary.tools = None;
        }
        let _lane = self.slot.lane.write().await;
        if self.journal.is_none() { self.journal = self.app.reserve_journal_close(&self.id)?; }
        self.app.close_delegations(&self.id, self.journal.as_ref().map(Closing::writer));
        self.app.forget_host_prompts(&self.id);
        let (bound, retiring) = {
            let mut state = self.slot.state.locked();
            (state.bound.take(), state.retiring.take())
        };
        self.app.take_close_hooks(&self.id).await;
        let retired = match retiring {
            Some(previous) => previous.shutdown.await,
            None => Ok(()),
        };
        let shutdown = if let Some(mut bound) = bound {
            bound.settle(delete).await;
            self.app.forget_decisions(&self.id, &bound.decisions);
            if interrupt { let _ = tokio::time::timeout(Duration::from_secs(5), bound.running.interrupt()).await; }
            bound.running.shutdown().await
        } else {
            Ok(())
        };
        let result = match &self.journal {
            Some(journal) => journal.finish(delete).map(|closed| closed || delete),
            None if delete => self.app.library().delete(&self.id).map(|()| true),
            None => Ok(false),
        };
        if result? { self.app.publish(AppEvent::Closed { session: self.id.clone() }); }
        retired.and(shutdown)
    }
}

impl Application {
    pub(super) fn slot(&self, id: &str) -> Result<Arc<Slot>> {
        let mut sessions = self.0.sessions.locked();
        if sessions.stopping { return fail(Errc::Closed, "the application is shutting down"); }
        Ok(Arc::clone(sessions.slots.entry(id.to_owned()).or_default()))
    }

    pub(super) fn existing_slot(&self, id: &str) -> Option<Arc<Slot>> {
        self.0.sessions.locked().slots.get(id).cloned()
    }

    fn require_slot(&self, id: &str) -> Result<Arc<Slot>> {
        self.existing_slot(id).ok_or_else(|| missing_binding(id))
    }

    pub fn binding(&self, id: &str) -> Option<Arc<dyn HarnessSession>> { self.existing_slot(id)?.binding() }

    pub(crate) fn orchestration_revision(&self, id: &str) -> Option<(Arc<SessionWriter>, Arc<AtomicU64>)> {
        self.with_live(id, |bound| (bound.writer.clone(), bound.orchestration_revision.clone()))
    }

    pub fn snapshot(&self, id: &str) -> Result<Arc<Dom>> { self.library().load(id) }

    pub(super) fn require_adapter(&self, harness: &str) -> Result<RegisteredAdapter> {
        self.registered(harness).ok_or_else(|| omgui_util_api::error::err(Errc::Unsupported, format!("Harness {harness} isn't available here")))
    }

    pub fn open_session(&self, id: &str) -> Result<OpenSession> {
        let slot = self.slot(id)?;
        let (fresh, live) = {
            let state = slot.state.locked();
            if state.closing { return fail(Errc::Busy, "the session is closing"); }
            let fresh = self.library().live(id).is_none();
            (fresh, self.library().open(id))
        };
        let live = live.inspect_err(|_| self.prune_slot(id, &slot))?;
        let recovery = rewind::recover(&live);
        let dom = (|| -> Result<Dom> {
            let harness = live.writer.with_dom(|dom| dom.root()?.str_attr(attr::HARNESS).map(str::to_owned));
            let mut dom = match harness.as_deref().and_then(|name| self.adapter(name)) {
                Some(adapter) => live.restore_fork_lineage(adapter.as_ref())?,
                None => live.writer.with_dom(Dom::clone),
            };
            if fresh && matches!(&recovery, Ok(None | Some(rewind::Recovery::Completed { .. } | rewind::Recovery::DeliveryUncertain { .. }))) {
                omgui_codec::ledger::cancel_stale(&dom, &DomWriter::new(&*live.writer))?;
                self.cancel_stale_host_prompts(id, &live.writer)?;
                if dom.seq() != live.writer.seq() { dom = live.writer.with_dom(Dom::clone); }
            }
            Ok(dom)
        })().inspect_err(|_| {
            if fresh { let _ = self.library().close(id); }
            self.prune_slot(id, &slot);
        })?;
        Ok(OpenSession { live, dom, recovery })
    }

    async fn admit_delegated(&self, adapter: &dyn Adapter, config: &mut SessionConfig, recorded: Option<&Node>) -> Result<()> {
        let saved = recorded.and_then(session_controls::permission_ceiling);
        let Some(access) = config.delegated_access.or(saved) else { return Ok(()) };
        Errc::InvalidArgument.reject_if(saved.is_some_and(|ceiling| access > ceiling), "access_escalation_denied")?;
        if recorded.is_none() && let Some(reason) = adapter.interop_restriction() { return fail(Errc::Unsupported, reason); }
        let cwd = recorded.and_then(|root| root.str_attr(attr::CWD)).filter(|path| !path.is_empty())
            .map(std::path::Path::new).unwrap_or(&config.cwd);
        let harness = adapter.harness();
        let settings = self.config().load_shared()?;
        if !settings.interop.target(harness) { return fail(Errc::PermissionDenied, "target_disabled"); }
        Errc::PermissionDenied.reject_if(matches!(harness, "claude-code" | "codex" | "opencode") && !adapter.launch_review(cwd)?.is_empty(),
            "launch_review_required: start a new delegation to review repository startup files")?;
        if !adapter.delegation_support().supports_any(true) { adapter.availability().await; }
        let support = adapter.delegation_support();
        let setting = settings.interop.allow_unverified_levels(harness);
        let (_, caveat) = crate::delegation::select_level(&support, harness, setting, Some(access), AccessLevel::Full).map_err(|code| {
            match adapter.delegation_reason() {
                Some(reason) if code == "target_access_unsupported" => omgui_util_api::error::err(Errc::Unsupported, format!("target_access_unsupported: {reason}")),
                _ => omgui_util_api::error::err(if code == "access_escalation_denied" { Errc::InvalidArgument } else { Errc::Unsupported }, code),
            }
        })?;
        if let Some(root) = recorded {
            let old = root.str_attr(attr::DELEGATED_ACCESS_CAVEAT);
            Errc::Unsupported.reject_if(caveat.as_deref() != old && !crate::delegation::legacy_agy_ask_caveat(harness, access, old, caveat.as_deref()),
                "target_access_unsupported: the delegated access status changed since this session was recorded")?;
            if let Some(reason) = adapter.interop_restriction() { return fail(Errc::Unsupported, reason); }
        }
        config.delegated_access = Some(access);
        config.allow_unverified = caveat.is_some();
        config.delegated_caveat = caveat;
        Ok(())
    }

    pub(super) async fn ensure_native_interop(&self, harness: &str, config: &mut SessionConfig) -> Result<()> {
        let adapter = self.require_adapter(harness)?.adapter;
        let caps = adapter.capabilities();
        if config.app_plan || (config.mode == Some(SessionMode::Plan) && !caps.has(Feature::PlanMode)) {
            config.app_plan = true;
            return Ok(());
        }
        let inject = self.config().load_shared()?.interop.inject(harness);
        if config.delegated_access.is_none() && inject { adapter.ensure_capabilities().await; }
        let caps = adapter.capabilities();
        if inject && adapter.caller_restriction().is_none()
            && (caps.mcp_servers || config.delegated_access.is_none() && harness == "omp" && caps.has(Feature::McpPluginDirs))
        {
            self.ensure_interop_host().await?;
        }
        Ok(())
    }

    async fn prepare_native_interop(&self, harness: &str, config: &mut SessionConfig) -> Result<()> {
        self.ensure_native_interop(harness, config).await?;
        if !config.app_plan { self.prepare_interop(harness, config); }
        Ok(())
    }

    async fn stage_binding(&self, harness: &str, config: &mut SessionConfig, app_plan: bool, writer: &Arc<SessionWriter>, tools: Option<DropGuard>) -> Result<ManagedLaunch> {
        let mut ordinary = config.clone();
        if app_plan {
            ordinary.app_plan = false;
            self.prepare_native_interop(harness, &mut ordinary).await?;
        }
        Ok(self.stage_services(harness, config, app_plan, writer, OrdinaryLaunch { config: ordinary, tools }))
    }

    fn stage_services(&self, harness: &str, config: &mut SessionConfig, plan: bool, writer: &Arc<SessionWriter>, ordinary: OrdinaryLaunch) -> ManagedLaunch {
        if plan {
            config.host_tools.clear();
            config.mcp_servers.clear();
        }
        self.stage_hooks(harness, config, true);
        let sink = Arc::new(BindingSink { writer: writer.clone(), retired: Mutex::new(false) });
        ManagedLaunch { ordinary, sink }
    }

    pub async fn start(&self, harness: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        self.start_with_tools(harness, config, None).await
    }

    pub async fn start_with_tools(&self, harness: &str, mut config: SessionConfig, tools: Option<DropGuard>) -> Result<Arc<dyn HarnessSession>> {
        let mut saved_approval = session_controls::launch_approval(&config);
        self.resolve_launch_role(harness, &mut config).await?;
        let mut config = self.session_config(harness, config, None);
        if harness == "codex" { saved_approval = session_controls::launch_approval(&config); }
        let reg = self.require_adapter(harness)?;
        let id = config.session_id.clone();
        self.admit_delegated(reg.adapter.as_ref(), &mut config, None).await?;
        let app_plan = configure_plan(&reg, &mut config, None)?;
        self.launch_inner(&id, LaunchMode::ExpectPlanOnly(app_plan), async {
            self.prepare_native_interop(harness, &mut config).await?;
            let creation = self.library().stage(&id)?;
            let writer = &creation.writer;
            self.add_project_context(&mut config).await;
            let launch = self.stage_binding(harness, &mut config, app_plan, writer, tools).await?;
            let running = reg.adapter.start(config, launch.sink.clone()).await?;
            let admission = persist_ceiling(self, &id, writer, &launch.ordinary.config, Some(&creation))
                .and_then(|()| session_controls::record_launch_approval(writer, saved_approval.as_ref()))
                .and_then(|()| if app_plan { plan::begin(&writer.with_dom(Dom::clone), writer.as_ref()).map(drop) } else { Ok(()) });
            check_admission(running.as_ref(), admission).await?;
            Ok((Arc::from(running), Some(creation), Some(launch)))
        }).await
    }

    pub async fn resume(&self, id: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        self.resume_inner(id, None, config, None).await
    }

    pub async fn resume_with_tools(&self, id: &str, config: SessionConfig, tools: Option<DropGuard>) -> Result<Arc<dyn HarnessSession>> {
        self.resume_inner(id, None, config, tools).await
    }

    pub(super) async fn resume_in(&self, id: &str, expected: &Arc<SessionWriter>, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        self.resume_inner(id, Some(expected), config, None).await
    }

    async fn resume_inner(&self, id: &str, expected: Option<&Arc<SessionWriter>>, mut config: SessionConfig, tools: Option<DropGuard>) -> Result<Arc<dyn HarnessSession>> {
        self.launch_inner(id, LaunchMode::Resume(expected), async {
            let (live, mut dom) = if let Some(live) = self.library().live(id) {
                let dom = live.writer.with_dom(Dom::clone);
                if let Some(reason) = rewind::recovery_block(&dom)? { return fail(Errc::Busy, reason); }
                (live, dom)
            } else {
                self.open_session(id)?.ready()?
            };
            let missing_harness = || omgui_util_api::error::err(Errc::NotFound, "session has no recorded harness");
            let root = dom.root().ok_or_else(missing_harness)?;
            let harness = root.str_attr(attr::HARNESS).ok_or_else(missing_harness)?.to_owned();
            let reg = self.require_adapter(&harness)?;
            config.session_id = id.to_owned();
            self.admit_delegated(reg.adapter.as_ref(), &mut config, Some(root)).await?;
            persist_ceiling(self, id, &live.writer, &config, None)?;
            if live.writer.seq() != dom.seq() { dom = live.writer.with_dom(Dom::clone); }
            let pending_model = session_controls::apply_pending_model(&mut config, &dom);
            let mut config = self.session_config(&harness, config, Some(&dom));
            if let Some(reason) = missing_resume_folder(&config.cwd) { return fail(Errc::NotFound, reason); }
            let app_plan = configure_plan(&reg, &mut config, Some(&dom))?;
            self.prepare_native_interop(&harness, &mut config).await?;
            let launch = self.stage_binding(&harness, &mut config, app_plan, &live.writer, tools).await?;
            let running = reg.adapter.resume(config, &dom, launch.sink.clone()).await?;
            let admission = if app_plan && !running.plan_only() {
                fail(Errc::Unsupported, "the harness didn't apply the requested Plan restriction")
            } else {
                let model = if pending_model { session_controls::finish_pending_model(&live.writer, launch.ordinary.config.model_role.as_deref()) } else { Ok(()) };
                model.and_then(|()| if app_plan { plan::rearm(&live.writer) } else { Ok(()) })
            };
            check_admission(running.as_ref(), admission).await?;
            Ok((Arc::from(running), None, Some(launch)))
        }).await
    }

    pub async fn launch_with(&self, id: &str, start: impl Future<Output = Result<Arc<dyn HarnessSession>>>) -> Result<Arc<dyn HarnessSession>> {
        self.launch_inner(id, LaunchMode::External, async move { Ok((start.await?, None, None)) }).await
    }

    async fn launch_inner(&self, id: &str, mode: LaunchMode<'_>,
        start: impl Future<Output = Result<Launch>>
    ) -> Result<Arc<dyn HarnessSession>> {
        let slot = self.slot(id)?;
        let _lane = slot.lane.write().await;
        self.launch_locked(&slot, id, mode, start).await
    }

    async fn launch_locked(&self, slot: &Arc<Slot>, id: &str, mode: LaunchMode<'_>,
        start: impl Future<Output = Result<Launch>>
    ) -> Result<Arc<dyn HarnessSession>> {
        if let LaunchMode::Resume(Some(writer)) = mode { verify_writer(self, id, writer)?; }
        let (retiring, closed) = {
            let mut state = slot.state.locked();
            state.ensure_open()?;
            if let Some(bound) = &state.bound {
                state.disconnect = match bound.closed_reason() {
                    None if matches!(mode, LaunchMode::Resume(_)) => return Ok(bound.running.clone()),
                    None => return fail(Errc::AlreadyExists, "the session is already running"),
                    reason => reason,
                };
            }
            (state.retiring.as_ref().map(|old| old.shutdown.clone()), state.bound.take())
        };
        self.take_close_hooks(id).await;
        if let Some(mut closed) = closed {
            closed.settle(false).await;
            self.forget_decisions(id, &closed.decisions);
            self.forget_host_prompts(id);
            let _ = closed.running.shutdown().await;
        }
        if let Some(retiring) = retiring {
            let _ = retiring.await;
            slot.state.locked().retiring = None;
        }
        struct ClearStagedLaunch<'a>(&'a Slot);
        impl Drop for ClearStagedLaunch<'_> {
            fn drop(&mut self) { self.0.state.locked().staged = Staged::default(); }
        }
        let result = async {
            let clear_staged = ClearStagedLaunch(slot);
            let (running, creation, managed) = start.await?;
            let admission = if let LaunchMode::ExpectPlanOnly(plan) = mode && plan != running.plan_only() {
                fail(Errc::Unsupported, "the harness didn't apply the requested Plan restriction")
            } else {
                self.bind_slot(id, slot, running.clone(), creation, managed)
            };
            drop(clear_staged);
            check_admission(running.as_ref(), admission).await?;
            Ok(running)
        }.await;
        if result.is_err() && self.library().live(id).is_none() { self.prune_slot(id, slot); }
        result
    }

    fn prune_slot(&self, id: &str, slot: &Arc<Slot>) {
        let mut sessions = self.0.sessions.locked();
        if Arc::strong_count(slot) == 2 && sessions.slots.get(id).is_some_and(|current| Arc::ptr_eq(current, slot))
            && slot.state.locked().unused()
        {
            sessions.slots.remove(id);
        }
    }

    pub fn bind(&self, id: &str, running: Arc<dyn HarnessSession>) -> Result<()> {
        let slot = self.slot(id)?;
        let _lane = slot.lane.try_write().map_err(|_| omgui_util_api::error::err(Errc::Busy, "the session is changing bindings"))?;
        self.bind_slot(id, &slot, running, None, None)
    }

    fn bind_slot(&self, id: &str, slot: &Slot, running: Arc<dyn HarnessSession>, creation: Option<Creating>, managed: Option<ManagedLaunch>) -> Result<()> {
        self.start_orchestration();
        self.start_host_prompts();
        self.install_peer_answer_guard();
        let mut state = slot.state.locked();
        state.ensure_open()?;
        if let Some(bound) = &state.bound {
            return Errc::AlreadyExists.reject_if(!Arc::ptr_eq(&bound.running, &running), "the session already has a binding");
        }
        let (writer, order) = match creation {
            Some(creation) => {
                let order = creation.reviews.clone();
                (self.library().publish(creation)?, order)
            }
            None => {
                let live = self.library().live(id).ok_or_else(|| omgui_util_api::error::err(Errc::Closed, "the local session journal isn't open"))?;
                (live.writer, live.reviews)
            }
        };
        let first_request = state.retiring.as_ref().filter(|old| old.writer.as_ptr() == Arc::as_ptr(&writer))
            .map_or(omgui_core_api::DOCUMENT, |old| old.next_request);
        let ((seq, delegated, orchestration_revision), revisions) = writer.watch(|dom| {
            let revision = Arc::new(AtomicU64::new(dom.seq()));
            ((dom.seq(), crate::delegated(dom), revision.clone()), (order.clone(), revision))
        }, Change::project, |batch: &mut Revision, (order, revision), dom, patches, changes| {
            if patches.iter().any(|p| !matches!(p.op, Op::Append { .. })) {
                revision.store(dom.seq(), Ordering::Relaxed);
            }
            batch.apply(order, dom, patches, changes);
        });
        let (begin, ready) = tokio::sync::oneshot::channel();
        let decisions = self.install_decision_watch(id, &running, &writer, delegated, first_request);
        let prompts = PromptQueue::default();
        let observer = BindingObserver {
            state: Arc::downgrade(&slot.state), running: running.clone(), writer: writer.clone(),
            decisions: decisions.clone(), changed: prompts.changed.clone(), order,
        };
        let task = OwnedTask::new(tokio::spawn(observer.run(Arc::downgrade(&self.0), seq, revisions, ready)));
        let exit_observer = {
            let (app, id, binding) = (Arc::downgrade(&self.0), decisions.id.clone(), Arc::clone(&running));
            OwnedTask::new(tokio::spawn(async move {
                binding.wait_closed().await;
                let Some(app) = app.upgrade().map(Application) else { return; };
                let Some(slot) = app.existing_slot(&id) else { return; };
                if let Ok(close) = app.begin_close(&id, slot, Some(&binding)) {
                    tokio::spawn(async move {
                        if let Err(error) = close.finish(false, false).await { tracing::warn!(%id, %error, "closing exited harness"); }
                    });
                }
            }))
        };
        let Staged { policy, lsp, btw: events } = std::mem::take(&mut state.staged);
        let btw = Arc::new(Mutex::new(Vec::new()));
        let btw_observer = events.map(|rx| spawn_btw_observer(running.clone(), btw.clone(), rx));
        state.disconnect = None;
        state.bound = Some(Bound {
            running, writer, managed, lsp, decisions, orchestration_revision, turn_policy: Arc::new(Mutex::new(policy)),
            _observers: (btw_observer, task, exit_observer), answer: Arc::default(), prompts, btw,
        });
        drop(state);
        self.publish(AppEvent::Bound { session: id.to_owned() });
        let _ = begin.send(());
        Ok(())
    }

    fn install_peer_answer_guard(&self) {
        let weak = Arc::downgrade(&self.0);
        self.peer_slot().set_answer_guard(Arc::new(move |peer, session, decision, values, reason| {
            let app = Application(weak.upgrade()?);
            let reply = omgui_harness_api::Answer {
                values: values.to_vec(),
                reason: reason.map(str::to_owned),
                by: peer.to_string(),
            };
            (app.local_operator_only(session, decision) || app.refuses_host_answer(session, decision, &reply))
                .then(|| "Only the local operator can answer this question, once".to_owned())
        }));
    }

    pub fn retire(&self, id: &str, running: &Arc<dyn HarnessSession>) -> Option<Retirement> {
        let slot = self.existing_slot(id)?;
        self.retire_locked(id, slot.state.locked(), running).map(|(shutdown, _)| shutdown)
    }

    fn retire_locked(&self, id: &str, mut state: std::sync::MutexGuard<'_, SlotState>, running: &Arc<dyn HarnessSession>) -> Option<(Retirement, Option<OrdinaryLaunch>)> {
        let mut bound = state.bound.take_if(|bound| Arc::ptr_eq(&bound.running, running))?;
        state.disconnect = bound.closed_reason();
        let decisions = Arc::clone(&bound.decisions);
        let ordinary = bound.stop_requests();
        let writer = Arc::downgrade(&bound.writer);
        let next_request = bound.writer.with_dom(Dom::next_id);
        decisions.retire(next_request);
        let previous = state.retiring.take();
        let hooks = self.take_close_hooks(id);
        let retire = async move {
            if let Some(previous) = previous { let _ = previous.shutdown.await; }
            hooks.await;
            bound.settle(false).await;
            bound.running.shutdown().await
        }.boxed().shared();
        state.retiring = Some(Retiring { shutdown: retire.clone(), writer, next_request });
        drop(state);
        self.publish_unbound(id, &decisions);
        Some((retire, ordinary))
    }

    pub(super) async fn unbind_closed(&self, id: &str) {
        self.take_close_hooks(id).await;
        let closed = self.existing_slot(id).and_then(|slot| slot.state.locked().bound.take());
        if let Some(mut bound) = closed {
            bound.settle(false).await;
            self.publish_unbound(id, &bound.decisions);
        }
    }

    fn publish_unbound(&self, id: &str, decisions: &Arc<DecisionWatch>) {
        self.forget_decisions(id, decisions);
        self.forget_host_prompts(id);
        self.publish(AppEvent::Unbound { session: id.to_owned() });
    }

    pub(super) fn stage_turn_hooks(&self, harness: &str, config: &mut SessionConfig) {
        self.stage_hooks(harness, config, false);
    }

    pub(super) fn supports_btw(&self, harness: &str) -> bool {
        self.adapter(harness).is_some_and(|adapter| adapter.capabilities().has(Feature::SessionExtras))
    }

    pub(super) fn stage_hooks(&self, harness: &str, config: &mut SessionConfig, with_btw: bool) {
        let Some(slot) = self.existing_slot(&config.session_id) else { return };
        let hooks = self.create_turn_hooks(harness, config);
        let lsp = self.stage_lsp(harness, config);
        let btw = with_btw && config.session_events.is_none() && config.delegated_access.is_none() && self.supports_btw(harness);
        let mut state = slot.state.locked();
        state.staged.policy.hooks = hooks;
        state.staged.lsp = lsp;
        if btw {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            config.session_events = Some(tx);
            state.staged.btw = Some(rx);
        }
    }

    pub(crate) fn bound_btw_handle(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, BtwHistory)> {
        self.with_live(id, |bound| (bound.running.clone(), bound.btw.clone()))
    }

    pub(super) fn turn_policy(&self, id: &str, expected: &Arc<dyn HarnessSession>) -> Option<Arc<Mutex<TurnPolicy>>> {
        let slot = self.existing_slot(id)?;
        let mut state = slot.state.locked();
        if state.closing { return None; }
        Some(state.selected_mut(expected)?.turn_policy.clone())
    }

    fn with_live<T>(&self, id: &str, visit: impl FnOnce(&mut Bound) -> T) -> Option<T> {
        let slot = self.existing_slot(id)?;
        slot.state.locked().live().map(visit)
    }

    pub async fn send(&self, id: &str, prompt: Prompt) -> Result<()> {
        self.send_with_delivery(id, prompt).await.map_err(DeliveryError::into_error)
    }

    pub async fn send_with_delivery(&self, id: &str, prompt: Prompt) -> Result<(), DeliveryError> {
        self.send_with_mode(id, prompt, None).await.map(drop)
    }

    pub async fn send_with_mode(&self, id: &str, prompt: Prompt, mode: Option<PromptMode>) -> Result<PromptDelivery, DeliveryError> {
        use DeliveryError::Rejected;
        let slot = self.require_slot(id).map_err(Rejected)?;
        let target = match mode {
            Some(PromptMode::Steer { turn }) => {
                let (binding, live) = self.running_journal(id, &slot).map_err(Rejected)?;
                let active = steering_turn(binding.as_ref(), &live.writer, turn).map_err(Rejected)?;
                PromptTarget::Steer(binding, active)
            }
            Some(PromptMode::Queue) => PromptTarget::Queue(&slot),
            None => PromptTarget::Send(None),
        };
        self.send_inner(id, &slot, prompt, target).await
    }

    pub(super) async fn send_in(&self, id: &str, expected: &Arc<SessionWriter>, prompt: Prompt) -> Result<()> {
        self.send_to(id, prompt, PromptTarget::Send(Some(expected))).await
    }

    pub async fn send_bound(&self, id: &str, binding: &Arc<dyn HarnessSession>, prompt: Prompt, shell: Option<(String, bool)>) -> Result<()> {
        self.send_to(id, prompt, PromptTarget::Prepared(Some(binding), shell)).await
    }

    pub async fn send_prepared(&self, id: &str, prompt: Prompt, shell: Option<(String, bool)>) -> Result<()> {
        self.send_to(id, prompt, PromptTarget::Prepared(None, shell)).await
    }

    pub(crate) async fn send_to(&self, id: &str, prompt: Prompt, target: PromptTarget<'_>) -> Result<()> {
        let slot = self.require_slot(id)?;
        self.send_inner(id, &slot, prompt, target).await.map(drop).map_err(DeliveryError::into_error)
    }

    async fn send_inner(&self, id: &str, slot: &Slot, prompt: Prompt, target: PromptTarget<'_>) -> Result<PromptDelivery, DeliveryError> {
        let _serial = slot.send.lock().await;
        let _lane = slot.lane.read().await;
        let (running, live) = self.running_journal(id, slot).map_err(DeliveryError::Rejected)?;
        self.dispatch_prompt(id, &running, &live, prompt, target).await
    }

    pub(super) fn check_send_plan(&self, running: &dyn HarnessSession, live: &Live, shell: bool) -> Result<bool> {
        let reg = self.require_adapter(running.harness())?;
        let plan = live.writer.with_dom(|dom| {
            if !app_plan_active(&reg, dom) { return Ok(false); }
            self.check_live_plan(&reg, running.harness(), running, dom)?;
            if dom.waiting_decisions().any(|node| plan::is_app_plan(dom, node.id)) { return fail(Errc::Busy, "Answer the plan review before sending another prompt"); }
            Ok(true)
        })?;
        Errc::Conflict.reject_if(running.plan_only() != plan,
            "Plan mode isn't enforced by the running process. Leave and re-enter Plan mode, then send again.")?;
        if plan && shell { return fail(Errc::PermissionDenied, "Shell commands are blocked in Plan mode"); }
        Ok(plan)
    }

    fn check_live_plan(&self, reg: &RegisteredAdapter, harness: &str, running: &dyn HarnessSession, dom: &Dom) -> Result<()> {
        let pref = session_controls::journal_approval(dom).or_else(|| self.config().load_shared().ok()?.harness.approval_modes.get(harness).cloned());
        check_plan(reg, Some(running), Some(dom), pref.as_ref())
    }

    async fn dispatch_prompt(&self, id: &str, running: &Arc<dyn HarnessSession>, live: &Live,
        mut prompt: Prompt, target: PromptTarget<'_>) -> Result<PromptDelivery, DeliveryError>
    {
        use DeliveryError::{Rejected, Uncertain};
        match target {
            PromptTarget::Prepared(Some(binding), _) | PromptTarget::Reserved(binding) => check_binding(running, Some(binding)).map_err(Rejected)?,
            PromptTarget::Send(Some(writer)) if !Arc::ptr_eq(writer, &live.writer) =>
                return Err(Rejected(omgui_util_api::error::err(Errc::Conflict, "the selected journal was replaced"))),
            _ => {}
        }
        let shell = matches!(target, PromptTarget::Prepared(_, Some(_)));
        let plan = self.check_send_plan(running.as_ref(), live, shell).map_err(Rejected)?;
        let busy = |reason| Rejected(omgui_util_api::error::err(Errc::Busy, reason));
        let (shell, reservation) = match target {
            PromptTarget::Reserved(_) => (None, None),
            PromptTarget::Prepared(_, shell) => (shell, Some(self.with_orchestration(|runtime| runtime.reserve_send(id)))),
            PromptTarget::Steer(binding, turn) => {
                check_binding(running, Some(&binding)).map_err(Rejected)?;
                steering_turn(running.as_ref(), &live.writer, Some(turn)).map_err(Rejected)?;
                self.reserve_delegated_turn(id).map_err(busy)?;
                if prompt.by.is_empty() { prompt.by.clone_from(&self.0.node); }
                if plan { prompt.text = plan::wrap_prompt(&prompt.text); }
                return running.steer_with_delivery(turn, prompt).await.map(|()| PromptDelivery::Sent);
            }
            PromptTarget::Send(_) | PromptTarget::Queue(_) => {
                if let PromptTarget::Queue(slot) = target
                    && let Some(queued) = self.admit_prompt(id, slot, running, &live.writer, &mut prompt)?
                {
                    return Ok(queued);
                }
                let owner = self.with_orchestration(|runtime| crate::delegation::reserve_turn(runtime, id).map(|()| runtime.reserve_send(id))).map_err(busy)?;
                self.prepare_orchestrated_prompt(id, &mut prompt);
                (None, Some(owner))
            }
        };
        if prompt.by.is_empty() { prompt.by.clone_from(&self.0.node); }
        let turn_policy = self.turn_policy(id, running);
        if shell.is_none() && let Some(policy) = &turn_policy {
            self.before_turn(running.as_ref(), &live.writer, policy, &mut prompt);
        }
        if plan { prompt.text = plan::wrap_prompt(&prompt.text); }
        let role_note = if shell.is_none() { session_controls::prepare_role_note(&live.writer, &mut prompt) } else { None };
        let result = match shell {
            Some((command, exclude)) => running.shell(command, exclude).await.map_err(Uncertain),
            None => running.send_with_delivery(prompt).await,
        };
        if let Err(Rejected(error) | Uncertain(error)) = &result {
            if let Some((owner, opening)) = reservation {
                self.with_orchestration(|runtime| runtime.send_failed(id, Some(owner), opening.map(|send| (send, error))));
            }
            if let Some(policy) = turn_policy { policy.locked().hooks.clear_rules(); }
        } else if let Some(root) = role_note && let Err(error) = session_controls::finish_role_note(&live.writer, root) {
            tracing::warn!(%error, "could not clear delivered role note");
        }
        result.map(|()| PromptDelivery::Sent)
    }

    pub async fn interrupt(&self, id: &str) -> Result<()> {
        self.interrupt_inner(id, None).await
    }

    async fn interrupt_inner(&self, id: &str, expected: Option<&Arc<dyn HarnessSession>>) -> Result<()> {
        let slot = self.require_slot(id)?;
        let _lane = slot.lane.read().await;
        let (running, _) = self.running_journal(id, &slot)?;
        check_binding(&running, expected)?;
        running.interrupt().await
    }

    pub(crate) async fn dispatch_answer(&self, id: &str, claim: &mut crate::decision::DispatchClaim) -> Result<()> {
        let slot = &self.require_slot(id)?;
        let decision = claim.decision();
        let exclusive = slot.binding().and_then(|running| self.registered(running.harness())).is_some_and(|reg| {
            self.library().live(id).is_some_and(|live| live.writer.with_dom(|dom| app_plan_active(&reg, dom) && plan::is_app_plan(dom, decision)))
        });
        let _lane = if exclusive {
            futures::future::Either::Left(slot.lane.write().await)
        } else {
            futures::future::Either::Right(slot.lane.read().await)
        };
        let (running, live) = self.running_journal(id, slot)?;
        if !claim.matches_binding(&running, &live.writer) { return fail(Errc::Conflict, "the selected binding was replaced"); }
        let serial = answer_lock(slot, &running)?;
        let answer_guard = serial.lock().await;
        {
            let mut state = slot.state.locked();
            Errc::Closed.reject_if(!state.current(&running), "the selected binding was retired")?;
            verify_writer(self, id, &live.writer)?;
        }
        if claim.manual_answer().is_some_and(|answer| self.refuses_host_answer(id, decision, answer)) {
            return fail(Errc::PermissionDenied, "Only the local operator can answer this question, once");
        }
        let executes = exclusive && claim.manual_answer().is_some_and(|answer|
            answer.values.first().is_some_and(|value| value == answer::APPROVE || value == answer::EDIT));
        let busy = executes && binding_busy(slot, &running);
        let restricted = running.plan_only();
        let (app_plan, answer) = live.writer.with_dom(|dom| -> Result<_> {
            let node = crate::decision::waiting(dom, decision)?;
            let planning = self.registered(running.harness()).is_some_and(|reg| app_plan_active(&reg, dom));
            let review = plan::is_app_plan(dom, decision);
            if planning && review {
                Errc::Conflict.reject_if(!restricted,
                    "Plan mode isn't enforced by the running process. Leave and re-enter Plan mode, then answer the review.")?;
                if executes { plan_transition_ready(dom, Some(decision), busy)?; }
            }
            let denial = planning.then(|| plan::verdict(node)).flatten();
            if denial.is_some() && claim.manual_answer().is_some_and(|manual| manual.values.first().is_none_or(|value| value != answer::DENY)) {
                return fail(Errc::PermissionDenied, "Plan mode blocks tool approval");
            }
            let answer = claim.begin_dispatch(dom, denial)?;
            Ok((review, answer))
        })?;
        if let Some(result) = self.answer_host_card(id, &running, &live.writer, decision, &answer) { return result; }
        if app_plan {
            if !exclusive { return fail(Errc::Conflict, "Plan mode changed; answer the plan review again"); }
            let verdict = match answer.values.first().map(String::as_str) {
                Some(answer::APPROVE) => plan::Verdict::Approve,
                Some(answer::EDIT) => plan::Verdict::Edit(answer.reason.unwrap_or_default()),
                _ => plan::Verdict::Reject(answer.reason.unwrap_or_default()),
            };
            drop(answer_guard);
            return self.finish_plan(id, slot, (&running, &live), decision, &answer.by, verdict).await;
        }
        if let Some(result) = self.answer_delegation_card(id, decision, &answer) {
            return result.map_err(|error| omgui_util_api::error::err(Errc::Rejected, error));
        }
        running.answer(decision, answer).await
    }

    async fn finish_plan(&self, id: &str, slot: &Arc<Slot>, (running, live): (&Arc<dyn HarnessSession>, &Live),
        decision: NodeId, by: &str, verdict: plan::Verdict) -> Result<()> {
        let dom = live.writer.with_dom(Dom::clone);
        let reg = self.require_adapter(running.harness())?;
        Errc::Conflict.reject_if(!app_plan_active(&reg, &dom) || !dom.get(decision).is_some_and(Node::is_waiting_decision),
            "the plan review is no longer waiting")?;
        let executes = matches!(&verdict, plan::Verdict::Approve | plan::Verdict::Edit(_));
        if executes { plan_transition_ready(&dom, Some(decision), binding_busy(slot, running))?; }
        let by = if by.is_empty() { self.node() } else { by };
        let outcome = plan::answer_plan(running.as_ref(), &dom, &*live.writer, decision, by, verdict).await?;
        let text = match outcome { plan::Outcome::Execute { prompt } | plan::Outcome::Revise { prompt, .. } => prompt };
        let prompt = Prompt { text, by: by.to_owned(), ..Prompt::default() };
        if !executes {
            return running.send(prompt).await;
        }
        self.swap_restriction(slot, id, running, &reg, false).await?;
        let running = slot.binding().ok_or_else(|| missing_binding(id))?;
        running.send(prompt).await
    }

    pub async fn set_mode(&self, id: &str, mode: SessionMode) -> Result<()> {
        let slot = self.require_slot(id)?;
        let _lane = slot.lane.write().await;
        let live = self.library().live(id).ok_or_else(|| missing_binding(id))?;
        let dom = live.writer.with_dom(Dom::clone);
        let harness = dom.root().and_then(|root| root.str_attr(attr::HARNESS)).ok_or_else(|| missing_binding(id))?;
        let reg = self.require_adapter(harness)?;
        let running = slot.binding();
        if reg.adapter.capabilities().has(Feature::PlanMode) {
            return running.ok_or_else(|| missing_binding(id))?.set_mode(mode).await;
        }
        let active = app_plan_active(&reg, &dom);
        let restricted = running.as_ref().is_some_and(|running| running.plan_only());
        match mode {
            SessionMode::Plan if !restricted => {
                let running = running.ok_or_else(|| missing_binding(id))?;
                session_controls::idle(running.as_ref())?;
                Errc::Busy.reject_if(slot.has_queued(&running) || crate::delegation::sessions::dom_busy(&dom), session_controls::WAIT_FOR_TURN)?;
                self.check_live_plan(&reg, harness, running.as_ref(), &dom)?;
                self.swap_restriction(&slot, id, &running, &reg, true).await?;
                plan::begin(&live.writer.with_dom(Dom::clone), live.writer.as_ref())?;
                Ok(())
            }
            SessionMode::Normal if active || restricted => {
                let running = running.ok_or_else(|| missing_binding(id))?;
                plan_transition_ready(&dom, None, binding_busy(&slot, &running))?;
                plan::end(&live.writer.with_dom(Dom::clone), live.writer.as_ref())?;
                if restricted { self.swap_restriction(&slot, id, &running, &reg, false).await?; }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    async fn swap_restriction(&self, slot: &Arc<Slot>, id: &str, running: &Arc<dyn HarnessSession>, reg: &RegisteredAdapter, plan: bool) -> Result<()> {
        let base = {
            let state = slot.state.locked();
            state.ensure_open()?;
            self.retire_locked(id, state, running).ok_or_else(|| missing_binding(id))?.1
        };
        let harness = reg.adapter.harness();
        let start = async {
            let live = self.library().live(id).ok_or_else(|| missing_binding(id))?;
            let dom = live.writer.with_dom(Dom::clone);
            if let Some(reason) = rewind::recovery_block(&dom)? { return fail(Errc::Busy, reason); }
            let OrdinaryLaunch { config: mut ordinary, tools } = match base {
                Some(base) => base,
                None => {
                    let mut rebuilt = self.session_config(harness, SessionConfig { session_id: id.to_owned(), ..Default::default() }, Some(&dom));
                    rebuilt.app_plan = false;
                    rebuilt.mode = reg.adapter.launch_session_mode(None);
                    if !plan { self.prepare_native_interop(harness, &mut rebuilt).await?; }
                    OrdinaryLaunch { config: rebuilt, tools: None }
                }
            };
            if let Some(root) = dom.root() {
                if let Some(model) = root.str_attr(attr::MODEL) { ordinary.model = Some(model.to_owned()); }
                if let Some(role) = root.str_attr(attr::MODEL_ROLE).filter(|role| !role.is_empty()) { ordinary.model_role = Some(role.to_owned()); }
                if let Some(effort) = root.str_attr(attr::EFFORT) { ordinary.effort = Some(effort.to_owned()); }
            }
            if let Some(pref) = session_controls::journal_approval(&dom) {
                ordinary.approval_mode = Some(pref.mode);
                ordinary.approval_selection = Some(pref.selection);
            }
            if let Some(reason) = missing_resume_folder(&ordinary.cwd) { return fail(Errc::NotFound, reason); }
            let mut config = ordinary.clone();
            config.app_plan = plan;
            config.mode = reg.adapter.launch_session_mode(None);
            if plan {
                check_plan(reg, None, Some(&dom), session_controls::approval_preference(&config).as_ref())?;
            }
            let launch = self.stage_services(harness, &mut config, plan, &live.writer, OrdinaryLaunch { config: ordinary, tools });
            let running = reg.adapter.resume(config, &dom, launch.sink.clone()).await?;
            Ok((Arc::from(running), None, Some(launch)))
        };
        self.launch_locked(slot, id, LaunchMode::ExpectPlanOnly(plan), start).await.map(drop)
    }

    fn begin_close(&self, id: &str, slot: Arc<Slot>, expected: Option<&Arc<dyn HarnessSession>>) -> Result<CloseSession> {
        let journal = {
            let mut state = slot.state.locked();
            if state.closing { return fail(Errc::Busy, "the session is already closing"); }
            if let Some(binding) = expected {
                let Some(bound) = state.selected_mut(binding) else {
                    return fail(Errc::Conflict, "the selected binding was retired");
                };
                bound.prompts.reject_undelivered(&bound.writer);
            }
            let journal = self.reserve_journal_close(id)?;
            state.disconnect = expected.and_then(|_| state.bound.as_ref().and_then(Bound::closed_reason));
            state.closing = true;
            journal
        };
        Ok(CloseSession { app: self.clone(), id: id.to_owned(), slot, journal })
    }

    fn reserve_journal_close(&self, id: &str) -> Result<Option<Closing>> {
        self.library().live(id).map(|live| self.library().defer_close(&live.writer)).transpose()
    }

    pub fn request_close(&self, id: &str) -> Result<CloseSession> { self.begin_close(id, self.slot(id)?, None) }

    pub async fn close(&self, id: &str, delete: bool) -> Result<()> { self.request_close(id)?.finish(delete, false).await }

    pub async fn shutdown(&self) -> Result<()> {
        let slots = {
            let mut state = self.0.sessions.locked();
            state.stopping = true;
            state.slots.iter().map(|(id, slot)| (id.clone(), Arc::clone(slot))).collect::<Vec<_>>()
        };
        self.shutdown_orchestration();
        self.stop_peer_node().await;
        let results = futures::future::join_all(slots.into_iter().map(|(id, slot)| async move {
            match self.begin_close(&id, Arc::clone(&slot), None) {
                Ok(close) => close.finish(false, false).await,
                Err(_) => {
                    let _lane = slot.lane.write().await;
                    Ok(())
                }
            }
        })).await;
        results.into_iter().collect()
    }

    pub(super) fn running_journal(&self, id: &str, slot: &Slot) -> Result<(Arc<dyn HarnessSession>, Live)> {
        let running = {
            let mut state = slot.state.locked();
            let Some(bound) = state.live() else {
                if let Some(reason) = state.disconnect_reason() { return fail(Errc::Closed, reason); }
                return Err(missing_binding(id));
            };
            bound.running.clone()
        };
        let live = self.library().live(id).ok_or_else(|| missing_binding(id))?;
        if let Some(reason) = live.writer.with_dom(rewind::recovery_block)? { return fail(Errc::Busy, reason); }
        Ok((running, live))
    }
}

fn check_binding(running: &Arc<dyn HarnessSession>, expected: Option<&Arc<dyn HarnessSession>>) -> Result<()> {
    Errc::Conflict.reject_if(expected.is_some_and(|expected| !Arc::ptr_eq(running, expected)), "the selected binding was replaced")
}

pub(super) fn missing_binding(id: &str) -> Error { omgui_util_api::error::err(Errc::Closed, format!("Session {id} isn't running")) }

fn steering_turn(running: &dyn HarnessSession, writer: &SessionWriter, expected: Option<NodeId>) -> Result<NodeId> {
    let state = running.state();
    writer.with_dom(|dom| {
        Errc::Busy.reject_if(state == SessionState::Waiting || dom.waiting_decisions().len() != 0,
            "Answer the pending decision before steering the current turn.")?;
        if state == SessionState::Running
            && let Some(turn) = dom.turns().next_back()
                .filter(|turn| turn.str_attr(attr::STATUS) == Some(TurnStatus::Running.as_str()))
        {
            Errc::Conflict.reject_if(expected.is_some_and(|expected| expected != turn.id),
                "The selected turn has already ended. Use Send or Queue instead.")?;
            return Ok(turn.id);
        }
        fail(Errc::Busy, "There is no active turn to steer. Use Send or Queue instead.")
    })
}

fn plan_transition_ready(dom: &Dom, exclude: Option<NodeId>, busy: bool) -> Result<()> {
    let other_waiting = dom.waiting_decisions().any(|node| Some(node.id) != exclude && !plan::is_app_plan(dom, node.id));
    Errc::Busy.reject_if(other_waiting || busy || crate::delegation::sessions::dom_busy(dom),
        "Wait until the current turn ends and answer the pending decision before changing Plan mode")
}

fn binding_busy(slot: &Slot, running: &Arc<dyn HarnessSession>) -> bool {
    running.state() == SessionState::Running || running.has_pending_input() || slot.has_queued(running)
}

fn answer_lock(slot: &Slot, running: &Arc<dyn HarnessSession>) -> Result<Arc<AsyncMutex<()>>> {
    slot.state.locked().selected_mut(running).map(|bound| bound.answer.clone())
        .ok_or_else(|| omgui_util_api::error::err(Errc::Closed, "the selected binding was retired"))
}

impl OpenSession {
    pub(super) fn ready(self) -> Result<(Live, Dom)> {
        match self.recovery? {
            Some(rewind::Recovery::Unconfirmed { .. }) => fail(Errc::Busy, "Resolve the previous rewind before using this session"),
            Some(rewind::Recovery::DeliveryUncertain { .. }) => fail(Errc::Busy, "Resolve the recovered draft delivery before using this session"),
            _ => Ok((self.live, self.dom)),
        }
    }
}

fn plan_requested(dom: &Dom) -> bool {
    dom.root().is_some_and(|node| node.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str()))
}

fn app_plan_active(adapter: &RegisteredAdapter, dom: &Dom) -> bool {
    !adapter.adapter.capabilities().has(Feature::PlanMode) && plan_requested(dom)
}

fn configure_plan(reg: &RegisteredAdapter, config: &mut SessionConfig, dom: Option<&Dom>) -> Result<bool> {
    let plan = !reg.adapter.capabilities().has(Feature::PlanMode)
        && (config.app_plan || config.mode == Some(SessionMode::Plan) || dom.is_some_and(plan_requested));
    if plan {
        check_plan(reg, None, dom, session_controls::approval_preference(config).as_ref())?;
        config.app_plan = true;
        config.mode = reg.adapter.launch_session_mode(None);
    }
    Ok(plan)
}

fn check_plan(adapter: &RegisteredAdapter, running: Option<&dyn HarnessSession>, dom: Option<&Dom>, pref: Option<&omgui_settings::app::ApprovalPreference>) -> Result<()> {
    let effective = effective_access(adapter.adapter.as_ref(), adapter.approval_modes, running, dom, pref);
    if let Some(reason) = plan_access_block(false, adapter.approval_modes, &effective) { return fail(Errc::PermissionDenied, reason); }
    Ok(())
}

fn verify_writer(app: &Application, id: &str, expected: &Arc<SessionWriter>) -> Result<()> {
    Errc::Conflict.reject_if(app.library().live(id).is_none_or(|live| !Arc::ptr_eq(&live.writer, expected)), "the selected journal was replaced")
}

fn persist_ceiling(app: &Application, id: &str, writer: &Arc<SessionWriter>, config: &SessionConfig, creation: Option<&Creating>) -> Result<()> {
    let Some(ceiling) = config.delegated_access else { return Ok(()); };
    let caveat = config.delegated_caveat.as_deref();
    let change = writer.with_dom(|dom| dom.root().map(|root| (root.id, root.str_attr(attr::DELEGATED_ACCESS) != Some(ceiling.as_str()),
        root.str_attr(attr::DELEGATED_ACCESS_CAVEAT) != caveat)))
        .ok_or_else(|| omgui_util_api::error::err(Errc::Corrupt, "delegated session has no journal root"))?;
    if change.1 { writer.commit(Draft::set(change.0, attr::DELEGATED_ACCESS, ceiling.as_str()))?; }
    if change.2 {
        let name = attr::DELEGATED_ACCESS_CAVEAT;
        let draft = match caveat { Some(caveat) => Draft::set(change.0, name, caveat), None => Draft::clear(change.0, name) };
        writer.commit(draft)?;
    }
    if let Some(creation) = creation { return creation.sync(); }
    let live = app.library().live(id).filter(|live| Arc::ptr_eq(&live.writer, writer)).ok_or_else(|| missing_binding(id))?;
    live.journal.sync()
}

#[derive(Default)]
struct Revision {
    seq: u64,
    decisions: bool,
    removed: bool,
    reviews: Vec<Review>,
    last_advisor: Option<NodeId>,
}

#[derive(Clone, Copy)]
enum Review {
    Plan(u64),
    Decision(NodeId),
    Advisor(NodeId),
}

enum Change {
    Rescan,
    Plan(NodeId),
    Done { turn: NodeId, ready: bool },
    Decision(NodeId),
}

impl Change {
    fn project(dom: &Dom, patch: &Patch) -> Option<Self> {
        match &patch.op {
            Op::Insert { kind: ElementKind::Decision, .. } => Some(Self::Decision(patch.node)),
            Op::Set { name, .. } => {
                let node = dom.get(patch.node)?;
                match node.kind {
                    ElementKind::Decision if name == attr::STATUS => Some(Self::Decision(node.id)),
                    ElementKind::Decision => Some(Self::Rescan),
                    ElementKind::Session if name == attr::DELEGATED_ACCESS => Some(Self::Rescan),
                    ElementKind::Turn if name == attr::STATUS =>
                        node.is_done_turn().then(|| Self::Done {
                            turn: node.id, ready: plan::ready_patch(dom, patch).is_some(),
                        }),
                    _ => plan::ready_patch(dom, patch).map(Self::Plan),
                }
            }
            _ => plan::ready_patch(dom, patch).map(Self::Plan),
        }
    }
}

impl Revision {
    fn plan(&mut self, seq: u64) {
        match self.reviews.last_mut() {
            Some(Review::Plan(through)) => *through = seq,
            _ => self.reviews.push(Review::Plan(seq)),
        }
    }

    fn apply(&mut self, order: &mut plan::ReviewOrder, dom: &Dom, patches: &[Patch], changes: &mut [(u64, Change)]) {
        self.seq = dom.seq();
        self.removed |= patches.iter().any(|patch| matches!(patch.op, Op::Remove));
        for (seq, change) in changes {
            if let Change::Plan(turn) | Change::Done { turn, ready: true } = *change && order.contains(turn) {
                self.plan(*seq);
            }
            let effect = match *change {
                Change::Rescan => { self.decisions = true; continue; }
                Change::Decision(node) => {
                    self.decisions = true;
                    if !dom.get(node).is_some_and(Node::is_waiting_approval) { continue; }
                    self.last_advisor = None;
                    Review::Decision(node)
                }
                Change::Done { turn, .. } if self.last_advisor != Some(turn) => {
                    self.last_advisor = Some(turn);
                    Review::Advisor(turn)
                }
                _ => continue,
            };
            self.reviews.push(effect);
        }
        if plan_requested(dom) && order.reconsider() {
            self.plan(self.seq);
        }
    }
}

struct BindingObserver {
    state: Weak<Mutex<SlotState>>,
    running: Arc<dyn HarnessSession>,
    writer: Arc<SessionWriter>,
    decisions: Arc<DecisionWatch>,
    changed: Arc<Notify>,
    order: plan::ReviewOrder,
}

impl BindingObserver {
    async fn run(self, inner: Weak<crate::Inner>, seq: u64,
        mut revisions: Changes<Revision>, ready: tokio::sync::oneshot::Receiver<()>)
    {
        if ready.await.is_err() { return; }
        let Some(app) = inner.upgrade().map(Application) else { return; };
        if !self.current().await { return; }
        let id = self.decisions.id.as_ref();
        app.rescan_decisions(id, &self.decisions);
        self.publish(&app, seq);
        self.reconcile_plan(&app, seq).await;
        drop(app);
        loop {
            let batch = tokio::select! {
                biased;
                _ = self.decisions.released.notified() => {
                    let Some(app) = inner.upgrade().map(Application) else { return; };
                    for node in app.released_denials(id, &self.decisions) {
                        if !self.current().await { return; }
                        if app.library().live_for_read(id).is_some_and(|live| Arc::ptr_eq(&live.writer, &self.writer)) {
                            self.deny(&app, node).await;
                        }
                    }
                    continue;
                }
                next = revisions.recv() => next,
            };
            let Some(batch) = batch else { return; };
            let Some(app) = inner.upgrade().map(Application) else { return; };
            if batch.decisions || batch.removed && app.has_watched_decisions(id, &self.decisions) {
                if !self.current().await { return; }
                app.rescan_decisions(id, &self.decisions);
            }
            self.review(&app, batch.reviews.into_iter()).await;
            if !self.current().await { return; }
            self.publish(&app, batch.seq);
        }
    }

    async fn current(&self) -> bool {
        std::future::poll_fn(|cx| {
            let Some(state) = self.state.upgrade() else { return Poll::Ready(false); };
            let mut state = state.locked();
            if !state.bound.as_ref().is_some_and(|bound| Arc::ptr_eq(&bound.decisions, &self.decisions)) {
                return Poll::Ready(false);
            }
            if !state.closing { return Poll::Ready(self.running.state() != SessionState::Closed); }
            state.resume_observer = Some(cx.waker().clone());
            Poll::Pending
        }).await
    }

    fn publish(&self, app: &Application, seq: u64) {
        app.publish(AppEvent::Journal { session: self.decisions.id.to_string(), seq });
        self.changed.notify_one();
    }

    async fn reconcile_plan(&self, app: &Application, seq: u64) {
        let Some(reg) = app.registered(self.running.harness()) else { return; };
        let approvals = self.writer.with_dom(|dom| {
            if !app_plan_active(&reg, dom) { return Vec::new(); }
            dom.waiting_decisions().filter(|node| node.is_waiting_approval()).map(|node| node.id).collect()
        });
        let decisions = approvals.into_iter().map(Review::Decision);
        let plan = self.order.has_candidates().then_some(Review::Plan(seq));
        self.review(app, decisions.chain(plan)).await;
    }

    async fn review(&self, app: &Application, reviews: impl Iterator<Item = Review>) {
        for review in reviews {
            if !self.current().await { return; }
            match review {
                Review::Decision(node) => self.deny(app, node).await,
                Review::Plan(through) => self.submit(app, through).await,
                Review::Advisor(turn) if self.writer.with_dom(|dom| dom.get(turn).is_some_and(Node::is_done_turn)) => {
                    app.observe_advisor(&self.decisions.id, &self.running, &self.writer, turn);
                }
                _ => {}
            }
        }
    }

    async fn deny(&self, app: &Application, event: NodeId) {
        let Self { running, writer, decisions, .. } = self;
        let id = decisions.id.as_ref();
        let Some(reg) = app.registered(running.harness()) else { return; };
        if writer.with_dom(|dom| app_plan_active(&reg, dom) && dom.get(event).is_some_and(Node::is_waiting_approval))
            && let Err(error) = app.deny_for_plan(id, decisions, event).await
            && !matches!(error.code, Errc::Busy | Errc::Conflict | Errc::Closed)
        {
            app.publish(AppEvent::Problem { session: id.to_owned(), message: error.message });
        }
    }

    async fn submit(&self, app: &Application, through: u64) {
        let Some(reg) = app.registered(self.running.harness()) else { return; };
        let Self { running, writer, decisions, .. } = self;
        let id = decisions.id.as_ref();
        while let Some(wait) = writer.with_dom(|dom| {
            if !app_plan_active(&reg, dom) { return None; }
            self.order.opportunity(dom, through)
        }) {
            let Some(slot) = app.existing_slot(id) else { return; };
            let Ok(serial) = answer_lock(&slot, running) else { return; };
            let guard = serial.lock().await;
            if !slot.state.locked().current(running) {
                drop(guard);
                if !self.current().await { return; }
                continue;
            }
            let review = writer.with_dom(|dom| {
                if !app_plan_active(&reg, dom) { return None; }
                let (step, text) = self.order.after_wait(dom, wait)?;
                Some((dom.root()?.id, step, text.to_owned()))
            });
            let Some((root, step, text)) = review else { continue; };
            if let Err(error) = plan::submit(writer.as_ref(), root, step, &text) {
                app.publish(AppEvent::Problem { session: id.to_owned(), message: error.message });
            }
            break;
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod peer_local_approval_tests {
    use super::*;

    fn peer_config(root: &std::path::Path, name: &str) -> omgui_p2p::NodeConfig {
        let mut config = omgui_p2p::NodeConfig::new(root.join(name), name, "0.4.2");
        config.bind = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
        config.mdns = false;
        config.presence_interval = Duration::from_secs(3600);
        config
    }

    fn owner_peer(app: &Application, root: &std::path::Path) -> (omgui_p2p::Node, omgui_trust::PublicKey) {
        let identity = omgui_trust::NodeIdentity::generate().unwrap();
        let grants = Arc::new(omgui_trust::GrantStore::open(&root.join("owner-grants.db")).unwrap());
        let node = omgui_p2p::Node::open(peer_config(root, "owner-node"), omgui_trust::KeySource::Memory { reason: "test".into() }, app.library().clone(), grants.authority(&identity)).unwrap();
        app.peer_slot().set(Some(node.clone()));
        (node, identity.public_key())
    }

    fn guest_peer(root: &std::path::Path) -> omgui_p2p::Node {
        let identity = omgui_trust::NodeIdentity::generate().unwrap();
        let grants = Arc::new(omgui_trust::GrantStore::open(&root.join("guest-grants.db")).unwrap());
        let store = omgui_bus::Store::new(root.join("guest-sessions"), omgui_bus::JournalOptions::default()).unwrap();
        let library = Arc::new(omgui_session::library::Library::new(
            store,
            omgui_bus_api::NodeKey(identity.public_key().0),
            Arc::new(omgui_p2p::NodeSlot::default().authorizer()),
        ));
        omgui_p2p::Node::open(peer_config(root, "guest-node"), omgui_trust::KeySource::Memory { reason: "test".into() }, library, grants.authority(&identity)).unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn peer_with_drive_is_refused_before_ack_on_local_operator_only_card() {
        let dir = tempfile::tempdir().unwrap();
        let owner_app = Application::open_local(dir.path().join("owner"), omgui_bus_api::NodeKey([1; 32]), "owner".into()).unwrap();
        owner_app.register_adapter(Arc::new(omgui_harness::testing::ScriptedAdapter::new("omp").with_question()), &[]);
        let (owner_node, owner_key) = owner_peer(&owner_app, dir.path());
        let guest_node = guest_peer(dir.path());
        owner_node.start().await.unwrap();
        guest_node.start().await.unwrap();

        let omgui_p2p::Endpoint::Listening { udp: owner_udp, .. } = owner_node.status().endpoint else { panic!("owner not listening") };
        let omgui_p2p::Endpoint::Listening { udp: guest_udp, .. } = guest_node.status().endpoint else { panic!("guest not listening") };
        guest_node.add_peer(&owner_key.to_string(), Some(&owner_udp[0].to_string())).await.unwrap();
        owner_node.add_peer(&guest_node.key().to_string(), Some(&guest_udp[0].to_string())).await.unwrap();

        owner_app.start("omp", SessionConfig { session_id: "s".into(), cwd: dir.path().to_owned(), ..Default::default() }).await.unwrap();
        let scope = omgui_trust::Scope::new(omgui_trust::Resource::Session { id: "s".into() }, [omgui_trust::Action::Drive]).unwrap();
        owner_node.issue_grant(&guest_node.key().to_string(), vec![scope], None, false).await.unwrap();

        let confirm = tokio::spawn({
            let app = owner_app.clone();
            async move { app.confirm_local_operation("s".into(), "Docker: restart".into(), "api".into()).await }
        });
        let writer = owner_app.library().live("s").unwrap().writer;
        let local_card = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(card) = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).map(|node| node.id)) {
                    break card;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert!(owner_app.local_operator_only("s", local_card));

        let view = guest_node.open_remote(&owner_key.to_string(), "s").await.unwrap();
        let remote_card = view.writer().with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).unwrap().id);
        let err = view.answer(remote_card, vec![answer::ALLOW_ONCE.into()], None).await.unwrap_err();
        assert_eq!(err.code, Errc::Rejected);
        assert!(writer.with_dom(|dom| dom.get(local_card).unwrap().is_waiting_decision()));
        assert!(!confirm.is_finished());

        owner_app.answer("s", local_card, omgui_harness_api::Answer { values: vec![answer::ALLOW_ONCE.into()], ..Default::default() }).await.unwrap();
        assert!(confirm.await.unwrap());
        owner_app.shutdown().await.unwrap();
        guest_node.stop().await;
    }
}
