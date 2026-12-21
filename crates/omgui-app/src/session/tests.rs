use super::*;
#[path = "../../tests/common/plan.rs"]
mod fixture;
use fixture::{Feed, History, journal, plan_config, scripted, seed, through};

mod handoff;

struct Started {
    app: Application,
    feed: Feed,
    running: Arc<dyn HarnessSession>,
    writer: Arc<SessionWriter>,
    adapter: omgui_harness::testing::ScriptedAdapter,
    data: tempfile::TempDir,
}

async fn start(key: u8, id: &str, mode: Option<SessionMode>) -> Started {
    let (data, app, adapter) = scripted(key);
    let feed = app.subscribe();
    let running = app.start("scripted", plan_config(&data, id, mode)).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    Started { app, feed, running, writer, adapter, data }
}

async fn card(writer: &SessionWriter, feed: &mut Feed) -> (NodeId, String) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(card) = writer.with_dom(|dom| dom.iter().find(|n| waiting(n)).map(|n| (n.id, n.text.clone()))) {
                return card;
            }
            feed.recv().await.unwrap();
        }
    }).await.expect("missing plan review")
}

async fn check_only_plan(app: &Application, id: &str, expected: &str) {
    let dom = app.snapshot(id).unwrap();
    let mut cards = dom.iter().filter(|n| waiting(n));
    let card = cards.next().unwrap();
    assert_eq!(card.text, expected);
    assert!(cards.next().is_none());
    approve_and_check(app, id, card.id, expected).await;
}

#[tokio::test]
async fn restored_head_cannot_lend_its_interval_to_a_new_successor() {
    let id = "restored";
    let (data, app, _) = scripted(17);
    app.start("scripted", plan_config(&data, id, Some(SessionMode::Plan))).await.unwrap();
    let Live { writer, reviews, .. } = app.library().live(id).unwrap();
    let log = History::new(&writer);
    let a = log.turn(TurnStatus::Done);
    let message = log.message(a, "A");
    writer.commit(Draft::set_text(message, "")).unwrap();
    writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Cancelled)).unwrap();
    let b = log.turn(TurnStatus::Running);
    log.message(b, "B");
    writer.commit(Draft::set(b, attr::STATUS, TurnStatus::Done)).unwrap();
    log.message(log.turn(TurnStatus::Done), "C");
    writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Done)).unwrap();
    let wait = || writer.with_dom(|dom| reviews.opportunity(dom, dom.seq()).unwrap());
    let dispatch = |wait| writer.with_dom(|dom| reviews.after_wait(dom, wait).map(|(_, text)| text.to_owned()));
    assert_eq!(dispatch(wait()), None);
    let continuous = wait();
    writer.commit(Draft::set_text(message, "A2")).unwrap();
    let reattached = wait();
    writer.commit(Draft::remove(b)).unwrap();
    writer.commit(Draft::set_text(message, "")).unwrap();
    assert_eq!(dispatch(continuous), None);
    assert_eq!(dispatch(reattached), None);
    let fresh = wait();
    writer.commit(Draft::set_text(message, "A3")).unwrap();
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
    let id = "history";
    let started = start(1, id, None).await;
    let Started { app, writer, mut feed, .. } = started;
    let log = History::new(&writer);
    let filler = log.turn(TurnStatus::Cancelled);
    let noise = log.message(filler, "");
    let a = log.message(log.turn(TurnStatus::Done), "A");
    app.set_mode(id, SessionMode::Plan).await.unwrap();
    if remove_oldest {
        let step = writer.with_dom(plan::open_step).unwrap();
        log.revise();
        log.turn(TurnStatus::Cancelled);
        app.retire(id, &app.binding(id).unwrap()).unwrap().await.unwrap();
        app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
        writer.commit(Draft::set_text(a, "before removal")).unwrap();
        writer.commit(Draft::remove(step)).unwrap();
    }
    through(&mut feed, writer.seq()).await;
    let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
    let guard = answers.lock().await;
    for (before, edits) in [(0, 256), (4096, 256), (4096, 4096)] {
        for _ in 0..before { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
        for i in 0..edits {
            writer.commit(Draft::set_text(a, if i % 2 == 0 { "x" } else { "y" })).unwrap();
            if before > 0 { writer.commit(Draft::append(noise, "x")).unwrap(); }
        }
        through(&mut feed, writer.seq()).await;
    }
    drop(guard);
    log.message(log.turn(TurnStatus::Done), "B");
    card(&writer, &mut feed).await;
    writer.with_dom(|dom| assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["B"]));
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
    let first = log.message(log.turn(TurnStatus::Done), "first");
    let second = log.message(log.turn(TurnStatus::Done), "second");
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let dom = app.snapshot(id).unwrap();
            if dom.iter().any(|node| plan::is_app_plan(&dom, node.id)) { break; }
            feed.recv().await.unwrap();
        }
    }).await.unwrap();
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
        writer.commit(Draft::set_text(if n % 2 == 0 { first } else { second }, if n % 4 < 2 { "x" } else { "y" })).unwrap();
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
        let filler = log.turn(TurnStatus::Cancelled);
        let noise = log.message(filler, "");
        let a = log.turn(TurnStatus::Done);
        let text = log.message(a, "A");
        let mut feed = app.subscribe();
        app.bind(id, running).unwrap();
        let (_, mut projected) = writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
        for n in 0..12288 {
            if n == 4096 { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
            writer.commit(if unrelated && n >= 4096 { Draft::append(noise, "z") }
                else { Draft::set_text(text, if n % 2 == 0 { "x" } else { "y" }) }).unwrap();
        }
        assert!(reviews.has_candidates());
        let batch = projected.recv().await.unwrap();
        assert!(matches!(batch.reviews.as_slice(), [Review::Plan(_)]));
        let boundary = writer.seq();
        journal(&mut feed, |seq| seq > boundary).await;
        let snapshot = app.snapshot(id).unwrap();
        assert_eq!(snapshot.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["y"]);
        assert!(!reviews.has_candidates());
        let card = snapshot.iter().find(|n| waiting(n)).unwrap().id;
        approve_and_check(&app, id, card, "y").await;
        app.shutdown().await.unwrap();
    }
}

