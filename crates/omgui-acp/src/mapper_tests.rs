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
    let temp = tempfile::tempdir().unwrap();
    let config = SessionConfig { cwd: temp.path().into(), ..Default::default() };
    omgui_harness_runtime::check_legacy_todos(&w, root, X_PRIORITY, (X_PRIORITY, "high"), None, "done", |clear| {
        let mut mapper = AcpMapper::resume(&sink.dom(), &config).unwrap();
        let entries = if clear { json!([]) } else { json!([
            {"content": "Compile", "status": "completed"}, {"content": "Review", "status": "pending"}
        ]) };
        mapper.update(&w, &json!({"sessionUpdate": "plan", "entries": entries})).unwrap();
        sink.dom()
    });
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
fn failed_updates_during_an_interrupted_turn_only_cancel_calls_open_at_stop() {
    // (update before Stop, created before Stop, interrupt, updates after Stop, expected status)
    for (prior, created, interrupt, updates, expected) in [
        (None, true, true, &["failed"][..], CallStatus::Cancelled),
        (Some("in_progress"), true, true, &["failed"][..], CallStatus::Cancelled),
        (Some("in_progress"), true, true, &["failed", "failed"][..], CallStatus::Cancelled),
        (Some("in_progress"), true, true, &["failed", "in_progress"][..], CallStatus::Cancelled),
        (None, false, true, &["failed"][..], CallStatus::Error),
        (Some("failed"), true, true, &["failed"][..], CallStatus::Error),
        (Some("completed"), true, true, &["failed"][..], CallStatus::Done),
        (None, true, false, &["failed"][..], CallStatus::Error),
    ] {
        let (_temp, sink, mut mapper) = session();
        let w = DomWriter::new(&sink);
        mapper.prompt(&w, "p".into(), &Prompt::default()).unwrap();
        if created {
            mapper.update(&w, &json!({"sessionUpdate": "tool_call", "toolCallId": "t"})).unwrap();
        }
        if let Some(status) = prior {
            mapper.update(&w, &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": status, "content": [{"type":"content", "content":{"text":"before"}}]})).unwrap();
        }
        if interrupt {
            mapper.interrupt(&w).unwrap();
        }
        if !created {
            mapper.update(&w, &json!({"sessionUpdate": "tool_call", "toolCallId": "t"})).unwrap();
        }
        for (index, status) in updates.iter().enumerate() {
            let text = if index == 0 { "after" } else { "late" };
            mapper.update(&w, &json!({"sessionUpdate": "tool_call_update", "toolCallId": "t", "status": status, "content": [{"type":"content", "content":{"text":text}}]})).unwrap();
        }
        let call = &mapper.turn.calls["t"];
        let label = format!("{prior:?} {created} {interrupt} {updates:?}");
        assert_eq!(call.status, expected, "{label}");
        let dom = sink.dom();
        let results = dom.children_of_kind(call.node, E::Result).collect::<Vec<_>>();
        assert_eq!(results.len(), 1, "{label}");
        let result = results[0];
        assert_eq!(result.text, if matches!(prior, Some("completed" | "failed")) { "before" } else { "after" }, "{label}");
        assert_eq!(result.bool_attr(attr::IS_ERROR), Some(expected == CallStatus::Error), "{label}");
    }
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
