use super::*;
use AccessLevel::*;
use crate::tests::{delegation::antigravity_ask_support, turn::RunningTurn};
use omgui_harness_api::Capabilities;
use omgui_harness::testing::ScriptedAdapter;

pub(super) async fn scripted(ids: &[&str]) -> (tempfile::TempDir, crate::Application, ScriptedAdapter) {
    let (dir, app) = crate::Application::test_local("local");
    let harness = ScriptedAdapter::new("scripted");
    app.register_adapter(Arc::new(harness.clone()), &[]);
    for &id in ids {
        app.start("scripted", app.test_config(id)).await.unwrap();
    }
    (dir, app, harness)
}

pub(super) fn job(runtime: &mut Runtime, writer: &Arc<SessionWriter>, id: &str, args: &Delegate, graph: bool) -> NodeId {
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let draft = args.job(id, root, None, ReadOnly, None, (id, ""));
    let parent = if graph { ParentJournal::Graph(runtime.handle.library().clone(), "parent".into()) }
        else { ParentJournal::Open(writer.clone()) };
    record_job(runtime, parent, id, args, draft, None).unwrap()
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
    assert!(prompt.contains("`git grep -n -F \"fn name(\"`. Everywhere else, keep these characters out"));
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
    let writer = RunningTurn::new(&app, "child").writer;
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
    assert!(prompts[0].contains("\"id\":\"first\"") && !prompts[0].contains(FOLLOWED_UP));
    writer.with_dom(|dom| {
        for id in ["first", "middle", "last", "late"] {
            assert_eq!(task_job(dom, id).unwrap().bool_attr(attr::RESULT_ACKNOWLEDGED), Some(true));
        }
    });
    app.with_orchestration(|runtime| assert!(!runtime.state.interop.pending.contains_key("parent")));
    app.shutdown().await.unwrap();
}

fn decide(writer: &SessionWriter, parent: NodeId, kind: DecisionKind, status: DecisionStatus, answers: &[&str], by: &str, title: &str) {
    let answers = Value::List(answers.iter().copied().map(Value::from).collect());
    let attrs = [(attr::KIND, Value::from(kind)), (attr::STATUS, status.into()), (attr::ANSWER, answers), (attr::BY, by.into()), (attr::TITLE, title.into())];
    writer.commit(Draft::insert(parent, ElementKind::Decision, attrs, "")).unwrap();
}

fn deny(writer: &SessionWriter, parent: NodeId, by: &str, title: &str) {
    decide(writer, parent, DecisionKind::Approval, DecisionStatus::Answered, &[answer::DENY], by, title);
}

