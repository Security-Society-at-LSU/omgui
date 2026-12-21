use omgui_bus::SessionWriter;
use omgui_harness_api::{Answer, LaunchReviewFile, Prompt, same_launch_review};
use omgui_core_api::{DecisionStatus, Draft, ElementKind, JobStatus, PatchSink, Value, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use omgui_util_api::time::now_ms;

use super::{AccessLevel, Operation, ParentJournal, Request, Runtime, Spawn, check_capacity, finish, launch_wait_reason, sessions, show_queued, working};
use super::admission::{self, Attempt, Entry};

pub(super) const REQUEST: &str = "loa-launch-review";
const ANSWERED: &str = "The launch review is already answered";
const TITLE: &str = "Repository startup files";

pub(super) struct Pending {
    pub spawn: Spawn,
    pub prompt: Prompt,
    pub decision: NodeId,
    pub approved: Option<bool>,
    pub graph: bool,
}

pub(super) fn raise(app: &Runtime, writer: &ParentJournal, harness: &str, files: &[LaunchReviewFile]) -> Result<NodeId, &'static str> {
    if app.writer(writer.id()).is_none() { return Err("parent_not_active"); }
    let label = app.target_label(harness).unwrap_or(harness);
    let seconds = app.handle.config().load_shared().ok()
        .and_then(|config| config.unattended.approval.as_ref().map(|default| default.timeout_secs)).unwrap_or(300);
    let timeout = i64::try_from(seconds.saturating_mul(1000)).unwrap_or(i64::MAX);
    let owner = writer.with_dom(|dom| super::child_decisions::open_turn(dom).or_else(|| dom.root().map(|root| root.id)))
        .ok_or("parent_not_active")?;
    let attrs = [
        (attr::KIND, Value::from(DecisionKind::Approval)),
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::REQUEST_ID, REQUEST.into()),
        (attr::HARNESS, harness.into()),
        (attr::TITLE, TITLE.into()),
        (attr::TIMEOUT_MS, timeout.into()),
        (attr::DEFAULT, Value::List(vec![answer::DENY.into()])),
        (attr::CREATED, now_ms().into()),
    ];
    writer.commit(Draft::insert(owner, ElementKind::Decision, attrs, body(label, files)))
        .map(|patch| patch.node).map_err(|_| "parent_journal_unavailable")
}

fn body(label: &str, files: &[LaunchReviewFile]) -> String {
    let mut body = format!("These repository files can configure hooks or servers for {label}. Review them before allowing this launch.");
    for file in files {
        body.push_str(&format!("\n\n`{}`\n\n```\n{}\n```", file.path.display(), file.content.trim_end_matches('\n')));
    }
    body
}

pub(super) fn answer_card(app: &mut Runtime, writer: &SessionWriter, id: &str, decision: NodeId, reply: &Answer) -> Result<(), &'static str> {
    let interop = &mut app.state.interop;
    let (child, pending) = interop.launches.iter_mut()
        .find(|(_, pending)| pending.spawn.parent == id && pending.decision == decision)
        .ok_or("The launch review is no longer waiting")?;
    if pending.approved.is_some() { return Err(ANSWERED); }
    let open = writer.with_dom(|dom| dom.get(decision).is_some_and(|node| node.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str())));
    if !open { return Err("The launch review is no longer waiting"); }
    Request::notify(&interop.send, child.clone(), Operation::LaunchReview(child.clone()))?;
    super::child_decisions::save_answer(writer, decision, reply)?;
    pending.approved = Some(matches!(reply.values.as_slice(), [value] if *value == answer::ALLOW_ONCE || *value == answer::ALLOW_SESSION));
    Ok(())
}

pub(crate) fn settle(app: &mut Runtime, id: &str) {
    let Some(pending) = app.state.interop.launches.get(id) else { return };
    if pending.approved != Some(true) { return fail_launch(app, id, "launch_review_declined"); }
    if let Some(reason) = launch_wait_reason(app) { show_queued(app, id, reason); }
    app.state.admission.push(Entry::Review(id.to_owned()));
    admission::drive(app)
}

pub(super) fn resume(app: &mut Runtime, id: &str) -> Result<Attempt, &'static str> {
    let Some(review) = app.state.interop.launches.get(id) else { return Ok(Attempt::Done) };
    let graph = review.graph;
    if app.state.interop.starting.is_some() || graph && app.state.interop.extensions.paused(id) {
        return Ok(Attempt::Retry);
    }
    app.state.admission.session_room()?;
    let pending = &review.spawn;
    let child = app.state.interop.live.get(&pending.config.session_id).filter(|child| child.parent.id() == pending.parent).ok_or("parent_not_active")?;
    let config = app.handle.config().load_shared().map_err(|_| "interop_disabled")?;
    let policy = &config.interop;
    let harness = pending.adapter.harness();
    if !policy.target(harness) || graph && !policy.inject("omp") { return Err("target_disabled"); }
    if let Some((owner, _)) = &child.extension
        && (!app.state.interop.extensions.enabled(owner) || !policy.inject(harness)) {
        return Err("extension_disabled");
    }
    if !app.target_adapter(harness).is_ok_and(|adapter| std::sync::Arc::ptr_eq(&adapter, &pending.adapter)) {
        return Err("target_unavailable");
    }
    let access = child.parent_access(app, &config, graph, AccessLevel::ReadOnly)?;
    if pending.config.delegated_access.is_some_and(|grant| grant > access || pending.adapter.delegation_support().effective(grant) > access) {
        return Err("access_escalation_denied");
    }
    super::check_launch_enabled(policy, graph)?;
    check_capacity(app, &pending.parent, &pending.config.session_id, policy, graph)?;
    if pending.checkout.is_none() && !pending.adapter.launch_review(&pending.config.cwd)
        .is_ok_and(|files| same_launch_review(&files, &pending.files))
    {
        return Err("launch_review_changed");
    }
    let pending = app.state.interop.launches.remove(id).unwrap();
    app.state.interop.live[id].status.send_replace(working(id));
    sessions::spawn(app, pending.spawn, pending.prompt);
    Ok(Attempt::Launched)
}

pub(super) fn fail_launch(app: &mut Runtime, id: &str, code: &str) {
    finish(app, id, JobStatus::Error, code.into());
    crate::extensions::hooks(app, id, "sendFailed", serde_json::Value::Null);
}

pub(super) fn cancel(app: &mut Runtime, parent: &str, id: &str, writer: Option<&SessionWriter>) -> bool {
    if !app.state.interop.launches.get(id).is_some_and(|pending| pending.spawn.parent == parent) { return false; }
    let Some(pending) = app.state.interop.launches.remove(id) else { return false };
    let live = if writer.is_none() { app.writer(parent) } else { None };
    if pending.approved.is_none() && let Some(writer) = writer.or(live.as_deref()) {
        let _ = writer.commit(Draft::set(pending.decision, attr::STATUS, DecisionStatus::Cancelled));
    }
    true
}
