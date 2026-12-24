use omgui_core::DomEdit;
use super::*;
use omgui_core::MemorySink;
use proptest::prelude::*;

impl Mapper {
    pub(crate) fn fixture<'a>(w: DomWriter<'a>, session_id: &str) -> (DomWriter<'a>, Self) {
        let config = SessionConfig { session_id: session_id.into(), ..SessionConfig::default() };
        (w, Self::start(&config, "thread", None, &w).unwrap())
    }

    pub(crate) fn notify(&mut self, w: &DomWriter, method: &str, params: Json) {
        self.handle(None, method, params, w).unwrap();
    }
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn handles_arbitrary_messages(
        (request, method) in prop_oneof![
            (0..REQUESTS.len()).prop_map(|i| (true, REQUESTS[i].0.to_owned())),
            (0..NOTIFICATIONS.len()).prop_map(|i| (false, NOTIFICATIONS[i].0.to_owned())),
            (any::<bool>(), any::<String>()),
        ],
        params in omgui_harness::testing::arbitrary_json(),
    ) {
        let sink = MemorySink::new();
        let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
        let _ = mapper.handle(request.then(|| json!(1)), &method, params, &w);
    }
}

#[test]
fn current_todos_replace_only_codex_owned_rows_after_attach() {
    let sink = MemorySink::new();
    let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
    let root = mapper.ledger.session;
    let plan = w.insert(root, E::Todo, [(attr::ORIGIN, "plan")], "Plan note").unwrap();
    let ambiguous = w.insert(root, E::Todo, [(attr::STATE, "pending")], "Anonymous note").unwrap();
    mapper.notify(&w, "turn/plan/updated", json!({"plan": [
        {"step": "Compile", "status": "inProgress"}, {"step": "Review", "status": "pending"}
    ]}));
    let dom = sink.dom();
    let [first, surplus] = dom.children_of_kind(root, E::Todo)
        .filter(|todo| todo.str_attr(attr::ORIGIN) == Some("harness"))
        .map(|todo| todo.id).collect::<Vec<_>>().try_into().unwrap();

    let mut mapper = Mapper::attach(&dom, &w).unwrap();
    mapper.notify(&w, "turn/plan/updated", json!({"plan": [{"step": "Compile", "status": "completed"}]}));
    mapper.notify(&w, "turn/plan/updated", json!({}));
    let dom = sink.dom();
    assert_eq!(dom.get(first).unwrap().str_attr(attr::STATE), Some("done"));
    assert!(!dom.contains(surplus));
    mapper.notify(&w, "turn/plan/updated", json!({"plan": []}));
    let dom = sink.dom();
    let remaining: Vec<_> = dom.children_of_kind(root, E::Todo).map(|todo| (todo.id, todo.text.as_str())).collect();
    assert_eq!(remaining, [(plan, "Plan note"), (ambiguous, "Anonymous note")]);
}

