use super::*;
use AccessLevel::*;
use omgui_bus_api::NodeKey;
use omgui_harness_api::Capabilities;
use omgui_harness::testing::ScriptedAdapter;

pub(super) async fn scripted(ids: &[&str]) -> (tempfile::TempDir, crate::Application, ScriptedAdapter) {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::Application::open_local(dir.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
    let harness = ScriptedAdapter::new("scripted");
    app.register_adapter(Arc::new(harness.clone()), &[]);
    for &id in ids {
        app.start("scripted", SessionConfig { session_id: id.into(), cwd: dir.path().into(), ..Default::default() }).await.unwrap();
    }
    (dir, app, harness)
}

pub(super) fn job(runtime: &mut Runtime, writer: &Arc<SessionWriter>, id: &str, args: &Delegate, graph: bool) -> NodeId {
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    record_job(runtime, ParentJournal::Open(writer.clone()), JobRecord {
        id, parent: "parent", graph, args, access: AccessLevel::ReadOnly, caveat: None,
        title: id, role: "", call: None, container: root, wait: None,
    }).unwrap()
}

#[test]
fn delegated_tool_rules_are_antigravity_only() {
    let mut prompt = "Search the repository".to_owned();
    append_target_tool_rules(&mut prompt, "omp", AccessLevel::Full, None);
    assert_eq!(prompt, "Search the repository");
    for access in [AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Edits] {
        let mut prompt = "Search the repository".to_owned();
        append_target_tool_rules(&mut prompt, "antigravity", access, None);
        assert!(prompt.contains("Antigravity tool rules:"));
        assert!(prompt.contains("`git ls-files`") && prompt.contains("`git grep -n`"));
        assert!(!prompt.contains("Full access command allow list"));
    }
}

#[test]
fn delegated_tool_rules_name_the_characters_that_force_approval() {
    let mut prompt = String::new();
    append_target_tool_rules(&mut prompt, "antigravity", AccessLevel::Full, None);
    assert!(prompt.contains("`git grep -n -F <word>`"));
    assert!(prompt.contains("avoid regular expressions"));
    for c in omgui_harness_antigravity::BREAKOUT_CHARS.iter().chain(omgui_harness_antigravity::SUSPICIOUS_CHARS) {
        assert!(prompt.contains(&format!("`{}`", c.escape_default())), "{c:?}");
    }
    assert!(!prompt.contains("`]`"));
}

#[test]
fn delegated_tool_rules_list_full_access_defaults() {
    let mut prompt = String::new();
    append_target_tool_rules(&mut prompt, "antigravity", AccessLevel::Full, None);
    assert!(prompt.contains("  - \"git ls-files\"\n"));
    assert!(prompt.contains("  - \"cargo test\"\n"));
    assert!(prompt.contains("Commands outside this list wait"));
}

#[test]
fn delegated_tool_rules_use_the_custom_allow_list_instead_of_defaults() {
    let mut prompt = String::new();
    let commands = ["git status".into(), "cargo check".into()];
    append_target_tool_rules(&mut prompt, "antigravity", AccessLevel::Full, Some(&commands));
    let listed: Vec<_> = prompt.lines().filter_map(|line| line.strip_prefix("  - ")).collect();
    assert_eq!(listed, ["\"git status\"", "\"cargo check\""]);

    let mut prompt = String::new();
    append_target_tool_rules(&mut prompt, "antigravity", AccessLevel::Full, Some(&[]));
    assert!(prompt.contains("allow list (normal path and argument checks still apply): none."));
}

#[tokio::test]
async fn waiting_preserves_queued_input_and_terminal_snapshots_after_sender_closes() {
    for snapshot in [
        queued("child", HOST_CAPACITY),
        json!({"id":"child","status":"waiting_for_input"}),
        json!({"id":"child","status":"done","text":"ready"}),
    ] {
        let mut status = watch::channel(snapshot.clone()).1;
        assert_eq!(wait_for_status("child", &mut status, Duration::ZERO).await, snapshot);
    }
}

#[tokio::test]
async fn dropped_question_can_be_replaced_and_the_next_waiter_is_cancelled_on_close() {
    let (_dir, app, _) = scripted(&["parent", "child"]).await;
    let writer = app.library().live("child").unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap();
    let args = serde_json::from_value(json!({"task":"ask", "harness":"scripted"})).unwrap();
    app.with_orchestration(|runtime| {
        let parent = runtime.writer("parent").unwrap();
        job(runtime, &parent, "child", &args, false);
        let mut ask = || {
            let (reply, receive) = oneshot::channel();
            let question = serde_json::from_value(json!({"question":"Which row?"})).unwrap();
            child_decisions::raise(runtime, "child", question, &mut Some(reply)).map(|_| receive)
        };
        let first = ask().unwrap();
        assert!(matches!(ask(), Err("question_already_waiting")));
        drop(first);
        let mut next = ask().unwrap();
        assert_eq!(writer.with_dom(|dom| dom.waiting_decisions().len()), 1);
        closing(runtime, "child", Some(&writer));
        assert!(matches!(next.try_recv(), Ok(Reply::Question(Err("question_cancelled")))));
        assert_eq!(writer.with_dom(|dom| dom.waiting_decisions().len()), 0);
    });
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn explicit_reads_leave_only_unclaimed_results_for_automatic_delivery() {
    let (_dir, app, harness) = scripted(&["parent", "first", "middle"]).await;
    let writer = app.library().live("parent").unwrap().writer;
    let args = serde_json::from_value(json!({"task":"read", "harness":"scripted", "mode":"async"})).unwrap();
    app.track_orchestration_send("parent");
    app.with_orchestration(|runtime| {
        let launch = |runtime: &mut Runtime, id: &str, args: &Delegate| {
            job(runtime, &writer, id, args, false);
            let delivery = runtime.state.interop.live[id].delivery.clone();
            finish(runtime, id, JobStatus::Done, id.to_owned());
            delivery
        };
        let first = launch(runtime, "first", &args);
        let middle = launch(runtime, "middle", &args);
        let last = launch(runtime, "last", &args);
        wake_result(runtime, "parent", "first", &first);
        let wrong = runtime.state.interop.idle["first"].job;
        runtime.state.interop.idle.get_mut("middle").unwrap().job = wrong;
        assert_eq!(task_status(runtime, "parent", "middle", AccessLevel::ReadOnly).unwrap()["text"], "middle");
        assert_eq!(*middle.locked(), Delivery::Acknowledged);
        let (status, delivery) = observe(runtime, "parent", "last").unwrap();
        let snapshot = status.borrow().clone();
        let stale = Arc::new(Mutex::new(Delivery::Wake));
        acknowledge_result(runtime, "parent", "last", &snapshot, &status, &stale);
        assert_eq!(*last.locked(), Delivery::Wake);
        let pending = &runtime.state.interop.pending["parent"];
        assert!(pending.iter().map(|result| result.id.as_str()).eq(["first", "last"]));
        acknowledge_result(runtime, "parent", "last", &snapshot, &status, &delivery);
        assert_eq!(*last.locked(), Delivery::Acknowledged);
        assert_eq!(*first.locked(), Delivery::Wake);
        let args = serde_json::from_value(json!({"task":"read", "harness":"scripted", "mode":"wait"})).unwrap();
        let receipt = launch(runtime, "late", &args);
        let (status, observed) = observe(runtime, "parent", "late").unwrap();
        wake_result(runtime, "parent", "late", &receipt);
        let snapshot = status.borrow().clone();
        acknowledge_result(runtime, "parent", "late", &snapshot, &status, &observed);
        assert_eq!(*receipt.locked(), Delivery::Acknowledged);
    });
    app.clear_orchestration_send("parent");
    tokio::time::timeout(Duration::from_secs(3), async {
        while harness.seen().prompts.is_empty() { tokio::task::yield_now().await; }
    }).await.unwrap();
    let prompts = harness.seen().prompts;
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("\"id\":\"first\""));
    writer.with_dom(|dom| {
        for id in ["first", "middle", "last", "late"] {
            assert_eq!(task_job(dom, id).unwrap().bool_attr(attr::RESULT_ACKNOWLEDGED), Some(true));
        }
    });
    app.with_orchestration(|runtime| assert!(!runtime.state.interop.pending.contains_key("parent")));
    app.shutdown().await.unwrap();
}

async fn delegate_with_wrapper(server: &str) -> Outcome {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::Application::open_local(dir.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::host_tools());
    app.register_adapter(Arc::new(parent), &["always-ask"]);
    let target = ScriptedAdapter::new("claude").capabilities(Capabilities::host_tools())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    app.register_adapter(Arc::new(target), &[]);
    app.start("omp", SessionConfig { session_id: "parent".into(), cwd: dir.path().into(), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
    let writer = app.library().live("parent").unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("call_mcp_tool")), (attr::STATUS, CallStatus::Running.into()),
    ], "")).unwrap().node;
    let args = json!({"task":"Say hello", "harness":"claude", "access":"read-only", "mode":"async"});
    let wrapper = json!({"ServerName":server, "ToolName":"delegate", "Arguments":args});
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], wrapper.to_string())).unwrap();
    let request: Delegate = serde_json::from_value(args).unwrap();
    let outcome = app.delegate("parent", request).await;
    app.shutdown().await.unwrap();
    outcome
}

