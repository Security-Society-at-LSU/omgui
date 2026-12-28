use std::{sync::Arc, time::Duration};

use crate::tests::{delegation::{poll, review_card, startup_review}, turn::RunningTurn};
use tokio::sync::watch;
use omgui_base_api::delegation::AccessLevel;
use omgui_tools_api::CallCtx;
use omgui_harness_api::{Capabilities, Prompt};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::{CallStatus, DecisionStatus, Draft, ElementKind, PatchSink, TurnStatus, Value, attr};
use omgui_core_api::NodeId;
use omgui_harness::testing::{ScriptedAdapter, allow_once};
use omgui_util_api::error::Errc;
use serde_json::{Value as Json, json};

use super::*;

fn test_app() -> (tempfile::TempDir, Application) {
    let (dir, app) = Application::test_local("test-node");
    task_sample(&app, None, false);
    (dir, app)
}

async fn application(review: bool) -> (tempfile::TempDir, Application, ScriptedAdapter) {
    let (dir, app) = test_app();
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::host_tools())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    app.register_adapter(Arc::new(parent), &["always-ask"]);
    let child = ScriptedAdapter::new("claude").with_delegation_access(&[AccessLevel::ReadOnly]);
    let child = if review { child.with_launch_review(startup_review()) } else { child };
    app.register_adapter(Arc::new(child.clone()), &[]);
    app.start("omp", SessionConfig { approval_mode: Some("always-ask".into()), ..app.test_config("parent") }).await.unwrap();
    (dir, app, child)
}

fn sample(app: &Application, state: PressureState, seq: u64, enforce: bool, wake: bool) {
    update(app, wake, |queue| {
        let reading = queue.reading.get_or_insert_with(pressure_status);
        reading.available = true;
        reading.state = state;
        reading.enforce = enforce;
        reading.sample_seq = seq;
    });
}

fn task_sample(app: &Application, reading: Option<TaskBudget>, wake: bool) {
    update(app, wake, |queue| queue.task_reading = Some(reading));
}

fn update(app: &Application, wake: bool, set: impl FnOnce(&mut Queue)) {
    app.with_orchestration(|runtime| {
        set(&mut runtime.state.admission);
        if wake { drive(runtime); }
    });
}

fn delegate_call(app: &Application, request: &str) -> (NodeId, Json) {
    let writer = app.library().live("parent").unwrap().writer;
    let current = writer.with_dom(|dom| dom.turns().next_back().map(|turn| turn.id));
    let turn = match current {
        Some(id) => RunningTurn { writer, id },
        None => RunningTurn::start(writer),
    };
    let args = json!({"task": request, "request_id": request, "harness": "claude", "access": "read-only", "mode": "async"});
    (turn.call("mcp__loa__delegate", &args), args)
}

