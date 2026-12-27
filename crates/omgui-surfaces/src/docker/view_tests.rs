use super::*;

fn test_view(pane: Pane) -> View {
    View { shared: Arc::new(Shared {
        engine: super::super::engine::tests::test_engine("unused.sock".into()),
        info: super::super::info("containers", "test".into()), fonts: Fonts::default(),
        paint: Arc::default(), cancel: CancellationToken::new(), dirty: Notify::new(), refresh: Notify::new(),
        state: Mutex::new(State {
            pane, rev: 0, input_seq: 0, feed: Some(FrameFeed::new(3)), rendered: None,
            hits: Hits::None, press: [None, None],
        }),
    }) }
}

fn rows(n: usize) -> Vec<ContainerSummary> {
    (0..n).map(|i| ContainerSummary {
        id: format!("{i:064x}").parse().unwrap(), names: vec![format!("/api{i}")],
        state: "running".into(), image: "test".into(), status: "Up".into(), ports: Vec::new(),
    }).collect()
}

fn mouse(seq: u64, x: f32, y: f32, pressed: bool) -> InputEvent {
    InputEvent { seq, sent_us: 0, input: Input::MouseButton { x, y, button: MouseButton::Left, pressed, modifiers: Modifiers::default() } }
}

fn wheel(dy: f32) -> Input {
    Input::Scroll { x: 0.0, y: 0.0, dx: 0.0, dy, modifiers: Modifiers::default() }
}

#[test]
fn inventory_repaints_status_count_and_visible_fields_but_not_idle_polls() {
    let view = test_view(Pane::Inventory(Inventory::default()));
    let shared = &view.shared;
    let rev = || shared.state.locked().rev;
    for n in [0, 2, 9, 10, 11] {
        let before = rev();
        update_inventory(shared, Ok(rows(n)));
        update_inventory(shared, Ok(rows(n)));
        assert_eq!(rev(), before + 1);
    }
    let before = rev();
    let published = |port| {
        let mut list = rows(11);
        list[8].ports.push(Port { ip: None, private_port: 80, public_port: Some(port), protocol: "tcp".into() });
        list
    };
    update_inventory(shared, Ok(published(8000)));
    update_inventory(shared, Ok(published(8001)));
    assert_eq!(rev(), before + 2);
    update_inventory(shared, Err(err(Errc::Io, "offline")));
    update_inventory(shared, Err(err(Errc::Io, "offline")));
    assert_eq!(rev(), before + 3);
    update_inventory(shared, Ok(published(8001)));
    assert_eq!(rev(), before + 4);
}

#[tokio::test]
async fn hidden_polls_preserve_the_frame_but_update_scroll_and_pending_approvals() {
    let view = test_view(Pane::Inventory(Inventory::default()));
    let shared = &view.shared;
    update_inventory(shared, Ok(rows(10)));
    let mut painter = std::pin::pin!(paint_frames(shared.clone()));
    assert!(futures::poll!(painter.as_mut()).is_pending());
    assert!(shared.paint.try_lock().is_ok() && shared.state.locked().rendered.is_none());

    let mut frames = view.frames().unwrap();
    view.screenshot().await.unwrap();
    assert_eq!(frames.try_recv().unwrap().seq, 1);
    let mut list = rows(10);
    list[9].names[0] = "/new".into();
    update_inventory(shared, Ok(list));
    assert_eq!(shared.state.locked().rev, 1);
    view.screenshot().await.unwrap();
    let restart = |pressed| mouse(1, 943.0, ROW_Y + 20.0, pressed);
    view.plan_input(restart(true), false).await.unwrap();
    let pending = view.plan_input(restart(false), false).await.unwrap().unwrap();
    for (dy, seq) in [(ROW_HEIGHT, 5), (-ROW_HEIGHT, 6), (ROW_HEIGHT, 7)] {
        shared.scroll(&wheel(dy), seq);
    }
    let frame = tokio::select! {
        _ = &mut painter => panic!("painter stopped"),
        _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("missing scroll frame"),
        frame = frames.recv() => frame.unwrap(),
    };
    assert_eq!((frame.seq, frame.input_seq), (2, 7));
    let last = mouse(8, 943.0, ROW_Y + 8.0 * ROW_HEIGHT + 20.0, true);
    view.plan_input(last, false).await.unwrap();
    let release = mouse(9, 943.0, ROW_Y + 8.0 * ROW_HEIGHT + 20.0, false);
    assert!(view.plan_input(release, false).await.unwrap().unwrap().detail().contains("new"));

    drop(frames);
    let mut list = rows(11);
    list[9].names[0] = "/new".into();
    list.swap_remove(0);
    update_inventory(shared, Ok(list));
    assert_eq!(shared.state.locked().rev, 4);
    assert_eq!(view.approve(pending).await.unwrap_err().code, Errc::Conflict);
    let mut reconnected = view.frames().unwrap();
    view.request_keyframe().await.unwrap();
    let replay = reconnected.try_recv().unwrap();
    assert!(replay.keyframe);
    assert_eq!((replay.seq, replay.input_seq), (3, 7));
    assert_eq!(replay.captured_us, frame.captured_us);
    assert_eq!(replay.data, frame.data);
    update_inventory(shared, Ok(rows(2)));
    let state = shared.state.locked();
    let Pane::Inventory(inventory) = &state.pane else { unreachable!() };
    assert_eq!(inventory.page.offset, 0);
    assert_eq!(inventory.page.visible().len(), 2);
}