#[tokio::test]
async fn acp_mcp_wrapper_call_starts_the_delegation() {
    let (child, _, _) = delegate_with_wrapper("loa").await.unwrap();
    assert!(!child.is_empty());
}

#[tokio::test]
async fn acp_mcp_wrapper_for_another_server_does_not_start_a_delegation() {
    assert!(matches!(delegate_with_wrapper("other").await, Err("parent_call_pending")));
}

#[test]
fn exact_admission_never_rounds_down_explicit_grants() {
    let support = DelegationSupport([LevelStatus::Verified, LevelStatus::Unverified { caveat: "shell can run".into(), effective: Ask }, LevelStatus::Unsupported { reason: "no edits".into() }, LevelStatus::Verified]);
    assert_eq!(select_level(&support, "codex", false, Some(Ask), Full).unwrap_err(), "target_access_unsupported");
    assert_eq!(select_level(&support, "codex", true, Some(Ask), Full).unwrap(), (Ask, Some("shell can run".into())));
    assert_eq!(select_level(&support, "codex", true, Some(Edits), Full).unwrap_err(), "target_access_unsupported");
    assert_eq!(select_level(&support, "codex", true, Some(Full), Ask).unwrap_err(), "access_escalation_denied");
    assert_eq!(select_level(&support, "codex", true, None, Full).unwrap(), (Full, None));
    assert_eq!(select_level(&support, "codex", true, None, Edits).unwrap(), (ReadOnly, None));
    let unverified_only = DelegationSupport([LevelStatus::Unverified { caveat: "c".into(), effective: ReadOnly }, LevelStatus::Unsupported { reason: "r".into() }, LevelStatus::Unsupported { reason: "r".into() }, LevelStatus::Unsupported { reason: "r".into() }]);
    assert_eq!(select_level(&unverified_only, "agy", false, None, Full).unwrap_err(), "target_access_unsupported");
    assert_eq!(select_level(&unverified_only, "agy", true, None, Full).unwrap_err(), "target_access_unsupported", "opt-in never widens an omitted grant");
}

