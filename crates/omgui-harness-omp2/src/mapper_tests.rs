use super::*;
use omgui_harness_runtime::insert_root;
use omgui_harness_runtime::SessionConfig;
use omgui_core::MemorySink;
use omgui_journal::todo::current_todos;
use serde_json::json;

#[test]
fn current_todos_keep_wire_identity_and_map_blocked_distinctly() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let legacy = w.insert(root, K::Todo, [(HANDLE_ATTR, 3_i64)], "Before").unwrap();
    let plan = w.insert(root, K::Todo, [(HANDLE_ATTR, Value::Int(4)), (attr::ORIGIN, "plan".into())], "Plan note").unwrap();
    let mut mapper = Omp2Mapper::from_dom(&sink.dom());
    let snapshot = json!({"kind": "snapshot@1", "data": {"high_water": 4, "nodes": [
        {"handle": 1, "parent": null, "node": {"tag": "session", "kids": [2]}},
        {"handle": 2, "parent": 1, "node": {"tag": "todo", "kids": [3, 4]}},
        {"handle": 3, "parent": 2, "node": {"tag": "item", "props": [["label", "Compile"], ["status", "blocked"]]}},
        {"handle": 4, "parent": 2, "node": {"tag": "item", "props": [["label", "Review"], ["status", "pending"]]}}
    ]}});
    mapper.input(&w, Input::Dom(serde_json::from_value(snapshot).unwrap())).unwrap();

    let dom = sink.dom();
    let todos: Vec<_> = current_todos(&dom).into_iter().map(|todo| (todo.text.as_str(), todo.str_attr(attr::STATE), todo.str_attr(attr::ORIGIN))).collect();
    assert_eq!(todos, [("Compile", Some("blocked"), None), ("Review", Some("pending"), Some("harness"))]);
    assert_eq!(dom.get(legacy).unwrap().text, "Compile");
    assert_eq!(dom.get(plan).unwrap().text, "Plan note");
}

#[test]
fn nested_todos_move_and_disappear_as_a_group_among_session_children() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let mut mapper = Omp2Mapper::new(root);
    let mut patch = |ops| {
        mapper.input(&w, serde_json::from_value(json!({"kind": "patch@1", "data": {"ops": ops}})).unwrap()).unwrap();
        sink.dom().children(root).map(|n| n.int_attr(HANDLE_ATTR).unwrap()).collect::<Vec<_>>()
    };
    let order = patch(json!([
        ["ins", 3, null, {"tag": "turn", "props": [["id", "t1"]]}],
        ["ins", 5, null, {"tag": "user", "props": [["text", "hi"]]}],
        ["ins", 2, null, {"tag": "todo"}],
        ["ins", 7, null, {"tag": "item", "props": [["label", "Review"], ["status", "pending"]]}],
        ["ins", 7, null, {"tag": "item", "props": [["label", "Compile"], ["status", "pending"]]}]
    ]));
    assert_eq!(order, [9, 8, 5, 4]);
    assert_eq!(patch(json!([["mv", 7, 1, 3]])), [5, 9, 8, 4]);
    assert_eq!(patch(json!([["rm", 7]])), [5, 4]);
    let invalid = json!({"kind": "patch@1", "data": {"ops": [["mv", 1, 3, null]]}});
    assert!(mapper.input(&w, serde_json::from_value(invalid).unwrap()).is_err());
    assert_eq!(sink.dom().children(root).count(), 2);
}

#[test]
fn replay_reuses_the_turn_and_message_and_resumes_from_snapshot_stream_text() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let snapshot = |text: &str| json!({"kind": "snapshot@1", "data": {"high_water": 6, "nodes": [
        {"handle": 1, "parent": null, "node": {"tag": "session", "kids": [3]}},
        {"handle": 3, "parent": 1, "node": {"tag": "body", "kids": [4]}},
        {"handle": 4, "parent": 3, "node": {"tag": "turn", "props": [["id", "t1"]], "kids": [5]}},
        {"handle": 5, "parent": 4, "node": {"tag": "assistant", "kids": [6]}},
        {"handle": 6, "parent": 5, "node": {"tag": "assistant-content", "props": [["kind", "text"], ["text", ""]]}}
    ], "streams": [{"sid": 7, "node": 6, "prop": "text", "text": text}]}});
    Omp2Mapper::new(root).input(&w, serde_json::from_value(snapshot("Hel")).unwrap()).unwrap();
    let dom = sink.dom();
    let turn = dom.children_of_kind(root, K::Turn).next().unwrap().id;
    let message = dom.children_of_kind(turn, K::Message).next().unwrap();
    assert_eq!(message.text, "Hel");

    let mut resumed = Omp2Mapper::from_dom(&dom);
    let mut replay = snapshot("Hello");
    let block = &mut replay["data"]["nodes"][4]["node"];
    block["tag"] = json!("tool:assistant-content");
    block["props"][1][0] = json!("custom:text");
    replay["data"]["streams"][0]["prop"] = json!("custom:text");
    for event in [
        replay,
        json!({"kind": "stream@1", "sid": 7, "op": "append", "text": "!"}),
        json!({"kind": "stream@1", "sid": 7, "op": "close"}),
    ] {
        resumed.input(&w, serde_json::from_value(event).unwrap()).unwrap();
    }
    let dom = sink.dom();
    assert_eq!(dom.root().unwrap().children, [turn]);
    let messages = dom.children(turn).map(|n| (n.id, n.text.as_str(), n.str_attr(attr::STATUS))).collect::<Vec<_>>();
    assert_eq!(messages, [(message.id, "Hello!", Some("done"))]);
}
