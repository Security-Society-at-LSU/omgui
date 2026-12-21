use std::collections::HashMap;
use std::path::PathBuf;
use omgui_ext_api::{HostCall, Invocation, ProcessResult};
use serde_json::{Value, json};
use crate::board::{CONTENT_MAX, TITLE_MAX};
use crate::run::{Action, Exec, FaultKind, NodeState, PendingExec, ResolvedInvocation, Run, RunStatus, Status};
use crate::USER;
use super::runner::{self, Key};
use super::{Runtime, runtime::Attempt};

#[derive(Default)]
pub(super) struct Programs {
    running: HashMap<(Key, String), Running>,
}

struct Running {
    request: String,
    main: String,
    status: Option<Status>,
}

pub(super) fn event(app: &mut Runtime, mut data: Value) {
    let Some(request) = data["request"].as_str() else { return; };
    let programs = &mut app.state.exec.running;
    if data["result"].is_null() {
        if let Some(running) = programs.values_mut().find(|r| r.request == request)
            && let Some(status) = data["line"].as_str().and_then(Status::parse)
        {
            running.status = Some(status);
            let _ = app.call(HostCall::Changed { path: "runs".into() });
        }
        return;
    }
    let Some(((key, path), entry)) = programs.extract_if(|_, r| r.request == request).next() else { return };
    let result = serde_json::from_value(data["result"].take()).unwrap_or_else(|e| ProcessResult::fault(e.to_string()));
    complete(app, &key, &path, entry.main, result)
}

fn complete(app: &mut Runtime, key: &Key, path: &str, main: String, result: ProcessResult) {
    finish(app, key, path, main, |run| {
        let ProcessResult { code, stdout, stderr, fault } = result;
        if fault {
            let detail = if stderr.is_empty() { &stdout } else { &stderr };
            let start = detail.ceil_char_boundary(detail.len().saturating_sub(2 * 1024));
            run.fault(path, FaultKind::ProgramDidNotStart, &detail[start..])
        } else {
            run.exited_with_stderr(path, code, &stdout, &stderr)
        }
    })
}

pub(super) fn review(app: &mut Runtime, key: &Key, path: &str, yes: bool, token: &str) -> Result<(), String> {
    let stale = "This program has changed or is no longer awaiting review.";
    let root = &key.0;
    let run = runner::run(app, key).ok_or(stale)?;
    let node = run.nodes.iter().find(|node| node.path == path && node.state == NodeState::Held).ok_or(stale)?;
    if super::snapshot::review_token(root, run, node).as_deref() != Some(token) { return Err(stale.into()); }
    let Some(exec) = run.held_exec(path) else { return Ok(()) };
    if !yes {
        let main = exec.main.clone();
        finish(app, key, path, main, |run| run.denied(path));
        return Ok(());
    }
    let pending = run.nodes.iter().find(|node| node.path == path).and_then(|node| node.pending.as_ref());
    let invocation = match resolve(app, root, exec, pending) {
        Ok(invocation) => invocation,
        Err(error) => {
            app.notify(format!("Can't approve jam program: {error}"));
            return Ok(());
        }
    };
    let pending_key = pending.and_then(PendingExec::reviewed_key);
    if pending_key != Some(invocation.approval_key()) {
        hold(app, key, path, &invocation);
        return Ok(());
    }
    if node.pending.as_ref().and_then(PendingExec::reviewed_key) != pending_key { return Ok(()); }
    let result = app.services.boards.approve_command(root, invocation.approval_key());
    if app.report("Can't approve jam program", result.map_err(|error| error.message)).is_none() { return Ok(()); }
    let mut released = None;
    runner::advance(app, key, |run| {
        run.program_approved(path, USER);
        released = run.release_program(path).map(|exec| exec.path.clone());
        Vec::new()
    });
    if let Some(path) = released { app.queue(key, path, true); }
    runner::drive(app);
    Ok(())
}

pub(super) fn start(app: &mut Runtime, key: &Key, exec: &Exec) {
    let id = program_id(&key.1, &exec.path);
    let enrolled = app.services.boards.join(&key.0, &id, &exec.label).map_err(|e| e.message)
        .and_then(|_| runner::link_member(app, key, &exec.path, &exec.main, exec.channel.as_deref(), id));
    app.report("Can't enroll jam program", enrolled);
    match authorized(app, key, exec) {
        Ok(Authorization::Approved(..)) => app.queue(key, exec.path.clone(), true),
        Ok(Authorization::Pending(invocation)) => hold(app, key, &exec.path, &invocation),
        Err(error) => complete(app, key, &exec.path, exec.main.clone(), ProcessResult::fault(error)),
    }
}