#[test]
fn effective_rights_bound_admission_and_discovery_for_unverified_mappings() {
    let support = DelegationSupport([LevelStatus::Verified, LevelStatus::Verified,
        LevelStatus::Unverified { caveat: "shell".into(), effective: Full }, LevelStatus::Verified]);
    assert_eq!(support.effective(Edits), Full);
    assert_eq!(support.effective(Ask), Ask);
    assert_eq!(select_level(&support, "codex", true, Some(Edits), Edits).unwrap_err(), "access_escalation_denied");
    assert_eq!(select_level(&support, "codex", false, Some(Edits), Edits).unwrap_err(), "access_escalation_denied");
    assert_eq!(select_level(&support, "codex", true, None, Edits).unwrap(), (Ask, None));
    assert_eq!(select_level(&support, "codex", true, Some(Edits), Full).unwrap(), (Edits, Some("shell".into())));
}

#[test]
fn omitted_access_never_escalates_through_opt_in() {
    let agy = DelegationSupport([
        LevelStatus::Unverified { caveat: "c".into(), effective: ReadOnly },
        LevelStatus::Unverified { caveat: "c".into(), effective: Ask },
        LevelStatus::Unverified { caveat: "c".into(), effective: Edits },
        LevelStatus::Unverified { caveat: "c".into(), effective: Full },
    ]);
    for setting in [false, true] {
        assert_eq!(select_level(&agy, "antigravity", setting, None, Full).unwrap(), (Ask, Some("c".into())),
            "omitted access picks compatibility Ask regardless of opt-in ({setting})");
    }
    assert_eq!(select_level(&agy, "antigravity", false, Some(Full), Full).unwrap_err(), "target_access_unsupported");
    assert_eq!(select_level(&agy, "antigravity", true, Some(Full), Full).unwrap(), (Full, Some("c".into())));
}

#[test]
fn agy_compatibility_exception_admits_unverified_ask_without_opt_in() {
    let agy = DelegationSupport([LevelStatus::Unverified { caveat: "auto may execute".into(), effective: ReadOnly }, LevelStatus::Unverified { caveat: "auto may execute".into(), effective: Ask }, LevelStatus::Unsupported { reason: "no".into() }, LevelStatus::Unsupported { reason: "no".into() }]);
    assert_eq!(select_level(&agy, "antigravity", false, Some(Ask), Full).unwrap(), (Ask, Some("auto may execute".into())));
    assert_eq!(select_level(&agy, "antigravity", false, Some(ReadOnly), Full).unwrap_err(), "target_access_unsupported");
    assert_eq!(select_level(&agy, "codex", false, Some(Ask), Full).unwrap_err(), "target_access_unsupported");
    let selectable = |setting| AccessLevel::ALL.into_iter().filter(|&level| select_level(&agy, "antigravity", setting, Some(level), Full).is_ok()).collect::<Vec<_>>();
    assert_eq!(selectable(false), vec![Ask]);
    assert_eq!(selectable(true), vec![ReadOnly, Ask]);
}
