use super::*;
use crate::run::{FaultKind, NodeState, RunStatus};

#[test]
fn deny_does_not_run_and_approval_is_bound_to_one_invocation() {
    let (_dir, app) = Fixture::opened();
    app.graph(&single("['missing-test-executable']"));
    assert_eq!(app.latest().nodes[0].state, NodeState::Held);
    let read = app.reviews();
    assert!(app.review(&read, true, false).is_err());
    app.review(&read, false, true).unwrap();
    assert_eq!(app.latest().nodes[0].outcome.as_deref(),Some("denied"));
    app.graph(&single("['changed-test-executable']"));
    assert!(app.review(&read, true, true).is_err());
    assert!(app.host.borrow().invocations.is_empty());
}

#[cfg(unix)]
#[test]
fn approval_rechecks_cwd_and_exact_argument_boundaries_before_host_execution() {
    let (dir, app) = Fixture::temporary();
    let [cwd, _, second] = linked_workdirs(&app, dir.path());
    app.open();
    app.graph(&single("['/bin/sh','-c','true','; touch escaped']"));
    let old = app.reviews();
    let current = app.redirect_review(&old, &cwd, &second);
    app.review(&current,true,true).unwrap();
    assert!(app.review(&current,true,true).is_err());
    assert_eq!(app.admit(false),"retry");
    assert!(app.host.borrow().invocations.is_empty());
    assert_eq!(app.admit(true),"launched");
    assert_eq!(app.host.borrow().invocations.len(),1);
    app.hook("process",json!({"request":"approval-1","result":{"code":0,"fault":false,"stdout":"proof","stderr":""}})).unwrap();
    assert_eq!(app.reviews()["programs"][0]["outcome"],"pass");
    app.graph(&single("['/bin/sh','-c','true ; touch escaped']"));
    assert_eq!(app.latest().nodes[0].state,NodeState::Held);
    assert!(app.review(&current,true,true).is_err());
}

#[test]
fn deferred_program_that_cannot_start_holds_its_run() {
    for (case, review, missing_directory, detail) in [
        ("permission downgrade", true, false, "missing-jam-program"),
        ("missing executable", false, false, "missing-jam-program"),
        ("missing working directory", false, true, "no working directory"),
    ] {
        let (_dir, app) = Fixture::with_permissions("full");
        app.graph(&single("['./missing-jam-program']"));
        if review { app.boards().set_permissions(ROOT, "ask").unwrap(); }
        assert_eq!(app.admit(false), "retry", "{case}");
        let queued = app.latest();
        assert_eq!(queued.nodes[0].waiting.as_deref(), Some("host capacity"), "{case}");
        assert!(queued.incidents.is_empty(), "{case}");
        if review {
            app.admit(true);
            assert_eq!(app.latest().nodes[0].state, NodeState::Held, "{case}");
            app.review(&app.reviews(), true, true).unwrap();
        }
        if missing_directory { app.host.borrow_mut().cwd.clear(); }
        app.admit(true);
        let run = app.latest();
        assert_eq!(run.status, RunStatus::Running, "{case}");
        assert_eq!(run.nodes[0].state, NodeState::Faulted, "{case}");
        assert!(run.nodes[0].waiting.is_none(), "{case}");
        assert_eq!(run.incidents[0].kind, FaultKind::ProgramDidNotStart, "{case}");
        assert!(run.incidents[0].detail.contains(detail), "{case}: {}", run.incidents[0].detail);
        assert!(run.incidents[0].resolution.is_none(), "{case}");
        assert!(app.host.borrow().invocations.is_empty(), "{case}");
    }
}

#[cfg(unix)]
#[test]
fn cancel_revokes_a_live_program_and_ignores_late_completion() {
    let (_dir, app) = Fixture::with_permissions("full");
    app.graph(&single("['/bin/sh','-c','sleep 100']"));
    app.admit(true);
    let run = app.latest().id;
    app.update("lead",actions::JamAction::Cancel { run }).unwrap();
    assert_eq!(app.host.borrow().closed,["approval-1"]);
    app.hook("process",json!({"request":"approval-1","result":{"code":0,"stdout":"ok","stderr":"","fault":false}})).unwrap();
    assert_eq!(app.latest().status, RunStatus::Cancelled);
}
