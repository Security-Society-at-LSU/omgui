use super::*;
use crate::tests::fixture::{self, Feed, History, Plan, journal, through};

mod handoff;

async fn workspace_endpoint(config: &mut SessionConfig) -> (DropGuard, omgui_mcp::CancellationToken) {
    let stop = omgui_mcp::CancellationToken::new();
    let server = omgui_mcp::ToolServer::new(Vec::new(), "workspace");
    let host = omgui_mcp::HttpHost::start_cancellable(vec![("mcp".into(), server)], stop.clone()).await.unwrap();
    let token = host.token(omgui_tools_api::CallCtx { session_id: config.session_id.clone(), ..Default::default() });
    config.mcp_servers.push(host.spec("workspace", "mcp", &token));
    (host.into_guard(), stop)
}

#[tokio::test]
async fn workspace_endpoint_follows_only_the_admitted_launch_across_plan_swaps() {
    let plan = Plan::new(34, "workspace-tools");
    let mut config = plan.config(None);
    let (host, original) = workspace_endpoint(&mut config).await;
    let spec = config.mcp_servers[0].clone();
    let binding = plan.app.start_with_tools("scripted", config, Some(host)).await.unwrap();
    let mut config = plan.config(None);
    let (host, duplicate) = workspace_endpoint(&mut config).await;
    let resumed = plan.app.resume_with_tools(plan.id, config, Some(host)).await.unwrap();
    assert!(Arc::ptr_eq(&binding, &resumed));
    assert!(duplicate.is_cancelled());
    assert!(!original.is_cancelled());
    let mut config = plan.config(None);
    let (host, rejected) = workspace_endpoint(&mut config).await;
    assert!(plan.app.start_with_tools("scripted", config, Some(host)).await.is_err());
    assert!(rejected.is_cancelled());
    assert!(!original.is_cancelled());
    plan.app.set_mode(plan.id, SessionMode::Plan).await.unwrap();
    assert!(plan.adapter.seen().configs.last().unwrap().mcp_servers.is_empty());
    plan.app.set_mode(plan.id, SessionMode::Normal).await.unwrap();
    assert!(plan.adapter.seen().configs.last().unwrap().mcp_servers.contains(&spec));
    assert!(!original.is_cancelled());
    let active = plan.app.binding(plan.id).unwrap();
    plan.app.retire(plan.id, &active).unwrap().await.unwrap();
    assert!(original.is_cancelled());
    let mut config = plan.config(None);
    let (host, replacement) = workspace_endpoint(&mut config).await;
    plan.app.resume_with_tools(plan.id, config, Some(host)).await.unwrap();
    assert!(!replacement.is_cancelled());
    plan.app.shutdown().await.unwrap();
    assert!(replacement.is_cancelled());
}