async fn delegate(app: &Application, request: &str) -> (NodeId, String, watch::Receiver<Json>) {
    let (call, args) = delegate_call(app, request);
    let (id, updates, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
    (call, id, updates)
}

async fn tool(app: &Application, name: &str, args: Json) -> Json {
    let output = omgui_tools::call(&app.interop_tools(), CallCtx { session_id: "parent".into(), ..Default::default() }, name, args).await.unwrap();
    assert!(!output.is_error, "{name}: {}", output.joined_text());
    serde_json::from_str(&output.joined_text()).unwrap()
}

async fn until<T>(predicate: impl FnMut() -> Option<T>) -> T {
    poll(3, 5, "launch boundary did not settle", predicate).await
}

#[tokio::test]
async fn session_wait_ignores_sibling_text_but_observes_a_turn_waiting_under_a_root_question() {
    use super::super::{Operation, Reply, session_tools};
    use omgui_core_api::Role;
    use omgui_core_api::DecisionKind;
    let (_dir, app, child) = application(false).await;
    app.register_adapter(Arc::new(child.holding()), &[]);
    let launch = async |name: &str| {
        let (_, id, _) = delegate(&app, name).await;
        let writer = until(|| app.library().live(&id)).await.writer;
        let turn = until(|| writer.with_dom(|dom| dom.iter().find(|n| n.is_open_turn()).map(|n| n.id))).await;
        app.observe_orchestration(&id);
        (id, writer, turn)
    };
    let (a, first, turn_a) = launch("first").await;
    let (b, second, turn_b) = launch("second").await;
    let msg = first.commit(Draft::insert(turn_a, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "")).unwrap().node;
    let wait = async || {
        let op = Operation::Session(session_tools::Operation::Wait(Arc::from([b.clone()])));
        let Some(Reply::Session(Ok(session_tools::Answer::Wait(states, Some(events))))) = app.interop("parent", op).await else { panic!() };
        (states[0]["status"].clone(), events)
    };
    for with_questions in [false, true] {
        if with_questions {
            for (id, writer) in [(&a, &first), (&b, &second)] {
                let root = writer.with_dom(|dom| dom.root().unwrap().id);
                let attrs = [(attr::KIND, Value::from(DecisionKind::Question)), (attr::STATUS, DecisionStatus::Waiting.into())];
                writer.commit(Draft::insert(root, ElementKind::Decision, attrs, "Root question")).unwrap();
                app.observe_orchestration(id);
            }
        }
        let (state, mut events) = wait().await;
        assert_eq!(state, "working");
        first.commit(Draft::append(msg, "more")).unwrap();
        app.observe_orchestration(&a);
        assert!(!events.receiver.has_changed().unwrap());
        if with_questions {
            second.commit(Draft::set(turn_b, attr::STATUS, TurnStatus::Waiting)).unwrap();
            let mut stalled = app.subscribe();
            for _ in 0..257 {
                app.publish(crate::AppEvent::Problem { session: a.clone(), message: "unrelated".into() });
            }
            assert!(matches!(stalled.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))));
            tokio::time::timeout(Duration::from_secs(2), events.receiver.changed()).await.unwrap().unwrap();
            let ready = tool(&app, "session_wait", json!({"ids":[b], "timeout_ms":0})).await;
            assert_eq!(ready["timed_out"], false);
            assert_eq!(ready["sessions"][0]["status"], "waiting_for_input");
        }
    }
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn discarded_branches_cannot_replace_a_live_interop_caller() {
    use omgui_harness_api::Feature;
    let (_dir, app) = test_app();
    let caps = Capabilities { features: vec![Feature::Compaction], ..Capabilities::host_tools() };
    let adapter = ScriptedAdapter::new("omp").capabilities(caps);
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask", "yolo"]);
    let config = |id: &str, mode: &str| SessionConfig {
        approval_mode: Some(mode.into()), ..app.test_config(id)
    };
    let original = SessionConfig { project: Some("restricted".into()), ..config("source", "always-ask") };
    let live = app.start("omp", original).await.unwrap();
    assert!(app.compact("source", config("unused", "yolo"), None).await.unwrap().is_none());
    let error = app.fork("source", None, config("source", "yolo")).await.err().unwrap();
    assert_eq!(error.code, Errc::AlreadyExists);
    assert!(Arc::ptr_eq(&live, &app.binding("source").unwrap()));
    app.with_orchestration(|runtime| {
        let callers = &runtime.state.interop.callers;
        assert!(!callers.contains_key("unused"));
        assert_eq!(callers["source"].project.as_deref(), Some("restricted"));
        assert_eq!(callers["source"].ctx.approval_mode.as_deref(), Some("always-ask"));
    });
    app.fork("source", None, config("fork", "always-ask")).await.unwrap();
    assert!(adapter.seen().configs[1].host_tools.iter().any(|tool| tool.name == "delegate"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_compaction_decides_once_and_keeps_the_source_admission_guards() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use omgui_core_api::Dom;
    use omgui_harness_api::Feature;
    use omgui_harness_runtime::{Adapter, HarnessSession};
    use omgui_util_api::error::Result;

    struct ChangingAdapter {
        inner: ScriptedAdapter,
        reads: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Adapter for ChangingAdapter {
        fn harness(&self) -> &'static str { self.inner.harness() }

        fn capabilities(&self) -> Capabilities {
            let mut caps = Capabilities::default();
            if self.reads.fetch_add(1, Ordering::Relaxed) == 0 {
                caps.features.push(Feature::Compaction);
            }
            caps
        }

        async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            self.inner.start(config, sink).await
        }

        async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            self.inner.resume(config, dom, sink).await
        }
    }

    let (_dir, app) = test_app();
    let adapter = Arc::new(ChangingAdapter { inner: ScriptedAdapter::new("scripted").holding(), reads: AtomicUsize::new(1) });
    app.register_adapter(adapter.clone(), &[]);
    let source = app.start("scripted", app.test_config("source")).await.unwrap();
    let writer = app.library().live("source").unwrap().writer;
    let attempt = || {
        adapter.reads.store(0, Ordering::Relaxed);
        let summarize: omgui_base_api::Summarize = Arc::new(|_, _| panic!("native compaction must not call the summarizer"));
        app.compact_prepared("source", app.test_config("unused"), Some("keep details"), summarize)
    };
    let seq = writer.seq();
    assert!(attempt().await.unwrap().is_none());
    assert_eq!(adapter.reads.load(Ordering::Relaxed), 1);
    assert_eq!(writer.seq(), seq);
    assert!(Arc::ptr_eq(&source, &app.binding("source").unwrap()));
    assert!(app.binding("unused").is_none());

    app.send("source", Prompt { text: "still working".into(), ..Default::default() }).await.unwrap();
    assert_eq!(attempt().await.err().unwrap().code, Errc::Busy);
    let (root, turn) = writer.with_dom(|dom| (dom.root().unwrap().id, dom.turns().next_back().unwrap().id));
    writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
    assert_eq!(attempt().await.err().unwrap().code, Errc::Busy, "the harness is still running");
    writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, "read-only")).unwrap();
    assert_eq!(attempt().await.err().unwrap().code, Errc::PermissionDenied);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn translated_compaction_binds_only_the_admitted_successor() {
    let (_dir, app, _) = application(false).await;
    let error = app.compact("parent", app.test_config("parent"), None).await.err().unwrap();
    assert_eq!(error.code, Errc::InvalidArgument);
    let summarize: omgui_base_api::Summarize = Arc::new(|_, _| Box::pin(async { Ok("summary".into()) }));
    let next = app.compact_prepared("parent", app.test_config("next"), None, summarize).await.unwrap().unwrap();
    assert!(app.binding("parent").is_none());
    assert!(Arc::ptr_eq(&next, &app.binding("next").unwrap()));
    let dom = app.snapshot("next").unwrap();
    assert_eq!(dom.root().unwrap().str_attr(attr::PARENT_SESSION), Some("parent"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_delegate_queue_deduplicates_cancels_and_wakes_one_per_sample() {
    let (_dir, app, adapter) = application(false).await;
    sample(&app, PressureState::Hold, 10, true, false);
    let (first_call, args) = delegate_call(&app, "first");
    let first = tool(&app, "delegate", args.clone()).await;
    assert_eq!(first["status"], "queued");
    let first_id = first["id"].as_str().unwrap();
    let writer = app.library().live("parent").unwrap().writer;
    writer.commit(Draft::set(first_call, attr::STATUS, CallStatus::Done)).unwrap();
    assert_eq!(tool(&app, "delegate", args).await, first);
    assert_eq!(tool(&app, "task_status", json!({"id": first_id})).await, first);
    assert_eq!(tool(&app, "task_wait", json!({"id": first_id, "timeout_ms": 0})).await, first);

    let cancelled = tool(&app, "delegate", delegate_call(&app, "cancel").1).await;
    let cancelled = cancelled["id"].as_str().unwrap();
    assert_eq!(tool(&app, "task_cancel", json!({"id": cancelled})).await["status"], "cancelled");
    let last = tool(&app, "delegate", delegate_call(&app, "last").1).await;
    let last_id = last["id"].as_str().unwrap();
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["delegates"], 2);
    let admission = app.launch_admission_status();
    assert_eq!(admission.queued.delegates, 2);
    assert!(admission.recovering);
    assert!(adapter.seen().configs.is_empty());

    sample(&app, PressureState::Watch, 11, true, false);
    until(|| app.binding(first_id)).await;
    assert_eq!(tool(&app, "task_status", json!({"id": last_id})).await["status"], "queued");
    sample(&app, PressureState::Watch, 11, true, true);
    assert!(app.binding(last_id).is_none());
    sample(&app, PressureState::Watch, 12, true, true);
    until(|| app.binding(last_id)).await;
    assert_eq!(adapter.seen().configs.iter().map(|c| c.session_id.as_str()).collect::<Vec<_>>(), [first_id, last_id]);
    app.shutdown().await.unwrap();
}

async fn gated(review: bool) -> (tempfile::TempDir, Application, ScriptedAdapter, Arc<tokio::sync::Semaphore>) {
    let (dir, app, adapter) = application(review).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let adapter = adapter.with_start_gate(gate.clone());
    app.register_adapter(Arc::new(adapter.clone()), &[]);
    sample(&app, PressureState::Normal, 1, false, false);
    (dir, app, adapter, gate)
}

async fn entered(adapter: &ScriptedAdapter, count: usize) {
    until(|| (adapter.seen().starting.len() == count).then_some(())).await;
}

#[tokio::test]
async fn delegated_starts_overlap_and_cancel_independently() {
    let (_dir, app, adapter, gate) = gated(false).await;
    let mut children = Vec::new();
    for name in ["a", "b", "c", "d"] { children.push(delegate(&app, name).await); }
    entered(&adapter, 4).await;
    assert!(children.iter().all(|(_, id, _)| app.binding(id).is_none()));

    let cancelled = children.remove(1);
    assert_eq!(tool(&app, "task_cancel", json!({"id": cancelled.1})).await["status"], "cancelled");
    gate.add_permits(4);
    for (_, id, updates) in &mut children {
        let result = tokio::time::timeout(Duration::from_secs(3), updates.wait_for(crate::delegation::terminal)).await.unwrap().unwrap().clone();
        assert_eq!(result["status"], "done", "{id}: {result}");
    }
    until(|| app.with_orchestration(|runtime| runtime.state.interop.starting.is_empty().then_some(()))).await;
    until(|| app.binding(&cancelled.1).is_none().then_some(())).await;
    assert_eq!(cancelled.2.borrow()["status"], "cancelled");
    assert_eq!(adapter.seen().prompts.len(), 3);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn overlapping_starts_hold_the_child_and_live_limits() {
    let (_dir, app, adapter, gate) = gated(false).await;
    app.config().edit(|config| { config.interop.max_children = 2; config.interop.max_live = 3; }).unwrap();
    let refused = async |name: &str| {
        let (_, args) = delegate_call(&app, name);
        app.delegate("parent", serde_json::from_value(args).unwrap()).await.err()
    };
    let (_, first, _) = delegate(&app, "first").await;
    let (_, second, _) = delegate(&app, "second").await;
    assert_eq!(refused("over the child limit").await, Some("too_many_children"));
    for id in [&first, &second] { tool(&app, "task_cancel", json!({"id": id})).await; }
    delegate(&app, "third").await;
    assert_eq!(refused("cancelled starts still hold live slots").await, Some("too_many_children"));
    entered(&adapter, 3).await;
    gate.add_permits(3);
    until(|| app.with_orchestration(|runtime| runtime.state.interop.starting.is_empty().then_some(()))).await;
    gate.add_permits(1);
    delegate(&app, "after the cancelled starts settle").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_cancelled_start_keeps_its_slot_until_its_process_closes() {
    let (_dir, app, adapter, gate) = gated(false).await;
    let closing = Arc::new(tokio::sync::Semaphore::new(0));
    app.register_adapter(Arc::new(adapter.clone().with_close_gate(closing.clone())), &[]);
    app.config().edit(|config| config.interop.max_live = 1).unwrap();
    let (_, id, _) = delegate(&app, "first").await;
    entered(&adapter, 1).await;
    tool(&app, "task_cancel", json!({"id": id})).await;
    gate.add_permits(2);
    until(|| (adapter.seen().configs.len() == 1).then_some(())).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (_, args) = delegate_call(&app, "too early");
    assert_eq!(app.delegate("parent", serde_json::from_value(args).unwrap()).await.err(), Some("too_many_children"));
    closing.add_permits(1);
    until(|| app.with_orchestration(|runtime| runtime.state.interop.starting.is_empty().then_some(()))).await;
    delegate(&app, "after it closes").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn starts_in_progress_reserve_task_room() {
    let (_dir, app, adapter, gate) = gated(false).await;
    task_sample(&app, Some(TaskBudget { current: 448, limit: 768 }), false);
    delegate(&app, "first").await;
    delegate(&app, "second").await;
    let (_, waiting, updates) = delegate(&app, "third").await;
    assert_eq!(updates.borrow()["reason"], "host_capacity");
    entered(&adapter, 2).await;
    gate.add_permits(3);
    until(|| app.with_orchestration(|runtime| runtime.state.interop.starting.is_empty().then_some(()))).await;
    task_sample(&app, Some(TaskBudget { current: 448, limit: 768 }), true);
    until(|| app.binding(&waiting)).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_approved_launch_doesnt_wait_for_another_start() {
    let (_dir, app, adapter, gate) = gated(true).await;
    let mut ids = Vec::new();
    for name in ["first", "second"] {
        let (_, id, _) = delegate(&app, name).await;
        let writer = app.library().live("parent").unwrap().writer;
        app.answer("parent", review_card(&writer), allow_once("user")).await.unwrap();
        ids.push(id);
        entered(&adapter, ids.len()).await;
    }
    assert_eq!(adapter.seen().starting, ids);
    gate.add_permits(2);
    for id in &ids { until(|| app.binding(id)).await; }
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_hold_leaves_existing_interactive_sessions_responsive() {
    let (_dir, app) = test_app();
    let harness = ScriptedAdapter::new("omp");
    app.register_adapter(Arc::new(harness.clone()), &[]);
    for id in ["chat-a", "chat-b"] {
        app.start("omp", app.test_config(id)).await.unwrap();
    }
    sample(&app, PressureState::Hold, 1, true, true);
    let first = app.send("chat-a", Prompt { text: "first chat".into(), ..Default::default() });
    let second = app.send("chat-b", Prompt { text: "second chat".into(), ..Default::default() });
    tokio::time::timeout(Duration::from_secs(3), async { tokio::try_join!(first, second) })
        .await.unwrap().unwrap();
    let mut delivered = harness.seen().prompts;
    delivered.sort_unstable();
    assert_eq!(delivered, ["first chat", "second chat"]);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_delegate_revalidates_cancelled_call_and_closed_parent() {
    let (_dir, app, adapter) = application(false).await;
    sample(&app, PressureState::Hold, 1, true, false);
    let (call, _, mut updates) = delegate(&app, "cancelled call").await;
    let writer = app.library().live("parent").unwrap().writer;
    writer.commit(Draft::set(call, attr::STATUS, CallStatus::Cancelled)).unwrap();
    sample(&app, PressureState::Watch, 2, true, true);
    assert_eq!(updates.borrow_and_update()["status"], "failed");
    assert_eq!(updates.borrow_and_update()["text"], "parent_call_inactive");

    sample(&app, PressureState::Hold, 3, true, false);
    let (_, _, updates) = delegate(&app, "closed parent").await;
    app.close("parent", false).await.unwrap();
    sample(&app, PressureState::Normal, 4, true, true);
    assert_eq!(updates.borrow()["status"], "cancelled");
    assert!(adapter.seen().configs.is_empty());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_review_stays_queued_after_approval_and_rechecks_policy() {
    let (_dir, app, adapter) = application(true).await;
    sample(&app, PressureState::Watch, 1, true, false);
    let (_, id, updates) = delegate(&app, "review").await;
    let writer = app.library().live("parent").unwrap().writer;
    let card = review_card(&writer);
    sample(&app, PressureState::Hold, 2, true, false);
    app.answer("parent", card, allow_once("user")).await.unwrap();
    assert_eq!(tool(&app, "task_status", json!({"id": id})).await["status"], "queued");
    assert!(adapter.seen().configs.is_empty());
    app.config().edit(|config| config.interop.enabled = false).unwrap();
    sample(&app, PressureState::Watch, 3, true, true);
    assert_eq!(updates.borrow()["text"], "target_disabled");
    assert!(adapter.seen().configs.is_empty());
    writer.with_dom(|dom| assert_eq!(dom.get(card).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str())));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_shadow_reports_without_delaying_delegate() {
    let (_dir, app, adapter) = application(false).await;
    sample(&app, PressureState::Hold, 5, false, false);
    let delegated = tool(&app, "delegate", delegate_call(&app, "shadow").1).await;
    assert_ne!(delegated["status"], "queued");
    let id = delegated["id"].as_str().unwrap();
    until(|| app.binding(id)).await;
    let status = tool(&app, "workload_status", json!({})).await;
    assert_eq!(status["pressure"]["state"], "hold");
    assert_eq!(status["pressure"]["enforce"], false);
    assert_eq!(status["admission"]["shadow_would_defer"], 1);
    assert_eq!(status["admission"]["queued"]["delegates"], 0);
    assert_eq!(adapter.seen().configs[0].session_id, id);
    app.shutdown().await.unwrap();
}

struct AdmissionProbe(std::sync::mpsc::Sender<String>);

impl omgui_ext_api::ExtensionHandle for AdmissionProbe {
    fn dispatch(&mut self, call: omgui_ext_api::ExtensionCall, host: &mut dyn omgui_ext_api::Host) -> omgui_ext_api::RpcResult {
        use omgui_ext_api::{ExtensionCall, HostCall};
        match call {
            ExtensionCall::Initialize { protocol, .. } => Ok(json!({"protocol": protocol})),
            ExtensionCall::Activate {} => {
                for (request, program) in [("agent", false), ("program", true), ("program", true)] {
                    host.call(HostCall::Admit { session: "parent".into(), request: request.into(), program })?;
                }
                Ok(Json::Null)
            }
            ExtensionCall::Hook { event, data, .. } if event == "admit" => {
                if data["room"] != true { return Ok(json!("retry")); }
                self.0.send(data["request"].as_str().unwrap().to_owned()).unwrap();
                Ok(json!("launched"))
            }
            _ => Ok(Json::Null),
        }
    }
}

fn admission_probe(app: &Application) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let transport = omgui_ext_api::InProcess::new(Box::new(AdmissionProbe(tx))).unwrap();
    let manifest = serde_json::from_value(json!({
        "manifest":1, "id":"probe", "version":"1", "title":"Probe", "enabledByDefault":true,
        "trust":"bundled", "permissions":["sessions.spawn", "exec.gated"],
        "contributes":{}, "entry":{"runtime":"native", "main":"probe"}
    })).unwrap();
    app.install_extension(manifest, omgui_ext_api::Trust::Bundled, "1", None, Box::new(transport)).unwrap();
    rx
}

#[tokio::test]
async fn extension_reservations_use_exact_program_and_session_budgets() {
    let (_dir, app) = test_app();
    sample(&app, PressureState::Normal, 1, false, false);
    let budget = |current| Some(TaskBudget { current, limit: 768 });
    task_sample(&app, budget(700), false);
    let launched = admission_probe(&app);
    for current in [700, 689] {
        task_sample(&app, budget(current), true);
        assert!(launched.try_recv().is_err());
        app.with_orchestration(|runtime| {
            let queue = &runtime.state.admission;
            let counts = queue.status(queue.read()).queued;
            assert_eq!((counts.extension_agents, counts.extension_programs), (1, 1));
        });
    }
    for (current, expected) in [(688, Some("program")), (577, None), (576, Some("agent"))] {
        task_sample(&app, budget(current), true);
        assert_eq!(launched.try_recv().ok().as_deref(), expected, "current={current}");
    }
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn extension_launches_share_the_recovery_sample_and_defer_impossible_limits_to_the_kernel() {
    let (_dir, app) = test_app();
    sample(&app, PressureState::Hold, 1, true, false);
    task_sample(&app, Some(TaskBudget { current: 0, limit: 100 }), false);
    let launched = admission_probe(&app);
    use PressureState::{Hold, Watch};
    for (state, seq, expected) in [(Hold, 1, None), (Watch, 2, Some("agent")), (Watch, 2, None), (Watch, 3, Some("program"))] {
        sample(&app, state, seq, true, true);
        assert_eq!(launched.try_recv().ok().as_deref(), expected, "sample {seq} expected {expected:?}");
    }
    app.shutdown().await.unwrap();
}

#[test]
fn task_budget_requires_exact_headroom_when_the_limit_can_fit_it() {
    let mut queue = Queue { task_reading: Some(None), ..Default::default() };
    assert!(queue.has_task_room(SESSION_TASKS, 0));
    for (current, limit, fits, program) in [(576, 768, true, None), (577, 768, false, Some(true)), (1, 192, false, None)] {
        queue.task_reading = Some(Some(TaskBudget { current, limit }));
        assert_eq!(queue.has_task_room(SESSION_TASKS, 0), fits, "{current}/{limit}");
        if let Some(expected) = program { assert_eq!(queue.has_task_room(PROGRAM_TASKS, 0), expected, "{current}/{limit}"); }
    }
}

#[tokio::test]
async fn task_budget_leaves_a_session_reservation_that_cannot_fit_to_the_kernel() {
    let (_dir, app, _) = application(false).await;
    sample(&app, PressureState::Normal, 1, false, false);
    task_sample(&app, Some(TaskBudget { current: 0, limit: 100 }), false);
    let reply = tool(&app, "delegate", delegate_call(&app, "capacity").1).await;
    let id = reply["id"].as_str().unwrap();
    until(|| app.binding(id)).await;
    assert_ne!(reply["status"], "queued");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn task_budget_reports_host_capacity_while_a_delegate_is_queued() {
    let (_dir, app, adapter) = application(false).await;
    sample(&app, PressureState::Normal, 1, false, false);
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), false);
    let (_, args) = delegate_call(&app, "capacity");
    let queued = tool(&app, "delegate", args.clone()).await;
    let id = queued["id"].as_str().unwrap();
    assert_eq!(queued["status"], "queued");
    assert_eq!(queued["reason"], "host_capacity");
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), true);
    assert_eq!(tool(&app, "delegate", args).await, queued);
    assert_eq!(tool(&app, "task_status", json!({"id": id})).await, queued);
    assert!(adapter.seen().configs.is_empty());

    task_sample(&app, Some(TaskBudget { current: 100, limit: 768 }), true);
    until(|| app.binding(id)).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn task_budget_defers_a_reviewed_launch_after_approval() {
    let (_dir, app, adapter) = application(true).await;
    sample(&app, PressureState::Normal, 1, false, false);
    let (_, id, mut updates) = delegate(&app, "review capacity").await;
    let writer = app.library().live("parent").unwrap().writer;
    let card = review_card(&writer);
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), false);
    app.answer("parent", card, allow_once("user")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), updates.wait_for(|status| status["reason"] == "host_capacity")).await.unwrap().unwrap();
    assert!(adapter.seen().configs.is_empty());

    task_sample(&app, Some(TaskBudget { current: 100, limit: 768 }), true);
    until(|| app.binding(&id)).await;
    app.shutdown().await.unwrap();
}
