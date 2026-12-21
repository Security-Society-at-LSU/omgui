use super::*;
#[path = "../../tests/common/plan.rs"]
mod fixture;
use fixture::{Feed, History, journal, plan_config, scripted, seed, through};

mod handoff;

struct Started {
    id: &'static str,
    app: Application,
    feed: Feed,
    running: Arc<dyn HarnessSession>,
    writer: Arc<SessionWriter>,
    adapter: omgui_harness::testing::ScriptedAdapter,
    data: tempfile::TempDir,
}

async fn start(key: u8, id: &'static str, mode: Option<SessionMode>) -> Started {
    let (data, app, adapter) = scripted(key);
    let feed = app.subscribe();
    let running = app.start("scripted", plan_config(&data, id, mode)).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    Started { id, app, feed, running, writer, adapter, data }
}

async fn card(writer: &SessionWriter, feed: &mut Feed) -> (NodeId, String) {
    fixture::observe(feed, || writer.with_dom(|dom| {
        dom.iter().find(|n| waiting(n)).map(|n| (n.id, n.text.clone()))
    })).await
}

async fn resume_locked(app: &Application, id: &str, writer: &Arc<SessionWriter>) -> (Arc<AsyncMutex<()>>, tokio::sync::OwnedMutexGuard<()>) {
    let replacement = app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
    assert!(Arc::ptr_eq(writer, &app.library().live(id).unwrap().writer));
    let answers = answer_lock(&app.slot(id).unwrap(), &replacement).unwrap();
    let guard = answers.clone().lock_owned().await;
    (answers, guard)
}

async fn check_only_plan(app: &Application, id: &str, expected: &str) {
    let dom = app.snapshot(id).unwrap();
    approve_and_check(app, id, fixture::only_card(&dom, expected), expected).await;
}