#[tokio::test]
async fn id_only_replacement_and_reordering_change_hits_at_publication_not_poll_time() {
    let view = test_view(Pane::Inventory(Inventory::default()));
    let shared = &view.shared;
    update_inventory(shared, Ok(rows(10)));
    view.screenshot().await.unwrap();
    let restart = |pressed| mouse(1, 943.0, ROW_Y + 20.0, pressed);
    let mut next = rows(10);
    next[0].id = "f".repeat(64).parse().unwrap();
    update_inventory(shared, Ok(next));
    view.plan_input(restart(true), false).await.unwrap();
    view.screenshot().await.unwrap();
    assert!(view.plan_input(restart(false), false).await.unwrap().is_none());
    view.plan_input(restart(true), false).await.unwrap();
    let mut reordered = rows(10);
    reordered.swap(0, 1);
    update_inventory(shared, Ok(reordered));
    view.screenshot().await.unwrap();
    assert!(view.plan_input(restart(false), false).await.unwrap().is_none());
}

#[test]
fn scrollback_bursts_repaint_when_the_oldest_visible_line_can_be_evicted() {
    for (burst, repaint, first) in [(72, false, "71"), (73, true, "71"), (74, true, "72"), (103, true, "101")] {
        let mut logs = LogView { status: LogStatus::Following, ..Default::default() };
        for line in 0..1998 { logs.text.push(format!("{line}\n").as_bytes()); }
        logs.text.scroll(-1898);
        let view = test_view(Pane::Logs(Box::new(logs)));
        update_logs(&view.shared, |logs| logs.text.push(&vec![b'\n'; burst]));
        let state = view.shared.state.locked();
        let Pane::Logs(logs) = &state.pane else { unreachable!() };
        assert_eq!(logs.text.visible().next(), Some(first));
        assert_eq!(state.rev != 0, repaint);
    }
}

#[tokio::test]
async fn anchored_appends_keep_wrapped_utf8_for_live_return_and_retry_still_works() {
    let view = test_view(Pane::Logs(Box::default()));
    let shared = &view.shared;
    update_logs(shared, |logs| logs.status = LogStatus::Following);
    update_logs(shared, |logs| logs.text.push(&[b'\n'; 50]));
    shared.scroll(&wheel(-5.0 * LINE_HEIGHT), 3);
    let before = shared.state.locked().rev;
    for chunk in format!("{}€", "x".repeat(usize::from(COLS))).as_bytes().chunks(1) {
        update_logs(shared, |logs| logs.text.push(chunk));
    }
    assert_eq!(shared.state.locked().rev, before);
    shared.scroll(&wheel(10.0 * LINE_HEIGHT), 4);
    {
        let state = shared.state.locked();
        let Pane::Logs(logs) = &state.pane else { unreachable!() };
        assert_eq!(logs.text.visible().last(), Some("€"));
    }
    shared.scroll(&wheel(-LINE_HEIGHT), 5);
    update_logs(shared, |logs| logs.status = LogStatus::Ended);
    assert_eq!(shared.state.locked().rev, before + 3);
    view.screenshot().await.unwrap();
    for pressed in [true, false] {
        view.plan_input(mouse(6, 1010.0, 24.0, pressed), false).await.unwrap();
    }
    let state = shared.state.locked();
    let Pane::Logs(logs) = &state.pane else { unreachable!() };
    assert!(logs.status == LogStatus::Connecting);
    assert_eq!(state.input_seq, 6);
}

#[test]
fn log_chunks_preserve_utf8_and_wrap_without_dropping_unfinished_lines() {
    let prefix = "x".repeat(usize::from(COLS) - 1);
    let input = format!("{prefix}🍕€é\r\nnext\nunfinished");
    let first = format!("{prefix}🍕");
    for chunk in 1..=7 {
        let mut log = LogText::default();
        for bytes in input.as_bytes().chunks(chunk) {
            log.push(bytes);
        }
        assert_eq!(log.visible().collect::<Vec<_>>(), [first.as_str(), "€é", "next", "unfinished"]);
    }
}

