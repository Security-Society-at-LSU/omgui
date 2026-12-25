use super::*;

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