enum Authorization { Approved(ResolvedInvocation, &'static str), Pending(ResolvedInvocation) }

fn authorized(app: &Runtime, key: &Key, exec: &Exec) -> Result<Authorization, String> {
    let node = runner::run(app, key).and_then(|run| run.nodes.iter().find(|node| node.path == exec.path));
    let previous = node.and_then(|node| node.pending.as_ref().or(node.invocation.as_ref()));
    let invocation = resolve(app, &key.0, exec, previous)?;
    let board = app.services.boards.load(&key.0);
    let full = board.as_ref().is_ok_and(|board| board.permissions.as_deref() == Some("full"));
    let changed = previous.is_some_and(|previous| previous.reviewed_key() != Some(invocation.approval_key()));
    let trusted = full || (!changed && board.is_ok_and(|board| board.approved.iter().any(|key| key == invocation.approval_key())));
    if !trusted { return Ok(Authorization::Pending(invocation)); }
    Ok(Authorization::Approved(invocation, if full { "jam mode" } else { USER }))
}

pub(super) fn launch_queued(app: &mut Runtime, key: &Key, path: &mut String, room: bool) -> Attempt {
    let Some(run) = runner::run(app, key) else { return Attempt::Done; };
    let Some(exec) = run.running_exec(path) else { return Attempt::Done; };
    if run.status == RunStatus::Paused { return Attempt::Retry; }
    match authorized(app, key, exec) {
        Ok(_) if !room => {
            runner::wait_for_host_capacity(app, key, path);
            Attempt::Retry
        }
        Ok(Authorization::Approved(command, by)) => {
            let main = exec.main.clone();
            let invocation = command.executable().map(|executable| Invocation {
                executable: executable.into(), args: command.args().to_vec(), raw_arg: command.raw_arg().map(str::to_owned),
                cwd: command.cwd().into(), label: exec.label.clone(), env: exec.env.to_vec(), timeout_ms: exec.timeout_ms,
            }).ok_or_else(|| format!("Could not find executable for {}", command.display_command()));
            runner::advance(app, key, |run| {
                run.program_dispatched(path, &command);
                run.program_approved(path, by);
                Vec::new()
            });
            let result = invocation.and_then(|invocation| spawn(app, &key.0, invocation));
            match result {
                Ok(request) => {
                    app.state.exec.running.insert((key.clone(), std::mem::take(path)), Running { request, main, status: None });
                }
                Err(error) => complete(app, key, path, main, ProcessResult::fault(error)),
            }
            Attempt::Launched
        }
        Ok(Authorization::Pending(invocation)) => {
            hold(app, key, path, &invocation);
            Attempt::Done
        }
        Err(error) => {
            let main = exec.main.clone();
            complete(app, key, path, main, ProcessResult::fault(error));
            Attempt::Done
        }
    }
}

fn resolve(app: &Runtime, root: &str, exec: &Exec, previous: Option<&PendingExec>) -> Result<ResolvedInvocation, String> {
    let cwd = runner::root_cwd(app, root).or_else(|error| previous.map(|exec| PathBuf::from(&exec.cwd)).ok_or(error))?;
    Ok(exec.resolve(&cwd))
}

fn hold(app: &mut Runtime, key: &Key, path: &str, invocation: &ResolvedInvocation) {
    runner::advance(app, key, |run| {
        run.hold(path, invocation);
        Vec::new()
    });
    app.notify(format!("Jam program {path} needs approval. Open the Jam tile to review its command."));
}

fn spawn(app: &Runtime, root: &str, invocation: Invocation) -> Result<String, String> {
    let invocation = json!(invocation);
    let approval = app.call(HostCall::Approval { session: root.into(), action: invocation.clone() })?;
    let review = approval["review"].as_str().ok_or("approval required")?.to_owned();
    let result = app.call(HostCall::Exec { session: root.into(), invocation, review })?;
    result["request"].as_str().map(str::to_owned).ok_or_else(|| "missing execution request".into())
}

pub(super) fn kill(app: &mut Runtime, key: &Key, path: String) {
    let Some(((_, path), entry)) = app.state.exec.running.remove_entry(&(key.clone(), path)) else { return };
    app.report("Cancel Jam program", app.call(HostCall::Cancel { request: entry.request }));
    post(app, key, &path, &entry.main, "cancelled", "Program stopped.");
}

fn finish(app: &mut Runtime, key: &Key, path: &str, main: String, step: impl FnOnce(&mut Run) -> Vec<Action>) {
    let mut report = None;
    runner::advance(app, key, |run| {
        let actions = step(run);
        report = run.nodes.iter().find(|node| node.path == path && matches!(node.state, NodeState::Done | NodeState::Failed))
            .map(|node| (node.outcome.clone(), node.summary.clone()));
        actions
    });
    if let Some((outcome, summary)) = report {
        post(app, key, path, &main, outcome.as_deref().unwrap_or("failed"), summary.as_deref().unwrap_or_default());
    }
    runner::drive(app);
}

fn program_id(run: &str, path: &str) -> String { format!("program:{run}:{path}") }

fn post(app: &mut Runtime, key: &Key, path: &str, main: &str, outcome: &str, summary: &str) {
    let (root, run) = key;
    let id = program_id(run, path);
    let boards = &app.services.boards;
    let mut title = format!("{path}: {outcome}").replace(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'], " ");
    if let Some((end, _)) = title.char_indices().nth(TITLE_MAX) { title.truncate(end); }
    let result = boards.post(root, &id, Some(main), &title, &summary[..summary.floor_char_boundary(CONTENT_MAX.min(summary.len()))]);
    app.report("Can't post jam program result", result.map_err(|error| error.message));
}

pub(super) fn status(app: &Runtime, session: &str) -> Value {
    let active = app.state.exec.running.iter().filter_map(|(((root, run), path), program)| {
        if root != session { return None; }
        let status = program.status.as_ref()?;
        Some(json!({"run":run,"path":path,"text":status.text,"progress":status.progress}))
    });
    Value::Array(active.collect())
}
