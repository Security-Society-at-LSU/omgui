use omgui_session_view::session_activity::*;
use super::{NO_ATTRS, insert};
use omgui_core_api::{Dom, ElementKind, JobKind, NodeId, Value, attr, schema::native_attr};
use omgui_journal::agent_run::{Activity, RunDetails, RunResult, RunRetry, RunTool};

fn session_dom() -> (Dom, NodeId, NodeId) {
    let (mut dom, root) = super::session_root("parent", "omp", "node", 0, 0);
    let turn = insert(&mut dom, root, ElementKind::Turn, NO_ATTRS, "");
    (dom, root, turn)
}

#[test]
fn recent_jobs_orders_newest_started_first_with_unstarted_first_and_reverse_doc_ties() {
    let (mut dom, root, _) = session_dom();
    for (title, started) in [
        ("a", Some(1)),
        ("b", Some(3)),
        ("none", None),
        ("c", Some(2)),
        ("d", Some(3)),
    ] {
        let mut attrs: Vec<(&str, Value)> = vec![(attr::KIND, "shell".into()), (attr::TITLE, title.into())];
        attrs.extend(started.map(|s| (attr::STARTED, Value::Int(s))));
        insert(&mut dom, root, ElementKind::Job, attrs, "");
    }
    let order: Vec<_> = recent_jobs(&dom, JobKind::Shell)
        .into_iter()
        .map(|n| n.str_attr(attr::TITLE).unwrap())
        .collect();
    assert_eq!(order, ["none", "d", "b", "c", "a"]);
}

#[test]
fn latest_subagent_jobs_deduplicates_resumed_runs_and_preserves_newest_first() {
    let (mut dom, _, turn) = session_dom();
    let call = insert(&mut dom, turn, ElementKind::Call, [(attr::TOOL, "task")], "");
    for (id, title, started) in [
        ("oak", "Oak first", 100),
        ("elm", "Elm", 200),
        ("oak", "Oak resumed", 300),
    ] {
        insert(&mut dom, call, ElementKind::Job, [
            (attr::KIND, Value::from("subagent")),
            (attr::ID, id.into()),
            (attr::TITLE, title.into()),
            (attr::STARTED, Value::Int(started)),
        ], "");
    }

    let titles: Vec<_> = latest_subagent_jobs(&dom)
        .into_iter()
        .map(|n| n.str_attr(attr::TITLE).unwrap())
        .collect();
    assert_eq!(titles, ["Oak resumed", "Elm"]);
}

#[test]
fn presence_and_waiting_order_keep_running_before_waiting_for_input() {
    let (mut dom, _, turn) = session_dom();
    let call = insert(&mut dom, turn, ElementKind::Call, [(attr::TOOL, "wait"), (attr::STATUS, "running")], "");
    for (id, title, access, status, waiting, started) in [
        ("blocked", "Blocked", "ask", "running", true, 300),
        ("running", "Running", "read-only", "running", false, 100),
        ("idle", "Idle", "read-only", "done", false, 50),
    ] {
        let mut attrs = vec![
            (attr::KIND, Value::from("subagent")),
            (attr::ID, id.into()),
            (attr::TITLE, title.into()),
            (attr::DELEGATED_ACCESS, access.into()),
            (attr::SESSION, format!("child-{id}").into()),
            (attr::STATUS, status.into()),
        ];
        if waiting {
            attrs.push((attr::WAITING_FOR_INPUT, true.into()));
        }
        attrs.push((attr::STARTED, Value::Int(started)));
        insert(&mut dom, call, ElementKind::Job, attrs, "");
    }

    for blocked_local in [true, false] {
        let snapshot = project_session_activity("parent", &dom, true, 1_000, |child| match child {
            "child-blocked" => (ChildSessionState::Busy, blocked_local),
            "child-running" => (ChildSessionState::Busy, true),
            "child-idle" => (ChildSessionState::Idle, true),
            _ => (ChildSessionState::Asleep, false),
        });

        assert!(snapshot.wait_blocked);
        let rows = |presence| snapshot.agents.iter()
            .filter(|a| a.presence == presence)
            .map(|a| (a.title.as_str(), a.can_detach))
            .collect::<Vec<_>>();
        assert_eq!(rows(AgentPresence::Live), [("Running", true), ("Blocked", blocked_local)]);
        assert!(snapshot.agents.iter().all(|a| a.presence != AgentPresence::Live || a.waiting_on));
        assert_eq!(rows(AgentPresence::Idle), [("Idle", true)]);
    }
}

#[test]
fn finished_agent_details_keep_reported_zeros_omit_live_activity_and_hide_native_transcript_path() {
    let (mut dom, _, turn) = session_dom();
    let path = "/private/native/child.jsonl";
    let snapshot = RunDetails {
        pending: Some(true),
        requests: Some(0),
        activity: Some(Activity::RunningTool),
        current_tool: Some(RunTool { name: "lookup".into(), ..Default::default() }),
        retry: Some(RunRetry { attempt: Some(1), ..Default::default() }),
        result: Some(RunResult { abort_reason: Some("Interrupted by user".into()), ..Default::default() }),
        ..Default::default()
    };
    let call = insert(&mut dom, turn, ElementKind::Call, [(attr::TOOL, "task")], "");
    insert(&mut dom, call, ElementKind::Job, [
        (attr::KIND, "subagent"),
        (attr::ID, "Oak"),
        (attr::TITLE, "Review"),
        (attr::STATUS, "done"),
    ], "");
    let child_node = insert(&mut dom, call, ElementKind::Job, [
        (attr::KIND, Value::from("subagent")),
        (attr::ID, "Oak.Elm".into()),
        (attr::STATUS, "cancelled".into()),
        (attr::CALL, call.into()),
        (native_attr::OMP_SESSION_FILE, path.into()),
        (attr::RUN_DETAILS, snapshot.encode().into()),
    ], "");
    insert(&mut dom, child_node, ElementKind::Usage, [
        (attr::INPUT_TOKENS, Value::Int(0)),
        (attr::TOTAL_TOKENS, 0_i64.into()),
        (attr::COST, 0.0.into()),
        (attr::DURATION_MS, 8_000_i64.into()),
    ], "");

    let projected = project_session_activity("parent", &dom, false, 10_000, |_| (ChildSessionState::Asleep, false));
    let item = projected.agents.iter().find(|a| a.id.as_deref() == Some("Oak.Elm")).unwrap();
    assert_eq!(item.status_label, "Stopped");
    assert_eq!(item.elapsed_ms, Some(8_000));
    assert!(item.has_transcript);
    assert!(item.child_session_id.is_none());

    let serialized = serde_json::to_string(item).unwrap();
    assert!(!serialized.contains(path));
    assert!(!serialized.contains("Pending"));
    assert!(!serialized.contains("Running lookup"));
    assert!(!serialized.contains("Current tool"));
    assert!(!serialized.contains("attempt 1"));
    assert!(!serialized.contains("Output tokens"));
    assert!(serialized.contains("Requests"));
    assert!(serialized.contains("Input tokens"));
    assert!(serialized.contains("$0"));
    assert!(serialized.contains("Oak.Elm"));
    assert!(serialized.contains("Parent agent"));
    assert!(serialized.contains("Review"));
}
