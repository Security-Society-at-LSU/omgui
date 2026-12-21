use omgui_journal::commands::latest_acp_commands;
use super::*;
use omgui_harness_runtime::insert_root;
use omgui_harness_runtime::SessionConfig;
use omgui_core::MemorySink;

#[test]
fn current_todos_promote_retained_legacy_acp_rows_without_touching_plan_rows() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let plan = w.insert(root, E::Todo, [(attr::ORIGIN, "plan"), (X_PRIORITY, "high")], "Plan note").unwrap();
    let ambiguous = w.insert(root, E::Todo, [(attr::STATE, "pending")], "Anonymous note").unwrap();
    let legacy = w.insert(root, E::Todo, [(X_PRIORITY, "high")], "Compile").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let config = SessionConfig { cwd: temp.path().into(), ..Default::default() };
    let resume = || AcpMapper::resume(&sink.dom(), &config).unwrap();
    let mut mapper = resume();
    mapper.update(&w, &json!({"sessionUpdate": "plan", "entries": [
        {"content": "Compile", "status": "completed"}, {"content": "Review", "status": "pending"}
    ]})).unwrap();

    let dom = sink.dom();
    let owned: Vec<_> = dom.children_of_kind(root, E::Todo).filter(|todo| todo.str_attr(attr::ORIGIN) == Some("harness")).collect();
    let [first, second] = owned.as_slice() else { panic!("expected two harness todos, got {}", owned.len()) };
    assert_eq!((first.id, first.str_attr(attr::STATE), first.attr(X_PRIORITY)), (legacy, Some("done"), None));
    assert_eq!(second.text, "Review");

    resume().update(&w, &json!({"sessionUpdate": "plan", "entries": []})).unwrap();
    let dom = sink.dom();
    let remaining: Vec<_> = dom.children_of_kind(root, E::Todo).map(|todo| (todo.id, todo.text.as_str())).collect();
    assert_eq!(remaining, [(plan, "Plan note"), (ambiguous, "Anonymous note")]);
}

fn session() -> (tempfile::TempDir, MemorySink, AcpMapper) {
    let sink = MemorySink::new();
    let temp = tempfile::tempdir().unwrap();
    let config = SessionConfig { session_id: "session".into(), cwd: temp.path().into(), ..Default::default() };
    let root = insert_root(&DomWriter::new(&sink), HARNESS, &config).unwrap();
    let mapper = AcpMapper::new(root, &config).unwrap();
    (temp, sink, mapper)
}

#[test]
fn legacy_models_take_precedence_and_only_the_active_model_lists_efforts() {
    let (_temp, sink, mut mapper) = session();
    let w = DomWriter::new(&sink);
    let offered = json!({
        "models": {"currentModelId": "a", "availableModels": [{"modelId": "a"}, {"modelId": "b", "name": "Beta"}]},
        "configOptions": [
            {"id": "model", "type": "select", "options": [{"value": "other"}]},
            {"id": "thought_level", "type": "select", "options": [{"value": "high"}]}
        ]
    });
    mapper.response(&w, "init", Ok(&offered)).unwrap();
    mapper.model_changed(&w, "a").unwrap();
    let models = crate::offered_models(&mapper, "fixture").unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].name, "a");
    assert_eq!(models[0].efforts, ["high"]);
    assert!(models[1].efforts.is_empty());
    assert_eq!((models[1].provider.as_str(), models[1].name.as_str()), ("fixture", "Beta"));
}

#[test]
fn tool_call_update_completes_the_original_call() {
    let (_temp, sink, mut mapper) = session();
    let w = DomWriter::new(&sink);
    mapper.prompt(&w, "p".into(), &Prompt::default()).unwrap();
    mapper.update(&w, &json!({"sessionUpdate": "tool_call", "toolCallId": "t"})).unwrap();
    let node = mapper.turn.calls["t"].node;
    let text = |value: &str| json!({"type":"content", "content":{"text":value}});
    let location = json!({"type":"location", "path":"tests.rs"});
    mapper.update(&w, &json!({"sessionUpdate":"tool_call_update", "toolCallId":"t", "status":"completed",
        "content":[text("first"), location, text("second")], "rawOutput":"fallback"})).unwrap();
    let call = &mapper.turn.calls["t"];
    assert_eq!((call.node, call.status), (node, CallStatus::Done));
    let dom = sink.dom();
    assert_eq!(dom.children_of_kind(node, E::Result).next().unwrap().text, "first\nsecond");
    let ext = dom.children_of_kind(node, E::Ext).next().unwrap();
    assert_eq!(serde_json::from_str::<Json>(&ext.text).unwrap(), location);
}

#[test]
fn advertised_commands_are_read_and_later_updates_remove_them() {
    let (_temp, sink, mut mapper) = session();
    let w = DomWriter::new(&sink);
    assert_eq!(latest_acp_commands(&sink.dom()), None);

    let mut advertise = |commands: Vec<Json>| {
        mapper.update(&w, &json!({"sessionUpdate": "available_commands_update", "availableCommands": commands})).unwrap();
    };
    let modern = json!({"name": "modern-web-guidance", "description": "Modern web guidance", "input": {"hint": "url"}});
    let chrome = json!({"name": "chrome-extensions"});
    advertise(vec![modern.clone(), chrome.clone(), json!({"description": "an advertisement without a name"})]);
    assert_eq!(latest_acp_commands(&sink.dom()), Some(vec![modern, chrome]));

    let updated = json!({"name": "chrome-extensions", "description": "Chrome extensions"});
    advertise(vec![updated.clone()]);
    assert_eq!(latest_acp_commands(&sink.dom()), Some(vec![updated]));

    advertise(Vec::new());
    assert_eq!(latest_acp_commands(&sink.dom()), Some(Vec::new()), "an empty advertisement removes every earlier command");
}

#[test]
fn a_replayed_command_advertisement_survives_session_load_but_history_does_not() {
    let (_temp, sink, mut mapper) = session();
    let w = DomWriter::new(&sink);
    mapper.load("native-1");
    mapper.session_update(&w, &json!({"sessionId": "native-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "history"}}})).unwrap();
    mapper.session_update(&w, &json!({"sessionId": "native-1", "update": {"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "resume"}]}})).unwrap();

    let dom = sink.dom();
    let added: Vec<_> = dom.children(mapper.root()).map(|node| (node.kind, node.str_attr(attr::TYPE))).collect();
    assert_eq!(added, [(E::Ext, Some(COMMANDS))], "the replay only retains the command inventory");
    assert_eq!(latest_acp_commands(&dom), Some(vec![json!({"name": "resume"})]));
}