#[tokio::test]
async fn a_silent_child_reports_every_denied_action_in_the_live_and_stored_result() {
    use DecisionKind::{Approval, Plan, Question};
    use DecisionStatus::{Answered, Cancelled};
    let (_dir, app, _) = scripted(&["parent", "child"]).await;
    let writer = app.library().live("child").unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    deny(&writer, root, "antigravity-policy", "Startup write");
    let turn = RunningTurn::new(&app, "child");
    let call = turn.call("write_file", &json!({}));
    deny(&writer, call, "user", " File denied.txt ");
    deny(&writer, turn.id, omgui_session::decision::TIMEOUT_BY, "");
    decide(&writer, turn.id, Approval, Answered, &[answer::ALLOW_ONCE, answer::DENY], "user", "Allowed");
    decide(&writer, turn.id, Approval, Cancelled, &[], "", "Never answered");
    decide(&writer, turn.id, Question, Answered, &[answer::DENY], "user", "A question");
    decide(&writer, turn.id, Plan, Answered, &[answer::REJECT], "user", "A plan");
    writer.commit(Draft::set(turn.id, attr::STATUS, "done")).unwrap();
    let next = RunningTurn::new(&app, "child");
    deny(&writer, next.id, "user", "A later turn");

    let args = serde_json::from_value(json!({"task":"write", "harness":"scripted"})).unwrap();
    app.with_orchestration(|runtime| {
        let parent = runtime.writer("parent").unwrap();
        let job = job(runtime, &parent, "child", &args, false);
        let live = runtime.state.interop.live["child"].status.subscribe();
        finish_turn(runtime, "child", Some(turn.id));
        let expected = json!({"id":"child", "status":"done", "text":"", "truncated":false, "read":{"id":"child"}, "denied":[
            {"title":"Startup write"}, {"tool":"write_file", "title":"File denied.txt"}, {},
        ]});
        assert_eq!(*live.borrow(), expected);
        assert_eq!(parent.with_dom(|dom| stored_result("child", dom.get(job).unwrap())), expected);
        assert_eq!(task_status(runtime, "parent", "child", ReadOnly).unwrap(), expected);
    });
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_or_cancelling_a_child_keeps_its_denied_actions() {
    let (_dir, app, _) = scripted(&["parent", "child", "clean"]).await;
    let turn = RunningTurn::new(&app, "child");
    deny(&turn.writer, turn.id, "user", "Run ls");
    let clean = RunningTurn::new(&app, "clean").writer;
    let args = serde_json::from_value(json!({"task":"write", "harness":"scripted"})).unwrap();
    app.with_orchestration(|runtime| {
        let parent = runtime.writer("parent").unwrap();
        for id in ["child", "clean"] { job(runtime, &parent, id, &args, false); }
        let denied = json!([{"title":"Run ls"}]);
        assert_eq!(child_denied(runtime, "child", Some(&turn.writer)), Some(denied.clone()));
        closing(runtime, "child", Some(&turn.writer));
        closing(runtime, "clean", Some(&clean));
        parent.with_dom(|dom| {
            let stored = |id| stored_result(id, task_job(dom, id).unwrap());
            assert_eq!((&stored("child")["status"], &stored("child")["denied"]), (&json!("cancelled"), &denied));
            assert_eq!(stored("clean"), json!({"id":"clean", "status":"cancelled", "text":"", "truncated":false, "read":{"id":"clean"}}));
            assert!(task_job(dom, "clean").unwrap().attr(attr::DENIED).is_none());
        });
    });
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn denied_actions_are_bounded_on_character_boundaries() {
    let (_dir, app, _) = scripted(&["child"]).await;
    let turn = RunningTurn::new(&app, "child");
    for _ in 0..MAX_DENIED + 5 { deny(&turn.writer, turn.id, "user", &"é".repeat(MAX_DENIED_CHARS + 1)); }
    let denied = turn.writer.with_dom(|dom| denied_actions(dom, NodeId(0), None)).unwrap();
    let denied = denied.as_array().unwrap();
    assert_eq!(denied.len(), MAX_DENIED);
    assert!(denied.iter().all(|action| action["title"].as_str().unwrap().chars().count() == MAX_DENIED_CHARS));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn reading_or_cancelling_a_follow_up_keeps_an_unread_first_result() {
    for read_first in [false, true] {
        for tool in ["task_status", "task_wait", "task_cancel"] {
            let (_dir, app, harness) = scripted(&["parent", "child"]).await;
            let parent = app.library().live("parent").unwrap().writer;
            let child = app.library().live("child").unwrap().writer;
            let root = child.with_dom(|dom| dom.root().unwrap().id);
            for (name, value) in [(attr::DELEGATED_ACCESS, "read-only"), (attr::PARENT_SESSION, "parent")] {
                child.commit(Draft::set(root, name, value)).unwrap();
            }
            let answer = |text: &str| {
                let turn = RunningTurn::new(&app, "child");
                child.commit(Draft::insert(turn.id, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap();
                child.commit(Draft::set(turn.id, attr::STATUS, "done")).unwrap();
                turn.id
            };
            let args = serde_json::from_value(json!({"task":"read", "harness":"scripted", "mode":"async"})).unwrap();
            app.track_orchestration_send("parent");
            let job = app.with_orchestration(|runtime| job(runtime, &parent, "child", &args, false));
            parent.commit(Draft::set(job, attr::CALL, job)).unwrap();
            let first = answer("first answer");
            app.with_orchestration(|runtime| {
                finish_turn(runtime, "child", Some(first));
                if read_first { assert_eq!(task_status(runtime, "parent", "child", ReadOnly).unwrap()["text"], "first answer"); }
                reserve_turn(runtime, "child").unwrap();
            });
            if tool != "task_cancel" {
                let second = answer("second answer");
                app.with_orchestration(|runtime| finish_turn(runtime, "child", Some(second)));
            }
            app.with_orchestration(|runtime| {
                let result = match tool {
                    "task_status" => task_status(runtime, "parent", "child", ReadOnly).unwrap(),
                    "task_cancel" => task_cancel(runtime, "parent", "child", ReadOnly).unwrap(),
                    _ => {
                        let (status, delivery) = observe(runtime, "parent", "child").unwrap();
                        let snapshot = status.borrow().clone();
                        acknowledge_result(runtime, "parent", "child", &snapshot, &status, &delivery);
                        snapshot
                    }
                };
                let expected = if tool == "task_cancel" { ("cancelled", "") } else { ("done", "second answer") };
                assert_eq!((result["status"].as_str().unwrap(), result["text"].as_str().unwrap()), expected);
                assert_eq!(runtime.state.interop.pending.contains_key("parent"), !read_first, "{tool}");
                assert_eq!(parent.with_dom(|dom| task_job(dom, "child").unwrap().bool_attr(attr::RESULT_ACKNOWLEDGED)), read_first.then_some(true), "{tool}");
            });
            app.clear_orchestration_send("parent");
            if !read_first {
                tokio::time::timeout(Duration::from_secs(3), async {
                    while harness.seen().prompts.is_empty() { tokio::task::yield_now().await; }
                }).await.unwrap_or_else(|_| panic!("{tool} lost the first result"));
                let prompt = &harness.seen().prompts[0];
                assert!(prompt.contains("first answer") && prompt.contains(FOLLOWED_UP), "{tool}: {prompt}");
            }
            app.shutdown().await.unwrap();
        }
    }
}

async fn delegate_with_wrapper(server: &str) -> Outcome {
    let (_dir, app) = crate::Application::test_local("local");
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::host_tools());
    app.register_adapter(Arc::new(parent), &["always-ask"]);
    let target = ScriptedAdapter::new("claude").capabilities(Capabilities::host_tools())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    app.register_adapter(Arc::new(target), &[]);
    app.start("omp", SessionConfig { approval_mode: Some("always-ask".into()), ..app.test_config("parent") }).await.unwrap();
    let turn = RunningTurn::new(&app, "parent");
    let args = json!({"task":"Say hello", "harness":"claude", "access":"read-only", "mode":"async"});
    let wrapper = json!({"ServerName":server, "ToolName":"delegate", "Arguments":args});
    turn.call("call_mcp_tool", &wrapper);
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
    let agy = DelegationSupport(AccessLevel::ALL.map(|effective| LevelStatus::Unverified { caveat: "c".into(), effective }));
    for setting in [false, true] {
        assert_eq!(select_level(&agy, "antigravity", setting, None, Full).unwrap(), (Ask, Some("c".into())),
            "omitted access picks compatibility Ask regardless of opt-in ({setting})");
    }
    assert_eq!(select_level(&agy, "antigravity", false, Some(Full), Full).unwrap_err(), "target_access_unsupported");
    assert_eq!(select_level(&agy, "antigravity", true, Some(Full), Full).unwrap(), (Full, Some("c".into())));
}

#[test]
fn agy_compatibility_exception_admits_unverified_ask_without_opt_in() {
    let agy = antigravity_ask_support();
    assert_eq!(select_level(&agy, "antigravity", false, Some(Ask), Full).unwrap(), (Ask, Some("auto may execute".into())));
    assert_eq!(select_level(&agy, "antigravity", false, Some(ReadOnly), Full).unwrap_err(), "target_access_unsupported");
    assert_eq!(select_level(&agy, "codex", false, Some(Ask), Full).unwrap_err(), "target_access_unsupported");
    let selectable = |setting| AccessLevel::ALL.into_iter().filter(|&level| select_level(&agy, "antigravity", setting, Some(level), Full).is_ok()).collect::<Vec<_>>();
    assert_eq!(selectable(false), vec![Ask]);
    assert_eq!(selectable(true), vec![ReadOnly, Ask]);
}
