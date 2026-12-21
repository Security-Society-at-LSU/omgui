use super::*;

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
    let started = start(11, "handoff", Some(SessionMode::Plan)).await;
    let Started { id, app, writer, mut feed, running, .. } = started;
    let log = History::new(&writer);
    let propose = |text| log.propose(if change == "remove B" { TurnStatus::Done } else { TurnStatus::Running }, text);
    let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
    let first = answers.clone().lock_owned().await;
    let (a, ma) = propose("A1");
    if change != "remove A" {
        log.edit(ma, "");
        if schedule == "split" {
            through(&mut feed, writer.seq()).await;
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
    let (answers, first) = if schedule == "rebind" {
        let retiring = app.retire(id, &running).unwrap();
        drop(first);
        retiring.await.unwrap();
        resume_locked(&app, id, &writer).await
    } else { (answers, first) };
    tokio::task::yield_now().await;
    let mut next = Box::pin(answers.lock());
    assert!(futures::poll!(&mut next).is_pending());
    writer.commit(match change {
        "remove A" => Draft::remove(a),
        "remove B" => Draft::remove(b),
        _ => Draft::set_text(ma, ""),
    }).unwrap();
    drop(first);
    assert!(futures::poll!(&mut next).is_pending(), "observer must already be parked");
    let second = next.await;
    let guard = if change == "remove A" {
        let mut third = Box::pin(answers.lock());
        assert!(futures::poll!(&mut third).is_pending());
        drop(second);
        third.await
    } else { second };
    let early = writer.with_dom(|dom| dom.iter().any(waiting));
    if restore {
        let (msg, text) = if change == "remove A" { (mb, "B3") } else { (ma, "A3") };
        log.edit(msg, text);
    }
    drop(guard);
    let (card, text) = card(&writer, &mut feed).await;
    approve_and_check(&app, id, card, &text).await;
    app.shutdown().await.unwrap();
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
    let started = start(12, "successor", Some(SessionMode::Plan)).await;
    let Started { id, app, writer, mut feed, running, .. } = started;
    let log = History::new(&writer);
    let propose = |text| log.propose(TurnStatus::Running, text);
    let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
    let first = answers.clone().lock_owned().await;
    let (_, a) = propose("A1");
    log.edit(a, "");
    let step = (change == "expose").then(|| log.revise());
    let through = writer.seq();
    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    let (b, _) = propose("B");
    if let Some(step) = step {
        if split { tokio::task::yield_now().await; }
        writer.commit(Draft::remove(step)).unwrap();
    }
    tokio::task::yield_now().await;
    let mut next = Box::pin(answers.clone().lock_owned());
    assert!(futures::poll!(&mut next).is_pending());
    drop(first);
    assert!(futures::poll!(&mut next).is_pending());
    let second = next.await;
    assert!(!writer.with_dom(|dom| dom.iter().any(waiting)));
    if step.is_none() { log.edit(a, "A2"); }
    let (answers, second) = if split && step.is_none() {
        let retiring = app.retire(id, &running).unwrap();
        drop(second);
        retiring.await.unwrap();
        resume_locked(&app, id, &writer).await
    } else { (answers, second) };
    tokio::task::yield_now().await;
    let mut next = Box::pin(answers.lock());
    assert!(futures::poll!(&mut next).is_pending());
    if change == "remove" { writer.commit(Draft::remove(b)).unwrap(); }
    if change == "reblank" { log.edit(a, ""); }
    drop(second);
    assert!(futures::poll!(&mut next).is_pending());
    let third = next.await;
    log.edit(a, "A3");
    drop(third);
    while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
    let expected = if change == "remove" { "A2" } else { "B" };
    check_only_plan(&app, id, expected).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_withdrawn_rank_cannot_borrow_a_removed_wake_before_an_advisor() {
    use omgui_settings::app::SessionHook;
    use std::sync::atomic::Ordering;

    for schedule in ["together", "split", "parked"] {
        let (data, app, _) = scripted(13);
        app.config().edit(|cfg| cfg.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
        let id = "advisor";
        let mut feed = app.subscribe();
        let running = app.start("scripted", plan_config(&data, id, Some(SessionMode::Plan))).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let log = History::new(&writer);
        let (a, text) = log.entry(TurnStatus::Done, "A2");
        log.status(a, TurnStatus::Cancelled);
        let boundary = writer.seq();
        journal(&mut feed, |seq| seq >= boundary).await;
        let selections = fixture::restore_on_selection(&app, &data, &writer, text);
        let serial = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
        let guard = serial.lock().await;
        let (b, _) = log.entry(TurnStatus::Done, "B");
        if schedule == "parked" { tokio::task::yield_now().await; }
        writer.commit(Draft::remove(b)).unwrap();
        if schedule == "split" {
            let boundary = writer.seq();
            journal(&mut feed, |seq| seq >= boundary).await;
        }
        log.status(log.turn(TurnStatus::Running), TurnStatus::Done);
        log.status(a, TurnStatus::Done);
        drop(guard);
        card(&writer, &mut feed).await;
        let dom = app.snapshot(id).unwrap();
        assert_eq!(selections.load(Ordering::Relaxed), 2);
        approve_and_check(&app, id, fixture::only_card(&dom, "A3"), "A3").await;
        app.shutdown().await.unwrap();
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
    let started = start(14, "reinstated", Some(SessionMode::Plan)).await;
    let Started { id, app, writer, mut feed, running, adapter, data } = started;
    let log = History::new(&writer);
    let a = log.turn(if effect == "advisor" { TurnStatus::Running } else { TurnStatus::Done });
    let through = writer.seq();
    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    let serial = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
    let first = serial.lock().await;
    let text = log.message(a, "A2");
    let advisor = matches!(effect, "advisor" | "empty advisor");
    if advisor {
        app.config().edit(|cfg| cfg.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
        let edit = writer.clone();
        app.configure_session_services(data.path().into(), Arc::new(move |_| {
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
        let mut next = Box::pin(serial.lock());
        assert!(futures::poll!(&mut next).is_pending());
        drop(first);
        assert!(futures::poll!(&mut next).is_pending());
        let _second = next.await;
        log.edit(text, "A3");
    } else {
        drop(first);
        assert_eq!(serial.try_lock().is_err(), parked);
    }
    let card = loop {
        if let Some(card) = writer.with_dom(|dom| {
            if dom.iter().any(|n| n.is_waiting_approval()) { return None; }
            dom.iter().find(|n| n.is_waiting_decision() && plan::is_app_plan(dom, n.id)).map(|n| (n.id, n.text.clone()))
        }) { break card; }
        feed.recv().await.unwrap();
    };
    if effect == "denial" {
        writer.with_dom(|dom| assert!(dom.iter().any(|n| n.str_attr(attr::BY) == Some("plan-mode")
            && n.attr(attr::ANSWER).unwrap().str_items().eq([answer::DENY]))));
    }
    app.answer(id, card.0, fixture::decide(answer::APPROVE)).await.unwrap();
    let prompts = adapter.seen().prompts;
    assert_eq!(prompts.len(), if effect == "denial" { 2 } else { 1 });
    assert!(prompts.last().unwrap().ends_with(&format!("\n\n{}", card.1)));
    app.shutdown().await.unwrap();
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
    let started = start(15, "adjacent", Some(SessionMode::Plan)).await;
    let Started { id, app, writer, mut feed, running, .. } = started;
    let log = History::new(&writer);
    let through = writer.seq();
    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    let propose = |text| log.propose(TurnStatus::Done, text);
    let serial = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
    let first = serial.lock().await;
    let (a, ma) = propose("A");
    if !restore_b { log.edit(ma, ""); }
    let (b, mb) = propose("B2");
    if restore_b {
        log.status(b, TurnStatus::Cancelled);
        propose("C");
        if early { tokio::task::yield_now().await; }
        writer.commit(Draft::remove(a)).unwrap();
    } else {
        if early { tokio::task::yield_now().await; }
        propose("C");
    }
    tokio::task::yield_now().await;
    let mut next = Box::pin(serial.lock());
    assert!(futures::poll!(&mut next).is_pending());
    if restore_b { log.status(b, TurnStatus::Done); }
    drop(first);
    assert!(futures::poll!(&mut next).is_pending());
    let second = next.await;
    let expected = if restore_b {
        log.edit(mb, "B3");
        drop(second);
        "B2"
    } else {
        let mut third = Box::pin(serial.lock());
        assert!(futures::poll!(&mut third).is_pending());
        writer.commit(Draft::remove(b)).unwrap();
        drop(second);
        assert!(futures::poll!(&mut third).is_pending());
        let _guard = third.await;
        log.edit(ma, "A3");
        "C"
    };
    while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
    check_only_plan(&app, id, expected).await;
    app.shutdown().await.unwrap();
}