#[tokio::test]
async fn deleting_a_session_revokes_its_workspace_endpoint_before_waiting_for_the_lane() {
    let plan = Plan::new(35, "deleting-workspace-tools");
    let mut config = plan.config(None);
    let (host, stop) = workspace_endpoint(&mut config).await;
    plan.app.start_with_tools("scripted", config, Some(host)).await.unwrap();
    let slot = plan.app.slot(plan.id).unwrap();
    let hold = slot.lane.read().await;
    let close = plan.app.request_close(plan.id).unwrap().finish(true, false);
    tokio::pin!(close);
    assert!(futures::poll!(&mut close).is_pending());
    assert!(stop.is_cancelled());
    drop(hold);
    close.await.unwrap();
    plan.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_workspace_launch_releases_its_endpoint_without_a_close_event() {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let adapter = omgui_harness::testing::ScriptedAdapter::new("scripted").with_start_gate(gate);
    let (dir, app, adapter) = fixture::scripted(36, adapter);
    let mut config = fixture::plan_config(&dir, "cancelled", None);
    let (host, stop) = workspace_endpoint(&mut config).await;
    let mut launch = Box::pin(app.start_with_tools("scripted", config, Some(host)));
    tokio::select! {
        _ = &mut launch => panic!("the start gate is closed"),
        _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("the adapter did not reach its start gate"),
        () = async {
            while adapter.seen().starting.is_empty() { tokio::task::yield_now().await; }
        } => {}
    }
    assert!(!stop.is_cancelled());
    drop(launch);
    assert!(stop.is_cancelled());
    app.shutdown().await.unwrap();
}

impl History {
    async fn card(&self, feed: &mut Feed) -> (NodeId, String) {
        fixture::observe(feed, || self.writer.with_dom(|dom| {
            dom.iter().find(|n| n.is_waiting_decision()).map(|n| (n.id, n.text.clone()))
        })).await
    }

    async fn after(&self, feed: &mut Feed) {
        let boundary = self.writer.seq();
        journal(feed, |seq| seq > boundary).await;
    }

    fn has_waiting(&self) -> bool {
        self.writer.with_dom(|dom| dom.iter().any(Node::is_waiting_decision))
    }
}

type Answers = tokio::sync::OwnedMutexGuard<()>;

impl Plan {
    fn answers(&self, running: &Arc<dyn HarnessSession>) -> Arc<AsyncMutex<()>> {
        answer_lock(&self.app.slot(self.id).unwrap(), running).unwrap()
    }

    async fn rebind_locked(&self, running: &Arc<dyn HarnessSession>, guard: Answers, log: &History, on_release: impl FnOnce()) -> Answers {
        let retiring = self.app.retire(self.id, running).unwrap();
        drop(guard);
        on_release();
        retiring.await.unwrap();
        let replacement = self.app.resume(self.id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
        assert!(Arc::ptr_eq(&log.writer, &self.app.library().live(self.id).unwrap().writer));
        self.answers(&replacement).lock_owned().await
    }

    async fn approve_and_shutdown(&self, card: NodeId, text: &str) {
        self.app.answer(self.id, card, fixture::decide(answer::APPROVE)).await.unwrap();
        self.assert_executed(text);
        self.app.shutdown().await.unwrap();
    }

    async fn check_only_and_shutdown(&self, expected: &str) {
        let dom = self.app.snapshot(self.id).unwrap();
        self.approve_and_shutdown(fixture::only_card(&dom, expected), expected).await;
    }
}

async fn pass_answers(first: Answers, before_release: impl FnOnce()) -> Answers {
    let mut next = Box::pin(Answers::mutex(&first).clone().lock_owned());
    assert!(futures::poll!(&mut next).is_pending());
    before_release();
    drop(first);
    assert!(futures::poll!(&mut next).is_pending(), "observer must be first in the FIFO");
    next.await
}

#[tokio::test]
async fn restored_head_cannot_lend_its_interval_to_a_new_successor() {
    let (plan, log, _feed, _running) = Plan::started(17, "restored").await;
    let reviews = plan.app.library().live(plan.id).unwrap().reviews;
    let (a, message) = log.entry(TurnStatus::Done, "A");
    log.edit(message, "");
    log.status(a, TurnStatus::Cancelled);
    let (b, _) = log.propose(TurnStatus::Running, "B");
    log.entry(TurnStatus::Done, "C");
    log.status(a, TurnStatus::Done);
    let wait = || log.writer.with_dom(|dom| reviews.opportunity(dom, dom.seq()).unwrap());
    let dispatch = |wait| log.writer.with_dom(|dom| reviews.after_wait(dom, wait).map(|(_, text)| text.to_owned()));
    assert_eq!(dispatch(wait()), None);
    let continuous = wait();
    log.edit(message, "A2");
    let reattached = wait();
    log.commit(Draft::remove(b));
    log.edit(message, "");
    assert_eq!(dispatch(continuous), None);
    assert_eq!(dispatch(reattached), None);
    let fresh = wait();
    log.edit(message, "A3");
    assert_eq!(dispatch(fresh).as_deref(), Some("A3"));
    plan.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pre_step_edits_publish_without_waiting_for_an_answer_and_only_the_new_plan_wins() {
    for remove_oldest in [false, true] {
        let plan = Plan::new(1, "history");
        let (log, mut feed, _running) = plan.start(None).await;
        let (filler, noise) = log.entry(TurnStatus::Cancelled, "");
        let (_, a) = log.entry(TurnStatus::Done, "A");
        plan.app.set_mode(plan.id, SessionMode::Plan).await.unwrap();
        if remove_oldest {
            let step = log.writer.with_dom(plan::open_step).unwrap();
            log.revise();
            log.turn(TurnStatus::Cancelled);
            plan.rebind(&plan.app.binding(plan.id).unwrap(), SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await;
            log.edit(a, "before removal");
            log.commit(Draft::remove(step));
        }
        through(&mut feed, log.writer.seq()).await;
        let guard = plan.answers(&plan.app.binding(plan.id).unwrap()).lock_owned().await;
        for (before, edits) in [(0, 256), (4096, 256), (4096, 4096)] {
            log.flood(filler, TurnStatus::Cancelled, before);
            log.alternate(a, edits, (before > 0).then_some(noise));
            through(&mut feed, log.writer.seq()).await;
        }
        drop(guard);
        log.entry(TurnStatus::Done, "B");
        log.card(&mut feed).await;
        log.writer.with_dom(|dom| fixture::only_card(dom, "B"));
        plan.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn waiting_card_does_not_retain_obsolete_alternating_edits() {
    for should_rebind in [false, true] {
        let plan = Plan::new(2, "obsolete");
        let (log, mut feed, _running) = plan.start(None).await;
        plan.app.set_mode(plan.id, SessionMode::Plan).await.unwrap();
        let (_, first) = log.entry(TurnStatus::Done, "first");
        let (_, second) = log.entry(TurnStatus::Done, "second");
        fixture::observe(&mut feed, || {
            let dom = plan.app.snapshot(plan.id).unwrap();
            dom.iter().any(|node| plan::is_app_plan(&dom, node.id)).then_some(())
        }).await;
        if should_rebind {
            log.turn(TurnStatus::Cancelled);
            plan.rebind(&plan.app.binding(plan.id).unwrap(), SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await;
        }
        let order = plan.app.library().live(plan.id).unwrap().reviews;
        let (_, mut projected) = log.writer.watch(|_| ((), order), Change::project, Revision::apply);
        let guard = plan.answers(&plan.app.binding(plan.id).unwrap()).lock_owned().await;
        for n in 0..if should_rebind { 1 } else { 8192 } {
            log.edit(if n % 2 == 0 { first } else { second }, if n % 4 < 2 { "x" } else { "y" });
        }
        let batch = projected.recv().await.unwrap();
        assert!(batch.reviews.is_empty());
        log.drain(&mut feed).await;
        drop(guard);
        let dom = plan.app.snapshot(plan.id).unwrap();
        assert_eq!(dom.iter().filter(|node| node.is_waiting_decision() && plan::is_app_plan(&dom, node.id)).count(), 1);
        plan.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn seeded_plan_drains_one_turn_not_the_edit_history_or_unrelated_appends() {
    for unrelated in [false, true] {
        let plan = Plan::new(3, "seeded");
        let (log, running, _) = plan.seed(None).await;
        let reviews = plan.app.library().live(plan.id).unwrap().reviews;
        let (filler, noise) = log.entry(TurnStatus::Cancelled, "");
        let (_, text) = log.entry(TurnStatus::Done, "A");
        let mut feed = plan.app.subscribe();
        plan.bind(running);
        let (_, mut projected) = log.writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
        for n in 0..12288 {
            if n == 4096 { log.status(filler, TurnStatus::Cancelled); }
            log.commit(if unrelated && n >= 4096 { Draft::append(noise, "z") }
                else { Draft::set_text(text, if n % 2 == 0 { "x" } else { "y" }) });
        }
        assert!(reviews.has_candidates());
        let batch = projected.recv().await.unwrap();
        assert!(matches!(batch.reviews.as_slice(), [Review::Plan(_)]));
        log.after(&mut feed).await;
        let snapshot = plan.app.snapshot(plan.id).unwrap();
        let card = fixture::only_card(&snapshot, "y");
        assert!(!reviews.has_candidates());
        plan.approve_and_shutdown(card, "y").await;
    }
}

#[tokio::test]
async fn answer_lock_handoff_rechecks_the_earlier_plan_before_the_competitor() {
    let schedules = ["continuous", "drained", "unpolled", "parked", "withdraw", "return", "expose"];
    let cuts = [0, 4095, 4096].into_iter().flat_map(|n| [(n, true), (n, false)]);
    for (schedule, (fillers, restore)) in schedules.into_iter().flat_map(|s| cuts.clone().map(move |cut| (s, cut))) {
        let (plan, log, mut feed, running) = Plan::started(4, "handoff").await;
        let propose = |text| log.propose(TurnStatus::Done, text).1;
        let filler = log.turn(TurnStatus::Cancelled);
        let answers = plan.answers(&running);
        let initial = answers.clone().lock_owned().await;
        log.flood(filler, TurnStatus::Cancelled, fillers);
        let prior = matches!(schedule, "withdraw" | "return").then(|| {
            let (turn, text) = log.propose(TurnStatus::Done, "prior");
            log.edit(text, "");
            turn
        });
        if schedule == "return" {
            log.status(prior.unwrap(), TurnStatus::Cancelled);
            through(&mut feed, log.writer.seq()).await;
        }
        let a = propose("A1");
        log.edit(a, "A2");
        let newer = (schedule == "expose").then(|| log.revise());
        if matches!(schedule, "drained" | "withdraw" | "expose" | "return") {
            log.edit(a, "");
            if schedule != "return" {
                through(&mut feed, log.writer.seq()).await;
            }
            propose("B");
            if let Some(prior) = prior {
                let status = if schedule == "return" { TurnStatus::Done } else { TurnStatus::Cancelled };
                log.status(prior, status);
            }
            if let Some(step) = newer { log.commit(Draft::remove(step)); }
        } else {
            propose("B");
            log.edit(a, "");
        }
        let initial = if matches!(schedule, "unpolled" | "parked") {
            if schedule == "parked" { tokio::task::yield_now().await; }
            plan.rebind_locked(&running, initial, &log, || assert_eq!(answers.try_lock().is_err(), schedule == "parked")).await
        } else { initial };
        tokio::task::yield_now().await;
        let second = tokio::time::timeout(Duration::from_secs(2), pass_answers(initial, || {})).await.unwrap();
        assert!(!log.has_waiting(), "premature card: {schedule} {fillers}");
        if restore { log.edit(a, "A3"); }
        drop(second);
        let (card, _) = log.card(&mut feed).await;
        let expected = if restore { "A3" } else { "B" };
        assert_eq!(plan.app.snapshot(plan.id).unwrap().get(card).unwrap().text, expected, "{schedule} {fillers}");
        plan.approve_and_shutdown(card, expected).await;
    }
}

#[tokio::test]
async fn committed_plan_order_survives_step_changes_and_ignores_transient_readiness() {
    for schedule in ["drained", "paused", "late", "rebound"] {
        for history in ["reopen", "remove", "done first", "blank first"] {
            check_committed_plan(schedule, history).await;
        }
    }
}

async fn check_committed_plan(schedule: &str, history: &str) {
    let plan = Plan::new(5, "committed");
    let (log, running, step) = plan.seed(Some(SessionMode::Plan)).await;
    let mut feed = plan.app.subscribe();
    if schedule != "late" { plan.bind(Arc::clone(&running)); }
    let split = matches!(history, "reopen" | "remove");
    let change = if split {
        if history == "reopen" { log.commit(Draft::set(step, attr::STATE, "done")); }
        let (b, _) = log.entry(TurnStatus::Running, "B");
        let newer = log.revise();
        log.status(b, TurnStatus::Done);
        newer
    } else {
        let (a, text) = log.entry(TurnStatus::Running, "x");
        let mut batch = [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(text, "")];
        if history == "blank first" { batch.reverse(); }
        log.writer.commit_batch_if_revision(log.writer.seq(), batch).unwrap();
        text
    };
    if schedule == "drained" {
        through(&mut feed, log.writer.seq()).await;
    }
    if schedule == "rebound" { plan.app.retire(plan.id, &running).unwrap().await.unwrap(); }
    if split {
        if history == "reopen" { log.commit(Draft::set(step, attr::STATE, "in_progress")); }
        log.commit(Draft::remove(change));
    } else {
        log.entry(TurnStatus::Done, "B");
        log.edit(change, "A2");
    }
    if schedule == "late" { plan.bind(running); }
    if schedule == "rebound" { plan.app.resume(plan.id, SessionConfig { app_plan: true, ..plan.config(Some(SessionMode::Plan)) }).await.unwrap(); }
    let (card, _) = log.card(&mut feed).await;
    let snapshot = plan.app.snapshot(plan.id).unwrap();
    assert_eq!(snapshot.iter().filter(|n| n.is_waiting_decision()).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["B"], "{schedule} {history}");
    plan.approve_and_shutdown(card, "B").await;
}

#[tokio::test]
async fn unusable_plan_does_not_hold_up_journal_publication_on_attach() {
    for atomic in [true, false] {
        let plan = Plan::new(6, "empty");
        let (log, running, _) = plan.seed(None).await;
        let (a, text) = log.entry(TurnStatus::Running, "x");
        let changes = [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(text, "")];
        if atomic { log.writer.commit_batch_if_revision(log.writer.seq(), changes).unwrap(); }
        else { for draft in changes { log.commit(draft); } }
        let (_, noise) = log.entry(TurnStatus::Cancelled, "");
        let mut feed = plan.app.subscribe();
        plan.bind(running);
        let guard = plan.answers(&plan.app.binding(plan.id).unwrap()).lock_owned().await;
        let seq = log.commit(Draft::append(noise, "noise")).seq;
        through(&mut feed, seq).await;
        assert!(!log.has_waiting());
        drop(guard);
        plan.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn blank_predecessors_leave_one_executable_plan() {
    let (plan, log, mut feed, _running) = Plan::started(7, "prefix").await;
    through(&mut feed, log.writer.seq()).await;
    let messages = (0..64).map(|i| log.message(log.turn(TurnStatus::Done), format!("Plan {i}"))).collect::<Vec<_>>();
    for &message in &messages[..63] { log.edit(message, " "); }
    log.after(&mut feed).await;
    plan.check_only_and_shutdown("Plan 63").await;
}

#[tokio::test]
async fn cancelled_plans_stay_out_of_step_replay_but_recover_their_order_when_done() {
    let (plan, log, mut feed, _running) = Plan::started(8, "withdrawn").await;
    let reviews = plan.app.library().live(plan.id).unwrap().reviews;
    let newer = log.revise();
    let propose = |text| log.propose(TurnStatus::Done, text).0;
    let mut first = None;
    for _ in 0..64 {
        let node = propose("A");
        first.get_or_insert(node);
        log.status(node, TurnStatus::Cancelled);
    }
    through(&mut feed, log.writer.seq()).await;
    let (_, mut projected) = log.writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
    for i in 0..64 {
        let empty = log.turn(TurnStatus::Running);
        log.status(empty, TurnStatus::Done);
        log.status(empty, TurnStatus::Cancelled);
        log.commit(Draft::set(newer, attr::STATE, if i % 2 == 0 { "done" } else { "in_progress" }));
    }
    let batch = projected.recv().await.unwrap();
    through(&mut feed, log.writer.seq()).await;
    assert_eq!(batch.reviews.iter().filter(|review| matches!(review, Review::Plan(_))).count(), 0);
    assert!(!reviews.has_candidates());
    propose("B");
    log.status(first.unwrap(), TurnStatus::Done);
    log.card(&mut feed).await;
    plan.check_only_and_shutdown("A").await;
}

#[tokio::test]
async fn blank_tail_on_late_attach_uses_the_surviving_assistant_message() {
    let plan = Plan::new(9, "siblings");
    let (log, running, _) = plan.seed(None).await;
    let (b, _) = log.entry(TurnStatus::Running, "B");
    let (a, _) = log.entry(TurnStatus::Running, "A-base");
    for _ in 0..4096 { log.message(a, ""); }
    let draft = log.message(a, "draft");
    log.writer.commit_batch_if_revision(log.writer.seq(), [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(draft, "")]).unwrap();
    log.status(b, TurnStatus::Done);
    let mut feed = plan.app.subscribe();
    plan.bind(running);
    log.card(&mut feed).await;
    plan.check_only_and_shutdown("A-base").await;
}

#[tokio::test]
async fn parked_plan_rechecks_withdrawal_and_the_active_step_before_submitting() {
    for change in ["cancel", "advance", "restore", "restore after cancel"] {
        let (plan, log, mut feed, running) = Plan::started(10, "permission").await;
        let propose = |text| log.propose(TurnStatus::Running, text).0;
        let answers = plan.answers(&running);
        let guard = answers.lock().await;
        let a = propose("A");
        tokio::task::yield_now().await;
        let mut next = Box::pin(answers.lock());
        assert!(futures::poll!(&mut next).is_pending());
        let newer = (change != "cancel").then(|| log.revise());
        if matches!(change, "cancel" | "restore after cancel") {
            log.status(a, TurnStatus::Cancelled);
        }
        propose("B");
        propose("C");
        if let Some(step) = newer && change != "advance" { log.commit(Draft::remove(step)); }
        drop(guard);
        assert!(futures::poll!(&mut next).is_pending(), "observer must be first in the FIFO");
        drop(next);
        log.after(&mut feed).await;
        let expected = if change == "restore" { "A" } else { "B" };
        plan.check_only_and_shutdown(expected).await;
    }
}
