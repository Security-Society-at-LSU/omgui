use super::*;
use omgui_core::MemorySink;

fn setup(sink: &MemorySink) -> (DomWriter<'_>, Mapper) {
    let w = DomWriter::new(sink);
    let config = SessionConfig { session_id: "session".into(), ..SessionConfig::default() };
    (w, Mapper::start(&w, &config, json!({"id": "native"})).unwrap())
}

#[test]
fn resumed_questions_send_one_reply_in_original_order() {
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.begin_turn(&w, "u", &Prompt::default()).unwrap();
    let ask = json!({"type":"question.asked","properties":{"id":"q","sessionID":"native","questions":[{"question":"A"},{"question":"B"}]}});
    for event in [
        json!({"type":"session.created","properties":{"info":{"id":"child","parentID":"native"}}}),
        json!({"type":"session.idle","properties":{"sessionID":"child"}}),
        json!({"type":"permission.asked","properties":{"sessionID":"foreign","id":"q","permission":"bash"}}),
        ask.clone(),
        json!({"type":"question.rejected","properties":{"sessionID":"foreign","requestID":"q"}}),
    ] {
        mapper.apply_event(&w, serde_json::from_value(event).unwrap()).unwrap();
    }
    assert_eq!(mapper.state(), SessionState::Waiting);
    let nodes = sink.dom().waiting_decisions().map(|n| n.id).collect::<Vec<_>>();
    let [a, b] = nodes[..] else { panic!("expected two questions") };
    let answer = |value: &str| Answer { values: vec![value.into()], ..Answer::default() };
    assert!(mapper.plan_reply(b, &answer("second")).unwrap().is_none());
    mapper.record_answer(&w, b, &answer("second")).unwrap();
    let mut resumed = Mapper::from_dom(&sink.dom()).unwrap();
    resumed.apply_event(&w, serde_json::from_value(ask).unwrap()).unwrap();
    let reply = resumed.plan_reply(a, &answer("first")).unwrap().unwrap();
    assert_eq!(reply.path, "/question/q/reply");
    assert_eq!(reply.body, Some(json!({"answers":[["first"],["second"]]})));
    resumed.record_answer(&w, a, &answer("first")).unwrap();
    assert_eq!(sink.dom().waiting_decisions().len(), 0);
}

#[test]
fn current_todos_promote_retained_legacy_opencode_rows_without_touching_plan_rows() {
    let sink = MemorySink::new();
    let (w, initial) = setup(&sink);
    let root = initial.root();
    let plan = w.insert(root, K::Todo, [(attr::ORIGIN, "plan"), (X_PRIORITY, "high")], "Plan note").unwrap();
    let ambiguous = w.insert(root, K::Todo, [(attr::STATE, "pending")], "Anonymous note").unwrap();
    let legacy = w.insert(root, K::Todo, [(X_STATUS, "blocked"), (attr::STATE, "pending")], "Compile").unwrap();
    let update = |mapper: &mut Mapper, todos: Json| {
        let event = serde_json::from_value(json!({"type": "todo.updated", "properties": {"sessionID": "native", "todos": todos}})).unwrap();
        mapper.apply_event(&w, event).unwrap();
    };
    let mut mapper = Mapper::from_dom(&sink.dom()).unwrap();
    update(&mut mapper, json!([{"content": "Compile", "status": "blocked"}, {"content": "Review", "status": "pending"}]));

    let dom = sink.dom();
    let owned: Vec<_> = dom.children_of_kind(root, K::Todo).filter(|todo| todo.str_attr(attr::ORIGIN) == Some("harness")).collect();
    let [first, second] = owned.as_slice() else { panic!("expected two harness todos, got {}", owned.len()) };
    assert_eq!((first.id, first.str_attr(attr::STATE), first.attr(X_STATUS)), (legacy, Some("blocked"), None));
    assert_eq!(second.text, "Review");

    update(&mut Mapper::from_dom(&dom).unwrap(), json!([]));
    let dom = sink.dom();
    let remaining: Vec<_> = dom.children_of_kind(root, K::Todo).map(|todo| (todo.id, todo.text.as_str())).collect();
    assert_eq!(remaining, [(plan, "Plan note"), (ambiguous, "Anonymous note")]);
}

#[test]
fn resumed_tool_updates_reconcile_existing_input_and_result_in_place() {
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.message_updated(&w, json!({"id":"u","role":"user"})).unwrap();
    mapper.message_updated(&w, json!({"id":"m","role":"assistant","parentID":"u"})).unwrap();
    let part = |input, output| json!({"type":"tool","id":"p","messageID":"m","tool":"lookup","callID":"c",
        "state":{"status":"completed","input":{"key":input},"output":output,"time":{"start":1,"end":2}}});
    mapper.part_updated(&w, part("a", "one")).unwrap();
    let before = sink.dom();
    let id = |kind| before.iter().find(|n| n.kind == kind).unwrap().id;
    let (input, result) = (id(K::Input), id(K::Result));
    let mut mapper = Mapper::from_dom(&before).unwrap();
    mapper.part_updated(&w, part("a", "one")).unwrap();
    assert_eq!(sink.with_dom(Dom::seq), before.seq());
    mapper.part_updated(&w, part("b", "one more")).unwrap();
    let dom = sink.dom();
    assert_eq!(dom.get(input).unwrap().text, r#"{"key":"b"}"#);
    assert_eq!(dom.get(result).unwrap().text, "one more");
    assert!(sink.patches().iter().any(|p| p.node == result && matches!(&p.op, omgui_core_api::Op::Append { text } if text == " more")));
}

#[test]
fn pending_tool_preserves_structured_input_beside_the_raw_fragment() {
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.message_updated(&w, json!({"id":"u","role":"user"})).unwrap();
    mapper.part_updated(&w, json!({"id":"p","messageID":"u","type":"tool","callID":"a","tool":"task","state":{
        "status":"pending", "input":{"description":"review"}, "raw":"{", "metadata":{"sessionId":"child"}
    }})).unwrap();
    let dom = sink.dom();
    let call = dom.iter().find(|n| n.kind == K::Call).unwrap();
    assert_eq!(dom.children_of_kind(call.id, K::Input).next().unwrap().text, "{");
    assert_eq!(dom.children_of_kind(call.id, K::Job).next().unwrap().str_attr(attr::TITLE), Some("review"));
    assert_eq!(parse_object(call.str_attr(X_OC).unwrap()).unwrap(), json!({"state":{"status":"pending","input":{"description":"review"},"metadata":{"sessionId":"child"}}}));
}
