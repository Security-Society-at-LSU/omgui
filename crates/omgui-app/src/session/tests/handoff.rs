use super::*;

async fn catch_up(log: &History, feed: &mut Feed) {
    let boundary = log.writer.seq();
    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= boundary) {}
}

#[tokio::test]
async fn only_a_still_permitted_head_can_spend_an_answer_wait() {
    let mut failures = Vec::new();
    for change in ["blank A", "remove B", "remove A"] {
        for schedule in ["together", "split", "rebind"] {
            for restore in [false, true] {
                let (early, actual) = parked(change, schedule, restore).await;
                let expected = match change {
                    "remove B" => "A2",
                    "remove A" => if restore { "B3" } else { "C" },
                    _ => if restore { "A3" } else { "B" },
                };
                if early != (change == "remove B") || actual != expected {
                    failures.push((change, schedule, restore, early, actual));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

async fn parked(change: &str, schedule: &str, restore: bool) -> (bool, String) {
    let plan = Plan::new(11, "handoff");
    let (log, mut feed, running) = plan.start(Some(SessionMode::Plan)).await;
    let propose = |text| log.propose(if change == "remove B" { TurnStatus::Done } else { TurnStatus::Running }, text);
    let first = plan.answers(&running).lock_owned().await;
    let (a, ma) = propose("A1");
    if change != "remove A" {
        log.edit(ma, "");
        if schedule == "split" {
            through(&mut feed, log.writer.seq()).await;
        }
    } else if schedule == "split" {
        tokio::task::yield_now().await;
    }
    let (b, mb) = propose("B");
    if change == "remove A" {
        log.edit(mb, "");
        propose("C");
    } else {
        log.edit(ma, "A2");
    }
    let first = if schedule == "rebind" {
        plan.rebind_locked(&running, first, &log, || {}).await
    } else { first };
    tokio::task::yield_now().await;
    let second = pass_answers(first, || {
        log.commit(match change {
            "remove A" => Draft::remove(a),
            "remove B" => Draft::remove(b),
            _ => Draft::set_text(ma, ""),
        });
    }).await;
    let guard = if change == "remove A" {
        let mut third = Box::pin(Answers::mutex(&second).clone().lock_owned());
        assert!(futures::poll!(&mut third).is_pending());
        drop(second);
        third.await
    } else { second };
    let early = log.has_waiting();
    if restore {
        let (msg, text) = if change == "remove A" { (mb, "B3") } else { (ma, "A3") };
        log.edit(msg, text);
    }
    drop(guard);
    let (card, text) = log.card(&mut feed).await;
    plan.approve_and_shutdown(card, &text).await;
    (early, text)
}

#[tokio::test]
async fn a_completed_blank_wait_survives_step_exposure_and_rebinding() {
    for change in ["expose", "reblank", "remove"] {
        for split in [false, true] {
            tokio::time::timeout(Duration::from_secs(3), successor(change, split)).await.unwrap();
        }
    }
}

async fn successor(change: &str, split: bool) {
    let plan = Plan::new(12, "successor");
    let (log, mut feed, running) = plan.start(Some(SessionMode::Plan)).await;
    let propose = |text| log.propose(TurnStatus::Running, text);
    let first = plan.answers(&running).lock_owned().await;
    let (_, a) = propose("A1");
    log.edit(a, "");
    let step = (change == "expose").then(|| log.revise());
    catch_up(&log, &mut feed).await;
    let (b, _) = propose("B");
    if let Some(step) = step {
        if split { tokio::task::yield_now().await; }
        log.commit(Draft::remove(step));
    }
    tokio::task::yield_now().await;
    let second = pass_answers(first, || {}).await;
    assert!(!log.has_waiting());
    if step.is_none() { log.edit(a, "A2"); }
    let second = if split && step.is_none() {
        plan.rebind_locked(&running, second, &log, || {}).await
    } else { second };
    tokio::task::yield_now().await;
    let third = pass_answers(second, || {
        if change == "remove" { log.commit(Draft::remove(b)); }
        if change == "reblank" { log.edit(a, ""); }
    }).await;
    log.edit(a, "A3");
    drop(third);
    while !log.has_waiting() { feed.recv().await.unwrap(); }
    let expected = if change == "remove" { "A2" } else { "B" };
    plan.check_only_and_shutdown(expected).await;
}

#[tokio::test]
async fn a_withdrawn_rank_cannot_borrow_a_removed_wake_before_an_advisor() {
    use omgui_settings::app::SessionHook;
    use std::sync::atomic::Ordering;

    for schedule in ["together", "split", "parked"] {
        let plan = Plan::new(13, "advisor");
        plan.app.config().edit(|cfg| cfg.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
        let (log, mut feed, running) = plan.start(Some(SessionMode::Plan)).await;
        let (a, text) = log.entry(TurnStatus::Done, "A2");
        log.status(a, TurnStatus::Cancelled);
        log.drain(&mut feed).await;
        let selections = plan.restore_on_selection(&log.writer, text);
        let guard = plan.answers(&running).lock_owned().await;
        let (b, _) = log.entry(TurnStatus::Done, "B");
        if schedule == "parked" { tokio::task::yield_now().await; }
        log.commit(Draft::remove(b));
        if schedule == "split" {
            log.drain(&mut feed).await;
        }
        log.status(log.turn(TurnStatus::Running), TurnStatus::Done);
        log.status(a, TurnStatus::Done);
        drop(guard);
        log.card(&mut feed).await;
        let dom = plan.app.snapshot(plan.id).unwrap();
        assert_eq!(selections.load(Ordering::Relaxed), 2);
        plan.approve_and_shutdown(fixture::only_card(&dom, "A3"), "A3").await;
    }
}

#[tokio::test]
async fn reinstatement_keeps_rank_but_cannot_pass_an_advisor_or_denial() {
    let mut failures = Vec::new();
    for effect in ["advisor", "empty advisor", "denial", "none"] {
        for parked in [false, true] {
            let sent = tokio::time::timeout(Duration::from_secs(3), reinstated(effect, parked)).await.unwrap();
            let expected = if effect == "none" { "A2" } else { "A3" };
            if sent != expected { failures.push((effect, parked, sent)); }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

async fn reinstated(effect: &str, parked: bool) -> String {
    use omgui_settings::app::SessionHook;
    let plan = Plan::new(14, "reinstated");
    let (log, mut feed, running) = plan.start(Some(SessionMode::Plan)).await;
    let a = log.turn(if effect == "advisor" { TurnStatus::Running } else { TurnStatus::Done });
    catch_up(&log, &mut feed).await;
    let serial = plan.answers(&running);
    let first = serial.clone().lock_owned().await;
    let text = log.message(a, "A2");
    let advisor = matches!(effect, "advisor" | "empty advisor");
    if advisor {
        plan.app.config().edit(|cfg| cfg.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
        let edit = log.writer.clone();
        plan.app.configure_session_services(plan.data.path().into(), Arc::new(move |_| {
            edit.commit(Draft::set_text(text, "A3")).unwrap();
            (Arc::new(|_, _| Box::pin(async { Ok("reviewed".into()) })), None)
        }));
    }
    if effect == "advisor" { log.status(a, TurnStatus::Done); }
    if parked { tokio::task::yield_now().await; }
    log.status(a, TurnStatus::Cancelled);
    match effect {
        "empty advisor" => { log.status(log.turn(TurnStatus::Running), TurnStatus::Done); }
        "denial" => running.send(Prompt { text: "ask".into(), ..Default::default() }).await.unwrap(),
        _ => {}
    }
    log.status(a, TurnStatus::Done);
    if !advisor {
        tokio::task::yield_now().await;
        let _second = pass_answers(first, || {}).await;
        log.edit(text, "A3");
    } else {
        drop(first);
        assert_eq!(serial.try_lock().is_err(), parked);
    }
    let card = loop {
        if let Some(card) = log.writer.with_dom(|dom| {
            if dom.iter().any(|n| n.is_waiting_approval()) { return None; }
            dom.iter().find(|n| n.is_waiting_decision() && plan::is_app_plan(dom, n.id)).map(|n| (n.id, n.text.clone()))
        }) { break card; }
        feed.recv().await.unwrap();
    };
    if effect == "denial" {
        log.writer.with_dom(|dom| assert!(dom.iter().any(|n| n.str_attr(attr::BY) == Some("plan-mode")
            && n.attr(attr::ANSWER).unwrap().str_items().eq([answer::DENY]))));
    }
    plan.app.answer(plan.id, card.0, fixture::decide(answer::APPROVE)).await.unwrap();
    let prompts = plan.adapter.seen().prompts;
    assert_eq!(prompts.len(), if effect == "denial" { 2 } else { 1 });
    assert!(prompts.last().unwrap().ends_with(&format!("\n\n{}", card.1)));
    plan.app.shutdown().await.unwrap();
    card.1
}

#[tokio::test]
async fn a_drain_between_adjacent_plan_wakes_cannot_change_the_approved_prompt() {
    for restore_b in [false, true] {
        for early in [false, true] {
            tokio::time::timeout(Duration::from_secs(3), adjacent_wakes(restore_b, early)).await.unwrap();
        }
    }
}

async fn adjacent_wakes(restore_b: bool, early: bool) {
    let plan = Plan::new(15, "adjacent");
    let (log, mut feed, running) = plan.start(Some(SessionMode::Plan)).await;
    catch_up(&log, &mut feed).await;
    let propose = |text| log.propose(TurnStatus::Done, text);
    let first = plan.answers(&running).lock_owned().await;
    let (a, ma) = propose("A");
    if !restore_b { log.edit(ma, ""); }
    let (b, mb) = propose("B2");
    if restore_b {
        log.status(b, TurnStatus::Cancelled);
        propose("C");
        if early { tokio::task::yield_now().await; }
        log.commit(Draft::remove(a));
    } else {
        if early { tokio::task::yield_now().await; }
        propose("C");
    }
    tokio::task::yield_now().await;
    let second = pass_answers(first, || {
        if restore_b { log.status(b, TurnStatus::Done); }
    }).await;
    let expected = if restore_b {
        log.edit(mb, "B3");
        drop(second);
        "B2"
    } else {
        let _guard = pass_answers(second, || { log.commit(Draft::remove(b)); }).await;
        log.edit(ma, "A3");
        "C"
    };
    while !log.has_waiting() { feed.recv().await.unwrap(); }
    plan.check_only_and_shutdown(expected).await;
}