#[test]
fn retry_notice_updates_until_codex_resumes_output_or_finishes() {
    let sink = MemorySink::new();
    let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
    let report_retry = |mapper: &mut Mapper, turn, message| {
        mapper.notify(&w, "error", json!({"turnId":turn,"willRetry":true,"error":{"message":message}}));
    };
    let retries = || sink.with_dom(|dom| dom.iter().filter(|n| n.str_attr(attr::TYPE) == Some("retry"))
        .map(|n| n.text.clone()).collect::<Vec<_>>());

    mapper.notify(&w, "turn/started", json!({"turn":{"id":"turn"}}));
    assert_eq!(mapper.turn_id.as_deref(), Some("turn"));
    mapper.notify(&w, "turn/completed", json!({"turn":{"id":"old","status":"completed"}}));
    mapper.notify(&w, "thread/tokenUsage/updated", json!({"turnId":"old","tokenUsage":{"last":{"inputTokens":10}}}));
    assert_eq!(mapper.ledger.state(), SessionState::Running);
    mapper.notify(&w, "item/started", json!({"turnId":"turn","item":{"id":"reply","type":"agentMessage"}}));
    report_retry(&mut mapper, "turn", "Reconnecting… 1/3");
    report_retry(&mut mapper, "turn", "Reconnecting… 2/3");
    report_retry(&mut mapper, "previous-turn", "Stale error");
    mapper.notify(&w, "thread/tokenUsage/updated", json!({"turnId":"turn","tokenUsage":{"last":{}}}));
    assert_eq!(retries(), ["Reconnecting… 2/3"]);

    mapper.notify(&w, "item/agentMessage/delta", json!({"turnId":"turn","itemId":"reply","delta":"I found it."}));
    assert!(retries().is_empty());

    report_retry(&mut mapper, "turn", "Connection interrupted again");
    mapper.notify(&w, "turn/completed", json!({"turn":{"id":"turn","status":"failed","error":{"message":"Retries exhausted"}}}));
    assert!(retries().is_empty());
    assert!(sink.dom().iter().any(|n| n.str_attr(attr::TYPE) == Some("error") && n.text == "Retries exhausted"));
    assert!(!sink.dom().iter().any(|n| n.kind == E::Usage));

    mapper.begin_turn(&Prompt::default(), &w).unwrap();
    let pending = mapper.ledger.turn().unwrap().node;
    mapper.notify(&w, "turn/started", json!({"turn":{"id":"next"}}));
    assert_eq!(mapper.steer_turn(pending).unwrap(), "next");
}

#[test]
fn completed_messages_and_commands_reconcile_content_not_byte_counts() {
    for (delta, final_text, expected) in [
        ("cat", Some("dog"), "dog"), ("é", Some("ø"), "ø"), ("old", Some("longer"), "longer"),
        ("keep", Some("keep"), "keep"), ("keep", None, "keep"), ("clear", Some(""), ""),
    ] {
        let sink = MemorySink::new();
        let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
        for (kind, method, field) in [
            ("agentMessage", "item/agentMessage/delta", "text"),
            ("commandExecution", "item/commandExecution/outputDelta", "aggregatedOutput"),
        ] {
            let mut item = json!({"id":kind, "type":kind});
            mapper.notify(&w, "item/started", json!({"turnId":"t","item":item}));
            mapper.notify(&w, method, json!({"turnId":"t","itemId":kind,"delta":delta}));
            if let Some(text) = final_text { item[field] = json!(text); }
            mapper.notify(&w, "item/completed", json!({"turnId":"t","item":item}));
        }
        let patches = sink.patches();
        let corrections = patches.iter().filter(|p| matches!(&p.op, omgui_core_api::Op::Set { name, .. } if name == omgui_core_api::schema::TEXT)).count();
        assert_eq!(corrections, if delta == expected { 0 } else { 2 });
        let mut replay = Dom::new();
        for patch in &patches { replay.apply(patch).unwrap(); }
        assert_eq!(sink.dom(), replay);
        for kind in [E::Message, E::Result] {
            assert_eq!(replay.iter().find(|n| n.kind == kind).unwrap().text, expected);
        }
    }
}

#[test]
fn duplicate_tool_starts_keep_one_call_and_mixed_results_retain_metadata() {
    let sink = MemorySink::new();
    let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
    let params = json!({"item":{"id":"lookup","type":"mcpToolCall","result":{"content":[{"text":"one"},{"z":1,"a":2}]}}});
    for event in ["item/started", "item/started", "item/completed"] {
        mapper.notify(&w, event, params.clone());
    }
    let dom = sink.dom();
    assert_eq!(dom.iter().filter(|node| node.kind == E::Call).count(), 1);
    assert_eq!(dom.iter().find(|node| node.kind == E::Result).unwrap().text, r#"[{"text":"one"},{"a":2,"z":1}]"#);
}