async fn approve_and_check(app: &Application, id: &str, card: NodeId, text: &str) {
    app.answer(id, card, omgui_harness_api::Answer {
        values: vec![answer::APPROVE.into()], by: "operator".into(), ..Default::default()
    }).await.unwrap();
    let dom = app.snapshot(id).unwrap();
    let mut prompts = dom.iter().filter(|n| n.is_user_message());
    assert!(prompts.next().unwrap().text.ends_with(&format!("\n\n{text}")));
    assert!(prompts.next().is_none());
}

#[tokio::test]
async fn answer_lock_handoff_rechecks_the_earlier_plan_before_the_competitor() {
    let schedules = ["continuous", "drained", "unpolled", "parked", "withdraw", "return", "expose"];
    let cuts = [0, 4095, 4096].into_iter().flat_map(|n| [(n, true), (n, false)]);
    for (schedule, (fillers, restore)) in schedules.into_iter().flat_map(|s| cuts.clone().map(move |cut| (s, cut))) {
        let id = "handoff";
        let started = start(4, id, Some(SessionMode::Plan)).await;
        let Started { app, writer, mut feed, running, .. } = started;
        let log = History::new(&writer);
        let plan = |text| log.propose(TurnStatus::Done, text).1;
        let filler = log.turn(TurnStatus::Cancelled);
        let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
        let initial = answers.clone().lock_owned().await;
        for _ in 0..fillers { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
        let prior = matches!(schedule, "withdraw" | "return").then(|| {
            let (turn, text) = log.propose(TurnStatus::Done, "prior");
            writer.commit(Draft::set_text(text, "")).unwrap();
            turn
        });
        if schedule == "return" {
            writer.commit(Draft::set(prior.unwrap(), attr::STATUS, TurnStatus::Cancelled)).unwrap();
            through(&mut feed, writer.seq()).await;
        }
        let a = plan("A1");
        writer.commit(Draft::set_text(a, "A2")).unwrap();
        let newer = (schedule == "expose").then(|| log.revise());
        if matches!(schedule, "drained" | "withdraw" | "expose" | "return") {
            writer.commit(Draft::set_text(a, "")).unwrap();
            if schedule != "return" {
                through(&mut feed, writer.seq()).await;
            }
            plan("B");
            if let Some(prior) = prior {
                let status = if schedule == "return" { TurnStatus::Done } else { TurnStatus::Cancelled };
                writer.commit(Draft::set(prior, attr::STATUS, status)).unwrap();
            }
            if let Some(step) = newer { writer.commit(Draft::remove(step)).unwrap(); }
        } else {
            plan("B");
            writer.commit(Draft::set_text(a, "")).unwrap();
        }
        let (answers, initial) = if !matches!(schedule, "unpolled" | "parked") {
            (answers, initial)
        } else {
            if schedule == "parked" { tokio::task::yield_now().await; }
            let retiring = app.retire(id, &running).unwrap();
            drop(initial);
            assert_eq!(answers.try_lock().is_err(), schedule == "parked");
            retiring.await.unwrap();
            let replacement = app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
            assert!(Arc::ptr_eq(&writer, &app.library().live(id).unwrap().writer));
            let answers = answer_lock(&app.slot(id).unwrap(), &replacement).unwrap();
            let guard = answers.clone().lock_owned().await;
            (answers, guard)
        };
        tokio::task::yield_now().await;
        let mut next = Box::pin(answers.lock());
        assert!(futures::poll!(&mut next).is_pending());
        drop(initial);
        assert!(futures::poll!(&mut next).is_pending(), "observer must be first in the FIFO");
        let second = tokio::time::timeout(Duration::from_secs(2), next).await.unwrap();
        assert!(!writer.with_dom(|dom| dom.iter().any(waiting)), "premature card: {schedule} {fillers}");
        if restore { writer.commit(Draft::set_text(a, "A3")).unwrap(); }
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
        let b = log.turn(TurnStatus::Running);
        log.message(b, "B");
        let newer = log.revise();
        writer.commit(Draft::set(b, attr::STATUS, TurnStatus::Done)).unwrap();
        newer
    } else {
        let a = log.turn(TurnStatus::Running);
        let text = log.message(a, "x");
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
        log.message(log.turn(TurnStatus::Done), "B");
        writer.commit(Draft::set_text(change, "A2")).unwrap();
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
        let a = log.turn(TurnStatus::Running);
        let text = log.message(a, "x");
        let changes = [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(text, "")];
        if atomic { writer.commit_batch_if_revision(writer.seq(), changes).unwrap(); }
        else { for draft in changes { writer.commit(draft).unwrap(); } }
        let noise = log.message(log.turn(TurnStatus::Cancelled), "");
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
    let id = "prefix";
    let started = start(7, id, Some(SessionMode::Plan)).await;
    let Started { app, writer, mut feed, .. } = started;
    let log = History::new(&writer);
    through(&mut feed, writer.seq()).await;
    let messages = (0..64).map(|i| log.message(log.turn(TurnStatus::Done), format!("Plan {i}"))).collect::<Vec<_>>();
    for &message in &messages[..63] { writer.commit(Draft::set_text(message, " ")).unwrap(); }
    let boundary = writer.seq();
    journal(&mut feed, |seq| seq > boundary).await;
    check_only_plan(&app, id, "Plan 63").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_plans_stay_out_of_step_replay_but_recover_their_order_when_done() {
    let id = "withdrawn";
    let started = start(8, id, Some(SessionMode::Plan)).await;
    let Started { app, writer, mut feed, .. } = started;
    let reviews = app.library().live(id).unwrap().reviews;
    let log = History::new(&writer);
    let newer = log.revise();
    let propose = |text| log.propose(TurnStatus::Done, text).0;
    let mut first = None;
    for _ in 0..64 {
        let node = propose("A");
        first.get_or_insert(node);
        writer.commit(Draft::set(node, attr::STATUS, TurnStatus::Cancelled)).unwrap();
    }
    through(&mut feed, writer.seq()).await;
    let (_, mut projected) = writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
    for i in 0..64 {
        let empty = log.turn(TurnStatus::Running);
        writer.commit(Draft::set(empty, attr::STATUS, TurnStatus::Done)).unwrap();
        writer.commit(Draft::set(empty, attr::STATUS, TurnStatus::Cancelled)).unwrap();
        writer.commit(Draft::set(newer, attr::STATE, if i % 2 == 0 { "done" } else { "in_progress" })).unwrap();
    }
    let batch = projected.recv().await.unwrap();
    through(&mut feed, writer.seq()).await;
    assert_eq!(batch.reviews.iter().filter(|review| matches!(review, Review::Plan(_))).count(), 0);
    assert!(!reviews.has_candidates());
    propose("B");
    writer.commit(Draft::set(first.unwrap(), attr::STATUS, TurnStatus::Done)).unwrap();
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
    let b = log.turn(TurnStatus::Running);
    log.message(b, "B");
    let a = log.turn(TurnStatus::Running);
    log.message(a, "A-base");
    for _ in 0..4096 { log.message(a, ""); }
    let draft = log.message(a, "draft");
    writer.commit_batch_if_revision(writer.seq(), [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(draft, "")]).unwrap();
    writer.commit(Draft::set(b, attr::STATUS, TurnStatus::Done)).unwrap();
    let mut feed = app.subscribe();
    app.bind(id, running).unwrap();
    card(&writer, &mut feed).await;
    check_only_plan(&app, id, "A-base").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn parked_plan_rechecks_withdrawal_and_the_active_step_before_submitting() {
    for change in ["cancel", "advance", "restore", "restore after cancel"] {
        let id = "permission";
        let started = start(10, id, Some(SessionMode::Plan)).await;
        let Started { app, writer, mut feed, running, .. } = started;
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
            writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Cancelled)).unwrap();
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
