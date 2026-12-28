use omgui_session_view::session_activity::*;
use super::{NO_ATTRS, insert};
use omgui_core_api::{Dom, ElementKind, JobKind, Node, NodeId, Value, attr, schema::native_attr};
use omgui_journal::agent_run::{Activity, RunDetails, RunResult, RunRetry, RunTool};

fn session_dom() -> (Dom, NodeId, NodeId) {
    let (mut dom, root) = super::session_root("parent", "omp", "node", 0, 0);
    let turn = insert(&mut dom, root, ElementKind::Turn, NO_ATTRS, "");
    (dom, root, turn)
}

fn titles(jobs: Vec<&Node>) -> Vec<&str> {
    jobs.into_iter().map(|n| n.str_attr(attr::TITLE).unwrap()).collect()
}

fn subagent(id: &str, title: Option<&str>, started: Option<i64>) -> impl Iterator<Item = (&'static str, Value)> + use<> {
    [(attr::KIND, Value::from(JobKind::Subagent)), (attr::ID, id.into())].into_iter()
        .chain(title.map(|name| (attr::TITLE, name.into())))
        .chain(started.map(|at| (attr::STARTED, Value::Int(at))))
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
        let attrs = [(attr::KIND, Value::from("shell")), (attr::TITLE, title.into())]
            .into_iter().chain(started.map(|s| (attr::STARTED, Value::Int(s))));
        insert(&mut dom, root, ElementKind::Job, attrs, "");
    }
    assert_eq!(titles(recent_jobs(&dom, JobKind::Shell)), ["none", "d", "b", "c", "a"]);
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
        insert(&mut dom, call, ElementKind::Job, subagent(id, Some(title), Some(started)), "");
    }
    assert_eq!(titles(latest_subagent_jobs(&dom)), ["Oak resumed", "Elm"]);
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
        let attrs = subagent(id, Some(title), Some(started)).chain([
            (attr::DELEGATED_ACCESS, access.into()),
            (attr::SESSION, format!("child-{id}").into()),
            (attr::STATUS, status.into()),
        ]).chain(waiting.then_some((attr::WAITING_FOR_INPUT, true.into())));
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
    let parent = subagent("Oak", Some("Review"), None).chain([(attr::STATUS, "done".into())]);
    insert(&mut dom, call, ElementKind::Job, parent, "");
    let child = subagent("Oak.Elm", None, None).chain([
        (attr::STATUS, "cancelled".into()),
        (attr::CALL, call.into()),
        (native_attr::OMP_SESSION_FILE, path.into()),
        (attr::RUN_DETAILS, snapshot.encode().into()),
    ]);
    let child_node = insert(&mut dom, call, ElementKind::Job, child, "");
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
    for hidden in [path, "Pending", "Running lookup", "Current tool", "attempt 1", "Output tokens"] {
        assert!(!serialized.contains(hidden), "{hidden}");
    }
    for visible in ["Requests", "Input tokens", "$0", "Oak.Elm", "Parent agent", "Review"] {
        assert!(serialized.contains(visible), "{visible}");
    }
}

#[test]
fn shell_job_projection_uses_styled_output_and_plain_truncated_preview() {
    let (mut dom, _, turn) = session_dom();
    let plain = "x".repeat(250);
    let styled = format!("\x1b[32m{plain}\x1b[0m");
    insert(&mut dom, turn, ElementKind::Job, [
        (attr::KIND, Value::from(JobKind::Shell)),
        (attr::TITLE, "colored".into()),
        (attr::STATUS, "running".into()),
        (native_attr::OMP_STYLED_OUTPUT, styled.clone().into()),
    ], &plain);
    insert(&mut dom, turn, ElementKind::Job, [
        (attr::KIND, Value::from(JobKind::Shell)),
        (attr::TITLE, "plain".into()),
        (attr::STATUS, "done".into()),
    ], "hello");
    let snapshot = project_session_activity("parent", &dom, true, 1_000, |_| (ChildSessionState::Asleep, false));
    let by_title = |title| snapshot.jobs.iter().find(|job| job.title == title).unwrap();
    let colored = by_title("colored");
    assert_eq!(colored.output, styled);
    assert_eq!(colored.output_preview.as_deref(), Some(format!("{}…", "x".repeat(200)).as_str()));
    assert!(!colored.output_preview.as_deref().unwrap().contains('\x1b'));
    assert_eq!(by_title("plain").output, "hello");
    assert_eq!(by_title("plain").output_preview.as_deref(), Some("hello"));
}