#[test]
fn log_scrollback_stays_put_during_appends_even_at_capacity() {
    let mut log = LogText::default();
    for i in 0..HISTORY {
        log.push(format!("line {i}\n").as_bytes());
    }
    log.scroll(-5);
    let scrolled: Vec<_> = log.visible().map(str::to_owned).collect();
    log.push(b"new line\n");
    assert!(log.visible().eq(scrolled.iter().map(String::as_str)));
    log.scroll(HISTORY as isize);
    assert_eq!(log.visible().nth(usize::from(ROWS) - 2), Some("new line"));
    log.scroll(-(HISTORY as isize));
    assert_eq!(log.visible().next(), Some("line 1"));
}

#[test]
fn a_click_cannot_switch_targets_between_press_and_release() {
    let id_a: ContainerId = "a".repeat(64).parse().unwrap();
    let id_b: ContainerId = "b".repeat(64).parse().unwrap();
    let row = |id: ContainerId, name: &str| ContainerSummary {
        id, names: vec![name.into()], image: "test".into(), state: "running".into(),
        status: "Up".into(), ports: Vec::new(),
    };
    let rows = Arc::new(vec![row(id_a, "/alpha"), row(id_b.clone(), "/beta")]);
    let mut state = State {
        pane: Pane::Inventory(Inventory::default()), rev: 0, input_seq: 0, feed: None, rendered: None,
        hits: Hits::Inventory(InventoryPage { rows: rows.clone(), offset: 0 }), press: [None, None],
    };
    let (x, y) = (943.0, ROW_Y + 20.0);
    assert!(state.click(x, y, true, false).is_none());
    state.hits = Hits::Inventory(InventoryPage { rows, offset: 1 });
    assert!(state.click(x, y, false, false).is_none());

    assert!(state.click(x, y, true, false).is_none());
    assert!(state.click(x, y, false, true).is_none());
    assert!(matches!(state.click(x, y, false, false),
        Some(Hit::Row { id, name, action: RowAction::Restart }) if id == id_b && name == "beta"));
}

#[test]
fn shell_input_obeys_the_attached_terminals_modes() {
    let mut terminal = terminal();
    let arrow = Input::Key { key: "ArrowUp".into(), code: "ArrowUp".into(), pressed: true, modifiers: Modifiers::default() };
    let paste = Input::Text { text: "first\r\nsecond\n".into() };
    assert_eq!(terminal_input(&arrow, terminal.screen()).unwrap().unwrap().as_ref(), b"\x1b[A");
    terminal.process(b"\x1b[?1h\x1b[?2004h");
    assert_eq!(terminal_input(&arrow, terminal.screen()).unwrap().unwrap().as_ref(), b"\x1bOA");
    assert_eq!(terminal_input(&paste, terminal.screen()).unwrap().unwrap().as_ref(), b"\x1b[200~first\rsecond\r\x1b[201~");
    let control = Input::Text { text: "private text\x1b[201~".into() };
    let error = terminal_input(&control, terminal.screen()).unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(!error.message.contains("private text"));
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_shell_always_asks_it_to_exit() {
    use super::super::engine::tests::{TestListener, socket::{expect, respond_json}, test_engine};
    use omgui_core_api::SurfaceMode;
    use serde_json::json;
    let mut runs = tokio::task::JoinSet::new();
    for _ in 0..32 {
        runs.spawn(async {
            let dir = tempfile::tempdir().unwrap();
            let (mut listener, path) = TestListener::bind(dir.path());
            let id: ContainerId = "a".repeat(64).parse().unwrap();
            let info = SurfaceInfo {
                uri: format!("surface://docker/exec/{id}").parse().unwrap(), name: "api".into(),
                width: 1, height: 1, mode: SurfaceMode::Pixel, mime: None,
            };
            let view = View::new(info, ViewKind::Shell(id.clone()), test_engine(path), Fonts::default());
            let server = async {
                let exec = "b".repeat(64);
                let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/containers/{id}/json")).await;
                respond_json(stream, "200 OK", json!({"Id": id})).await;
                let (stream, _, _) = expect(&mut listener, &format!("POST /v1.52/containers/{id}/exec")).await;
                respond_json(stream, "201 Created", json!({"Id": exec})).await;
                let (stream, _, _) = expect(&mut listener, &format!("GET /v1.52/exec/{exec}/json")).await;
                respond_json(stream, "200 OK", json!({"ContainerID": id, "Running": false, "ExitCode": null})).await;
                let (mut stream, _, _) = expect(&mut listener, &format!("POST /v1.52/exec/{exec}/start")).await;
                stream.write_all(b"HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n").await.unwrap();
                stream.flush().await.unwrap();
                stream
            };
            let attach = view.pending(0, "Open Docker shell", String::new(), Action::Attach { generation: 0 });
            let (attached, mut stream) = tokio::join!(view.approve(attach), server);
            attached.unwrap();
            view.close();
            let mut sent = Vec::new();
            let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut sent)).await;
            sent
        });
    }
    while let Some(sent) = runs.join_next().await {
        assert_eq!(sent.unwrap(), b"\x03\x04");
    }
}