#[tokio::test]
async fn restored_head_cannot_lend_its_interval_to_a_new_successor() {
    let id = "restored";
    let (data, app, _) = scripted(17);
    app.start("scripted", plan_config(&data, id, Some(SessionMode::Plan))).await.unwrap();
    let Live { writer, reviews, .. } = app.library().live(id).unwrap();
    let log = History::new(&writer);
    let (a, message) = log.entry(TurnStatus::Done, "A");
    log.edit(message, "");
    log.status(a, TurnStatus::Cancelled);
    let (b, _) = log.propose(TurnStatus::Running, "B");
    log.entry(TurnStatus::Done, "C");
    log.status(a, TurnStatus::Done);
    let wait = || writer.with_dom(|dom| reviews.opportunity(dom, dom.seq()).unwrap());
    let dispatch = |wait| writer.with_dom(|dom| reviews.after_wait(dom, wait).map(|(_, text)| text.to_owned()));
    assert_eq!(dispatch(wait()), None);
    let continuous = wait();
    log.edit(message, "A2");
    let reattached = wait();
    writer.commit(Draft::remove(b)).unwrap();
    log.edit(message, "");
    assert_eq!(dispatch(continuous), None);
    assert_eq!(dispatch(reattached), None);
    let fresh = wait();
    log.edit(message, "A3");
    assert_eq!(dispatch(fresh).as_deref(), Some("A3"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pre_step_edits_publish_without_waiting_for_an_answer_and_only_the_new_plan_wins() {
    for remove_oldest in [false, true] {
        check_pre_step_edits(remove_oldest).await;
    }
}

async fn check_pre_step_edits(remove_oldest: bool) {
    let started = start(1, "history", None).await;
    let Started { id, app, writer, mut feed, .. } = started;
    let log = History::new(&writer);
    let (filler, noise) = log.entry(TurnStatus::Cancelled, "");
    let (_, a) = log.entry(TurnStatus::Done, "A");
    app.set_mode(id, SessionMode::Plan).await.unwrap();
    if remove_oldest {
        let step = writer.with_dom(plan::open_step).unwrap();
        log.revise();
        log.turn(TurnStatus::Cancelled);
        app.retire(id, &app.binding(id).unwrap()).unwrap().await.unwrap();
        app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
        log.edit(a, "before removal");
        writer.commit(Draft::remove(step)).unwrap();
    }
    through(&mut feed, writer.seq()).await;
    let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
    let guard = answers.lock().await;
    for (before, edits) in [(0, 256), (4096, 256), (4096, 4096)] {
        log.flood(filler, TurnStatus::Cancelled, before);
        log.alternate(a, edits, (before > 0).then_some(noise));
        through(&mut feed, writer.seq()).await;
    }
    drop(guard);
    log.entry(TurnStatus::Done, "B");
    card(&writer, &mut feed).await;
    writer.with_dom(|dom| fixture::only_card(dom, "B"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn waiting_card_does_not_retain_obsolete_alternating_edits() {
    for rebind in [false, true] {
        check_waiting_card_edits(rebind).await;
    }
}

async fn check_waiting_card_edits(rebind: bool) {
    let id = "obsolete";
    let (data, app, _) = scripted(2);
    let mut feed = app.subscribe();
    app.start("scripted", plan_config(&data, id, None)).await.unwrap();
    app.set_mode(id, SessionMode::Plan).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let log = History::new(&writer);
    let (_, first) = log.entry(TurnStatus::Done, "first");
    let (_, second) = log.entry(TurnStatus::Done, "second");
    fixture::observe(&mut feed, || {
        let dom = app.snapshot(id).unwrap();
        dom.iter().any(|node| plan::is_app_plan(&dom, node.id)).then_some(())
    }).await;
    if rebind {
        log.turn(TurnStatus::Cancelled);
        app.retire(id, &app.binding(id).unwrap()).unwrap().await.unwrap();
        app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
    }
    let order = app.library().live(id).unwrap().reviews;
    let (_, mut projected) = writer.watch(|_| ((), order), Change::project, Revision::apply);
    let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
    let guard = answers.lock().await;
    for n in 0..if rebind { 1 } else { 8192 } {
        log.edit(if n % 2 == 0 { first } else { second }, if n % 4 < 2 { "x" } else { "y" });
    }
    let batch = projected.recv().await.unwrap();
    assert!(batch.reviews.is_empty());
    let boundary = writer.seq();
    journal(&mut feed, |seq| seq >= boundary).await;
    drop(guard);
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|node| node.is_waiting_decision() && plan::is_app_plan(&dom, node.id)).count(), 1);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn seeded_plan_drains_one_turn_not_the_edit_history_or_unrelated_appends() {
    for unrelated in [false, true] {
        let (data, app, adapter) = scripted(3);
        let id = "seeded";
        let config = SessionConfig { app_plan: true, ..plan_config(&data, id, None) };
        let (Live { writer, reviews, .. }, running, _) = seed(&app, &adapter, config).await;
        let log = History::new(&writer);
        let (filler, noise) = log.entry(TurnStatus::Cancelled, "");
        let (_, text) = log.entry(TurnStatus::Done, "A");
        let mut feed = app.subscribe();
        app.bind(id, running).unwrap();
        let (_, mut projected) = writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
        for n in 0..12288 {
            if n == 4096 { log.status(filler, TurnStatus::Cancelled); }
            writer.commit(if unrelated && n >= 4096 { Draft::append(noise, "z") }
                else { Draft::set_text(text, if n % 2 == 0 { "x" } else { "y" }) }).unwrap();
        }
        assert!(reviews.has_candidates());
        let batch = projected.recv().await.unwrap();
        assert!(matches!(batch.reviews.as_slice(), [Review::Plan(_)]));
        let boundary = writer.seq();
        journal(&mut feed, |seq| seq > boundary).await;
        let snapshot = app.snapshot(id).unwrap();
        let card = fixture::only_card(&snapshot, "y");
        assert!(!reviews.has_candidates());
        approve_and_check(&app, id, card, "y").await;
        app.shutdown().await.unwrap();
    }
}

async fn approve_and_check(app: &Application, id: &str, card: NodeId, text: &str) {
    app.answer(id, card, fixture::decide(answer::APPROVE)).await.unwrap();
    fixture::assert_executed(app, id, text);
}

#[tokio::test]
async fn answer_lock_handoff_rechecks_the_earlier_plan_before_the_competitor() {
    let schedules = ["continuous", "drained", "unpolled", "parked", "withdraw", "return", "expose"];
    let cuts = [0, 4095, 4096].into_iter().flat_map(|n| [(n, true), (n, false)]);
    for (schedule, (fillers, restore)) in schedules.into_iter().flat_map(|s| cuts.clone().map(move |cut| (s, cut))) {
        let started = start(4, "handoff", Some(SessionMode::Plan)).await;
        let Started { id, app, writer, mut feed, running, .. } = started;
        let log = History::new(&writer);
        let plan = |text| log.propose(TurnStatus::Done, text).1;
        let filler = log.turn(TurnStatus::Cancelled);
        let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
        let initial = answers.clone().lock_owned().await;
        log.flood(filler, TurnStatus::Cancelled, fillers);
        let prior = matches!(schedule, "withdraw" | "return").then(|| {
            let (turn, text) = log.propose(TurnStatus::Done, "prior");
            log.edit(text, "");
            turn
        });
        if schedule == "return" {
            log.status(prior.unwrap(), TurnStatus::Cancelled);
            through(&mut feed, writer.seq()).await;
        }
        let a = plan("A1");
        log.edit(a, "A2");
        let newer = (schedule == "expose").then(|| log.revise());
        if matches!(schedule, "drained" | "withdraw" | "expose" | "return") {
            log.edit(a, "");
            if schedule != "return" {
                through(&mut feed, writer.seq()).await;
            }
            plan("B");
            if let Some(prior) = prior {
                let status = if schedule == "return" { TurnStatus::Done } else { TurnStatus::Cancelled };
                log.status(prior, status);
            }
            if let Some(step) = newer { writer.commit(Draft::remove(step)).unwrap(); }
        } else {
            plan("B");
            log.edit(a, "");
        }
        let (answers, initial) = if !matches!(schedule, "unpolled" | "parked") {
            (answers, initial)
        } else {
            if schedule == "parked" { tokio::task::yield_now().await; }
            let retiring = app.retire(id, &running).unwrap();
            drop(initial);
            assert_eq!(answers.try_lock().is_err(), schedule == "parked");
            retiring.await.unwrap();
            resume_locked(&app, id, &writer).await
        };
        tokio::task::yield_now().await;
        let mut next = Box::pin(answers.lock());
        assert!(futures::poll!(&mut next).is_pending());
        drop(initial);
        assert!(futures::poll!(&mut next).is_pending(), "observer must be first in the FIFO");
        let second = tokio::time::timeout(Duration::from_secs(2), next).await.unwrap();
        assert!(!writer.with_dom(|dom| dom.iter().any(waiting)), "premature card: {schedule} {fillers}");
        if restore { log.edit(a, "A3"); }
        drop(second);
        let (card, _) = card(&writer, &mut feed).await;
        let expected = if restore { "A3" } else { "B" };
        assert_eq!(app.snapshot(id).unwrap().get(card).unwrap().text, expected, "{schedule} {fillers}");
        approve_and_check(&app, id, card, expected).await;
        app.shutdown().await.unwrap();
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
    let (data, app, adapter) = scripted(5);
    let id = "committed";
    let config = SessionConfig { app_plan: true, ..plan_config(&data, id, Some(SessionMode::Plan)) };
    let (Live { writer, .. }, running, step) = seed(&app, &adapter, config.clone()).await;
    let log = History::new(&writer);
    let mut feed = app.subscribe();
    if schedule != "late" { app.bind(id, Arc::clone(&running)).unwrap(); }
    let split = matches!(history, "reopen" | "remove");
    let change = if split {
        if history == "reopen" { writer.commit(Draft::set(step, attr::STATE, "done")).unwrap(); }
        let (b, _) = log.entry(TurnStatus::Running, "B");
        let newer = log.revise();
        log.status(b, TurnStatus::Done);
        newer
    } else {
        let (a, text) = log.entry(TurnStatus::Running, "x");
        let mut batch = [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(text, "")];
        if history == "blank first" { batch.reverse(); }
        writer.commit_batch_if_revision(writer.seq(), batch).unwrap();
        text
    };
    if schedule == "drained" {
        through(&mut feed, writer.seq()).await;
    }
    if schedule == "rebound" { app.retire(id, &running).unwrap().await.unwrap(); }
    if split {
        if history == "reopen" { writer.commit(Draft::set(step, attr::STATE, "in_progress")).unwrap(); }
        writer.commit(Draft::remove(change)).unwrap();
    } else {
        log.entry(TurnStatus::Done, "B");
        log.edit(change, "A2");
    }
    if schedule == "late" { app.bind(id, running).unwrap(); }
    if schedule == "rebound" { app.resume(id, config).await.unwrap(); }
    let (card, _) = card(&writer, &mut feed).await;
    let snapshot = app.snapshot(id).unwrap();
    assert_eq!(snapshot.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["B"], "{schedule} {history}");
    approve_and_check(&app, id, card, "B").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn unusable_plan_does_not_hold_up_journal_publication_on_attach() {
    for atomic in [true, false] {
        let (data, app, adapter) = scripted(6);
        let id = "empty";
        let config = SessionConfig { app_plan: true, ..plan_config(&data, id, None) };
        let (Live { writer, .. }, running, _) = seed(&app, &adapter, config).await;
        let log = History::new(&writer);
        let (a, text) = log.entry(TurnStatus::Running, "x");
        let changes = [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(text, "")];
        if atomic { writer.commit_batch_if_revision(writer.seq(), changes).unwrap(); }
        else { for draft in changes { writer.commit(draft).unwrap(); } }
        let (_, noise) = log.entry(TurnStatus::Cancelled, "");
        let mut feed = app.subscribe();
        app.bind(id, running).unwrap();
        let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
        let guard = answers.lock().await;
        let seq = writer.commit(Draft::append(noise, "noise")).unwrap().seq;
        through(&mut feed, seq).await;
        assert!(!writer.with_dom(|dom| dom.iter().any(waiting)));
        drop(guard);
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn blank_predecessors_leave_one_executable_plan() {
    let started = start(7, "prefix", Some(SessionMode::Plan)).await;
    let Started { id, app, writer, mut feed, .. } = started;
    let log = History::new(&writer);
    through(&mut feed, writer.seq()).await;
    let messages = (0..64).map(|i| log.message(log.turn(TurnStatus::Done), format!("Plan {i}"))).collect::<Vec<_>>();
    for &message in &messages[..63] { log.edit(message, " "); }
    let boundary = writer.seq();
    journal(&mut feed, |seq| seq > boundary).await;
    check_only_plan(&app, id, "Plan 63").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_plans_stay_out_of_step_replay_but_recover_their_order_when_done() {
    let started = start(8, "withdrawn", Some(SessionMode::Plan)).await;
    let Started { id, app, writer, mut feed, .. } = started;
    let reviews = app.library().live(id).unwrap().reviews;
    let log = History::new(&writer);
    let newer = log.revise();
    let propose = |text| log.propose(TurnStatus::Done, text).0;
    let mut first = None;
    for _ in 0..64 {
        let node = propose("A");
        first.get_or_insert(node);
        log.status(node, TurnStatus::Cancelled);
    }
    through(&mut feed, writer.seq()).await;
    let (_, mut projected) = writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
    for i in 0..64 {
        let empty = log.turn(TurnStatus::Running);
        log.status(empty, TurnStatus::Done);
        log.status(empty, TurnStatus::Cancelled);
        writer.commit(Draft::set(newer, attr::STATE, if i % 2 == 0 { "done" } else { "in_progress" })).unwrap();
    }
    let batch = projected.recv().await.unwrap();
    through(&mut feed, writer.seq()).await;
    assert_eq!(batch.reviews.iter().filter(|review| matches!(review, Review::Plan(_))).count(), 0);
    assert!(!reviews.has_candidates());
    propose("B");
    log.status(first.unwrap(), TurnStatus::Done);
    card(&writer, &mut feed).await;
    check_only_plan(&app, id, "A").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn blank_tail_on_late_attach_uses_the_surviving_assistant_message() {
    let (data, app, adapter) = scripted(9);
    let id = "siblings";
    let config = SessionConfig { app_plan: true, ..plan_config(&data, id, None) };
    let (Live { writer, .. }, running, _) = seed(&app, &adapter, config).await;
    let log = History::new(&writer);
    let (b, _) = log.entry(TurnStatus::Running, "B");
    let (a, _) = log.entry(TurnStatus::Running, "A-base");
    for _ in 0..4096 { log.message(a, ""); }
    let draft = log.message(a, "draft");
    writer.commit_batch_if_revision(writer.seq(), [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(draft, "")]).unwrap();
    log.status(b, TurnStatus::Done);
    let mut feed = app.subscribe();
    app.bind(id, running).unwrap();
    card(&writer, &mut feed).await;
    check_only_plan(&app, id, "A-base").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn parked_plan_rechecks_withdrawal_and_the_active_step_before_submitting() {
    for change in ["cancel", "advance", "restore", "restore after cancel"] {
        let started = start(10, "permission", Some(SessionMode::Plan)).await;
        let Started { id, app, writer, mut feed, running, .. } = started;
        let log = History::new(&writer);
        let propose = |text| log.propose(TurnStatus::Running, text).0;
        let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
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
        if let Some(step) = newer && change != "advance" { writer.commit(Draft::remove(step)).unwrap(); }
        drop(guard);
        assert!(futures::poll!(&mut next).is_pending(), "observer must be first in the FIFO");
        drop(next);
        let boundary = writer.seq();
        journal(&mut feed, |seq| seq > boundary).await;
        let expected = if change == "restore" { "A" } else { "B" };
        check_only_plan(&app, id, expected).await;
        app.shutdown().await.unwrap();
    }
}
