use super::*;
use omgui_core::MemorySink;
use omgui_core_api::{Draft, PatchSink};
use omgui_harness::testing::vote;

impl Mapper {
    fn test_frame(&mut self, w: &DomWriter, frame: Json) {
        self.apply(Input::Frame(Incoming::from_json(frame)), w).unwrap();
    }
}

fn setup() -> (MemorySink, Mapper) {
    let sink = MemorySink::new();
    let attrs: Vec<(&str, Value)> = vec![(attr::ID, "s1".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "n1".into()), (attr::CREATED, 1_i64.into())];
    let session = sink.commit(Draft::insert(omgui_core_api::DOCUMENT, K::Session, attrs, "")).unwrap().node;
    (sink, Mapper::new(session))
}

fn check_message(dom: &omgui_core_api::Dom, text: &str, id: &str, output: i64) {
    let node = dom.iter().find(|node| node.kind == K::Message && node.text == text).unwrap();
    assert_eq!(node.str_attr(attr::ID), Some(id));
    assert_eq!(node.str_attr(attr::STATUS), Some("done"));
    let usage = dom.children_of_kind(node.id, K::Usage).next().unwrap();
    assert_eq!(usage.int_attr(attr::OUTPUT_TOKENS), Some(output));
}

#[test]
fn late_text_and_usage_follow_the_message_not_the_content_index() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let update = |id: &str, event: Json| json!({
        "type":"message_update","messageId":id,"message":{"role":"assistant"},"assistantMessageEvent":event
    });
    let end = |id: &str, output: i64| json!({
        "type":"message_end","messageId":id,"message":{"role":"assistant","usage":{"output":output}}
    });
    for frame in [
        update("m", json!({"type":"text_start","contentIndex":0})),
        update("m", json!({"type":"text_delta","contentIndex":0,"delta":"draft"})),
        update("m:2", json!({"type":"text_start","contentIndex":0})),
        end("m", 3),
        update("m:2", json!({"type":"text_delta","contentIndex":0,"delta":"second"})),
        update("m", json!({"type":"text_end","contentIndex":0,"content":"corrected"})),
        update("m:2", json!({"type":"done"})),
        end("m:2", 5),
        update("m", json!({"type":"text_start","contentIndex":0})),
        update("m", json!({"type":"text_end","contentIndex":0,"content":"again"})),
        update("m", json!({"type":"done"})),
        end("m", 7),
    ] {
        mapper.test_frame(&w, frame);
    }
    mapper.settle(&w).unwrap();
    let dom = sink.dom();
    for (text, id, output) in [("corrected", "m", 3), ("second", "m:2", 5), ("again", "m", 7)] {
        check_message(&dom, text, id, output);
    }
}

#[test]
fn anonymous_start_binds_to_the_first_tagged_continuation() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.assistant(&w, &AssistantEvent::TextStart { content_index: 0 }, None).unwrap();
    for (id, delta) in [(None, "a"), (Some("m"), "b"), (Some("other"), "wrong"), (None, "c")] {
        mapper.assistant(&w, &AssistantEvent::TextDelta { content_index: 0, delta: delta.into() }, id).unwrap();
    }
    assert!(sink.dom().iter().any(|node| node.kind == K::Message && node.text == "abc"));
    mapper.assistant(&w, &AssistantEvent::TextEnd { content_index: 0, content: "corrected".into() }, Some("m")).unwrap();
    mapper.message_end(&w, &json!({"role":"assistant","usage":{"output":3}}), Some("m")).unwrap();
    check_message(&sink.dom(), "corrected", "m", 3);
}

#[test]
fn restarting_a_message_slot_retires_older_late_corrections() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    for delta in ["first", "second", "third"] {
        mapper.assistant(&w, &AssistantEvent::TextStart { content_index: 0 }, Some("m")).unwrap();
        mapper.assistant(&w, &AssistantEvent::TextDelta { content_index: 0, delta: delta.into() }, Some("m")).unwrap();
        mapper.message_end(&w, &json!({"role":"assistant"}), Some("m")).unwrap();
    }
    for content in ["corrected", "duplicate"] {
        mapper.assistant(&w, &AssistantEvent::TextEnd { content_index: 0, content: content.into() }, Some("m")).unwrap();
    }
    let dom = sink.dom();
    for text in ["first", "second", "corrected"] {
        assert!(dom.iter().any(|node| node.kind == K::Message && node.text == text));
    }
}

#[test]
fn terminal_events_settle_only_still_streaming_blocks() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    for id in ["aborted", "failed", "unfinished"] {
        mapper.assistant(&w, &AssistantEvent::TextStart { content_index: 0 }, Some(id)).unwrap();
        match id {
            "aborted" => mapper.message_end(&w, &json!({"role":"assistant","stopReason":"aborted"}), Some(id)).unwrap(),
            "failed" => mapper.assistant(&w, &AssistantEvent::Error, Some(id)).unwrap(),
            _ => mapper.finish(&w, TurnStatus::Done).unwrap(),
        }
    }
    let dom = sink.dom();
    for (id, status) in [("aborted", "cancelled"), ("failed", "error"), ("unfinished", "done")] {
        let node = dom.iter().find(|node| node.str_attr(attr::ID) == Some(id)).unwrap();
        assert_eq!(node.str_attr(attr::STATUS), Some(status));
    }
}

#[test]
fn only_live_evidence_breaks_a_tie_between_reused_run_ids() {
    let (sink, mut mapper) = setup();
    let mut send = |ts, frame| mapper.test_frame(&DomWriter::new(&sink).at(ts), frame);
    for owner in ["a", "b"] {
        send(1, json!({"type":"subagent_lifecycle","payload":{
            "id":"shared","agent":"worker","index":0,"status":"started","parentToolCallId":owner
        }}));
    }
    let progress = |owner: Option<&str>, status, text| json!({"type":"subagent_progress","payload":{
        "index":0,"parentToolCallId":owner,"progress":{"id":"shared","status":status,"description":text}
    }});
    send(2, progress(Some("a"), "running", "first"));
    send(3, progress(None, "running", "newest"));
    send(4, progress(None, "unknown", "unsupported"));
    send(4, progress(None, "completed", "ambiguous"));
    send(5, json!({"type":"subagent_lifecycle","payload":{"id":"shared","agent":"worker","index":0,"status":"failed"}}));
    let dom = sink.dom();
    let mut cards: Vec<_> = dom.iter().filter(|n| n.kind == K::Job).collect();
    cards.sort_by_key(|n| n.id);
    assert_eq!(cards.len(), 2);
    assert!(cards.iter().all(|n| n.str_attr(attr::STATUS) == Some("running")));
    assert_eq!(RunDetails::from_job(cards[0]).unwrap().description.as_deref(), Some("newest"));
    assert_eq!(RunDetails::from_job(cards[1]).unwrap().description, None);
}

#[test]
fn progress_history_survives_sparse_task_results_until_explicitly_cleared() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "t", "task", None, None).unwrap();
    let tick = |progress: Json| json!({"type":"subagent_progress","payload":{
        "agent":"worker","parentToolCallId":"t","progress":progress
    }});
    mapper.test_frame(&w, tick(json!({"id":"a","status":"pending","recentOutput":["line"],"recentTools":[{"tool":"read"}]})));
    let details = || sink.with_dom(|dom| RunDetails::from_job(dom.iter().find(|n| n.kind == K::Job).unwrap()).unwrap());
    assert_eq!(details().pending, Some(true));
    mapper.test_frame(&w, tick(json!({"id":"a","status":"running","currentTool":"grep"})));
    let result = json!({"details":{"results":[{"id":"a","output":"partial"}]}});
    mapper.tool_update(&w, "t", None, Some(&result)).unwrap();
    let d = details();
    assert_eq!(d.current_tool.unwrap().name, "grep");
    assert_eq!(d.result.unwrap().output.as_deref(), Some("partial"));
    assert_eq!(d.recent_output, ["line"]);
    assert_eq!(d.recent_tools[0].name, "read");
    mapper.test_frame(&w, tick(json!({"id":"a","recentOutput":[],"recentTools":[]})));
    let d = details();
    assert!(d.recent_output.is_empty() && d.recent_tools.is_empty());
}

#[test]
fn shutdown_settles_the_worker_and_its_open_delegate_together() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.ensure_turn(&w.at(9)).unwrap();
    mapper.test_frame(&w.at(10), json!({
        "type":"subagent_progress","payload":{"agent":"worker","progress":{"id":"a","currentTool":"delegate"}}
    }));
    mapper.worker_delegate(&w.at(11), &json!({"id":"a","event":{
        "type":"tool_execution_start","toolName":"mcp__loa__delegate","toolCallId":"c","args":{}
    }})).unwrap();
    mapper.settle(&w.at(12)).unwrap();
    let dom = sink.dom();
    for kind in [K::Job, K::Call] {
        let node = dom.iter().find(|n| n.kind == kind).unwrap();
        assert_eq!(node.str_attr(attr::STATUS), Some("cancelled"));
        assert_eq!(node.int_attr(attr::ENDED), Some(12));
        assert_eq!(node.str_attr(attr::CURRENT_TOOL), None);
    }
}

#[test]
fn shell_job_references_its_tool_call() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "run", "bash", None, None).unwrap();
    let dom = sink.dom();
    let call = dom.iter().find(|node| node.kind == K::Call).unwrap();
    let job = dom.iter().find(|node| node.kind == K::Job).unwrap();
    assert_eq!(job.attr(attr::CALL), Some(&Value::from(call.id)));
    for command in ["pwd", "ls"] {
        let args = json!({"command":command});
        mapper.tool_update(&w, "run", Some(&args), None).unwrap();
        let snapshot = sink.dom();
        assert_eq!(snapshot.children_of_kind(call.id, K::Input).next().unwrap().text, args.to_string());
        mapper.tool_update(&w, "run", Some(&args), None).unwrap();
        assert_eq!(sink.with_dom(omgui_core_api::Dom::seq), snapshot.seq());
    }
}

fn select(mapper: &mut Mapper, sink: &MemorySink, id: &str, title: &str, options: &[&str]) -> NodeId {
    mapper.test_frame(&DomWriter::new(sink), json!({
        "type": "extension_ui_request", "id": id, "method": "select", "title": title, "options": options,
    }));
    mapper.open.decisions[id]
}

#[test]
fn tool_approval_links_only_an_exact_unique_running_call() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "first", "delegate", None, None).unwrap();
    let first = mapper.open.calls["first"];
    let approval = |mapper: &mut Mapper, id: &str, title: &str| {
        let node = select(mapper, &sink, id, title, &["Approve", "Deny"]);
        sink.with_dom(|dom| dom.get(node).unwrap().attr(attr::CALL).cloned())
    };
    assert_eq!(approval(&mut mapper, "exact", "Allow tool: delegate\nArguments: {}"), Some(first.into()));
    assert_eq!(approval(&mut mapper, "wrong", "Allow tool: delegate_extra"), None);
    assert_eq!(approval(&mut mapper, "embedded", "Question\nAllow tool: delegate"), None);
    mapper.tool_start(&w, "second", "delegate", None, None).unwrap();
    assert_eq!(approval(&mut mapper, "ambiguous", "Allow tool: delegate"), None);
    mapper.tool_end(&w, "first", None, false).unwrap();
    mapper.tool_end(&w, "second", None, false).unwrap();
    assert_eq!(approval(&mut mapper, "closed", "Allow tool: delegate"), None);
}

#[test]
fn file_approvals_name_the_target_only_when_uniquely_linked() {
    use omgui_session::decision::Decision;

    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let start = |mapper: &mut Mapper, id: &str, name: &str, args: Option<Json>| {
        let mut frame = json!({"type":"tool_execution_start","toolCallId":id,"toolName":name});
        if let Some(args) = args { frame["args"] = args; }
        mapper.test_frame(&w, frame);
    };
    let decision = |mapper: &mut Mapper, id: &str, title: &str, options: &[&str]| {
        let node_id = select(mapper, &sink, id, title, options);
        sink.with_dom(|dom| Decision::from_node(dom, dom.get(node_id).unwrap()).unwrap())
    };

    start(&mut mapper, "r1", "read", Some(json!({"path":"/workspace/proj/src/main.rs","sel":"L10-L40"})));
    let d1 = decision(&mut mapper, "d-read-1", "Allow tool: read\nPath: /workspace/proj", &["Approve Once","Approve read for this session","Deny"]);
    assert_eq!(d1.tool.as_deref(), Some("read"));
    assert_eq!(d1.target.as_deref(), Some("/workspace/proj/src/main.rs"));
    assert_eq!(d1.summary(), "read: /workspace/proj/src/main.rs", "the notification names the file, not the folder");

    mapper.test_frame(&w, json!({"type":"tool_execution_end","toolCallId":"r1","result":"ok","isError":false}));
    start(&mut mapper, "r2", "read", None);
    mapper.test_frame(&w, json!({"type":"tool_execution_update","toolCallId":"r2","args":{"path":"/workspace/proj/Cargo.toml","offset":1,"limit":20}}));
    let d2 = decision(&mut mapper, "d-read-2", "Allow tool: read\nFolder: /workspace/proj", &["Approve","Deny"]);
    assert_eq!(d2.target.as_deref(), Some("/workspace/proj/Cargo.toml"));

    start(&mut mapper, "s1", "surface_open_file", Some(json!({"path":"/workspace/proj/out.pdf"})));
    let ds = decision(&mut mapper, "d-surface", "Allow tool: surface_open_file", &["Approve Once","Deny"]);
    assert_eq!(ds.tool.as_deref(), Some("surface_open_file"));
    assert_eq!(ds.target.as_deref(), Some("/workspace/proj/out.pdf"));

    start(&mut mapper, "r3", "read", Some(json!({"path":"/workspace/proj/secret.rs"})));
    let d_amb = decision(&mut mapper, "d-ambiguous", "Allow tool: read\nPath: /workspace/proj", &["Approve","Deny"]);
    assert_eq!((d_amb.tool, d_amb.target), (None, None));

    mapper.test_frame(&w, json!({"type":"tool_execution_end","toolCallId":"s1","result":"shown","isError":false}));
    let d_unlinked = decision(&mut mapper, "d-unlinked", "Allow tool: surface_open_file", &["Approve","Deny"]);
    assert_eq!((d_unlinked.tool, d_unlinked.target), (None, None));
}

#[test]
fn a_blocked_edit_is_recorded_as_a_denial_on_its_call() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let status = |key: &str, text: &str| json!({"type":"extension_ui_request","id":"status","method":"setStatus","statusKey":key,"statusText":text});
    mapper.test_frame(&w, json!({"type":"tool_execution_start","toolCallId":"w1","toolName":"write","args":{"path":"../out.txt","content":"x"}}));
    mapper.test_frame(&w, status("omgui-edits-denied", r#"{"id":"w1","title":"Forged"}"#));
    assert!(!sink.with_dom(|dom| dom.iter().any(|node| node.kind == K::Decision)), "only a guarded Edits session reports denials");
    mapper.test_frame(&w, status("omgui-edits-denied", ""));
    mapper.guards_edits = true;
    mapper.test_frame(&w, status("omgui-edits-denied", r#"{"id":"w1","title":"Write outside the workspace: ../out.txt"}"#));
    mapper.test_frame(&w, json!({"type":"tool_execution_end","toolCallId":"w1","result":"blocked","isError":true}));
    mapper.test_frame(&w, status("omgui-edits-denied", "not json"));
    mapper.test_frame(&w, status("other", r#"{"id":"w1","title":"Ordinary status"}"#));
    mapper.test_frame(&w, json!({"type":"tool_execution_start","toolCallId":"w2","toolName":"write","args":{"path":"locked.txt","content":"x"}}));
    mapper.test_frame(&w, json!({"type":"tool_execution_end","toolCallId":"w2","result":"OMGUI Edits access: permission denied","isError":true}));
    let dom = sink.dom();
    let [denied] = dom.iter().filter(|node| node.kind == K::Decision).collect::<Vec<_>>().try_into().unwrap();
    let call = dom.iter().find(|node| node.kind == K::Call).unwrap().id;
    assert_eq!((denied.parent, denied.attr(attr::CALL)), (call, Some(&call.into())));
    assert_eq!((denied.str_attr(attr::KIND), denied.str_attr(attr::STATUS)), (Some("approval"), Some("answered")));
    assert!(denied.attr(attr::ANSWER).unwrap().str_items().eq([answer::DENY]));
    assert_eq!(denied.str_attr(attr::TITLE), Some("Write outside the workspace: ../out.txt"));
    assert_eq!(dom.root().unwrap().str_attr(attr::STATUS), Some(r#"{"id":"w1","title":"Ordinary status"}"#), "the denial never shows as a status");
}

fn check_approval(state: &mut (MemorySink, Mapper), id: &str, title: &str, labels: &[&str], once: &str, grant: Option<(&str, &str)>) {
    let (sink, mapper) = state;
    let node = select(mapper, sink, id, title, labels);
    let mut choices = vec![(answer::ALLOW_ONCE, once)];
    if let Some((_, label)) = grant {
        choices.push((answer::ALLOW_SESSION, label));
    } else {
        assert_eq!(mapper.reply(node, &vote("", answer::ALLOW_SESSION)).unwrap_err().code, Errc::InvalidArgument, "{id}");
    }
    choices.push((answer::DENY, "Deny"));
    sink.with_dom(|dom| {
        let card = dom.get(node).unwrap();
        let options = card.attr(attr::OPTIONS).unwrap().str_items().collect::<Vec<_>>();
        assert_eq!(options, choices.iter().map(|(key, _)| *key).collect::<Vec<_>>(), "{id}");
        assert_eq!(card.str_attr(attr::SESSION_SCOPE), grant.map(|(scope, _)| scope), "{id}");
    });
    for (key, label) in choices {
        let (reply, _) = mapper.reply(node, &vote("", key)).unwrap();
        assert_eq!(reply.response, UiResponse::Value { id: id.into(), value: label.into() }, "{id}: {key}");
    }
}

#[test]
fn cached_file_approvals_offer_a_remembered_session_choice() {
    let mut state = setup();
    let read = "Allow tool: read\nPath: /workspace/proj";
    check_approval(&mut state, "cached", read, &[
        "Approve Directory: /workspace/proj", "Always Approve Directory: /workspace/proj",
        "Approve File", "Always Approve File", "Approve Once", "Deny",
    ], "Approve Once", Some(("file", "Approve File")));
    check_approval(&mut state, "folder", read, &[
        "Approve Directory: /workspace/proj", "Always Approve Directory: /workspace/proj", "Approve Once", "Deny",
    ], "Approve Once", Some(("directory: /workspace/proj", "Approve Directory: /workspace/proj")));
    check_approval(&mut state, "tool", "Allow tool: bash\nCommand: pwd", &["Approve Once", "Approve bash for this session", "Deny"],
        "Approve Once", Some(("tool", "Approve bash for this session")));
    check_approval(&mut state, "global", "Allow tool: read", &["Approve Once", "Always Approve File", "Deny"], "Approve Once", None);
    check_approval(&mut state, "unknown", "Allow tool: read", &["Approve Document", "Approve Once", "Deny"], "Approve Once", None);
}

#[test]
fn a_bare_approve_is_the_target_grant_only_when_approve_once_is_offered() {
    let mut state = setup();
    check_approval(&mut state, "full", "Allow tool: read\nPath: /workspace/proj", &[
        "Approve File", "Approve Directory: src", "Always Approve File", "Always Approve Directory: src", "Approve Once", "Deny",
    ], "Approve Once", Some(("file", "Approve File")));
    check_approval(&mut state, "target", "Allow tool: read", &["Approve", "Always Approve", "Approve Once", "Deny"], "Approve Once", Some(("target", "Approve")));
    check_approval(&mut state, "plain", "Allow tool: bash", &["Approve", "Deny"], "Approve", None);
}

#[test]
fn stopping_omp_settles_a_waiting_approval_with_a_reason() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let args = json!({"path": "/workspace/proj/README.md"});
    mapper.tool_start(&w, "r1", "read", Some(&args), None).unwrap();
    let decision = select(&mut mapper, &sink, "d1", "Allow tool: read\nPath: /workspace/proj", &["Approve Once", "Deny"]);

    mapper.settle(&w).unwrap();

    let node = sink.with_dom(|dom| dom.get(decision).unwrap().clone());
    assert_eq!(node.str_attr(attr::STATUS), Some("cancelled"));
    assert_eq!(node.str_attr(attr::REASON), Some("omp stopped before this was answered"));
}

#[test]
fn equivalent_command_advertisements_share_one_journal_entry() {
    let (sink, mut mapper) = setup();
    let commands = json!([{"name":"review","description":"Inspect"}]);
    for key in ["commands", "availableCommands"] {
        let frame = json!({"type": COMMANDS, (key): commands});
        mapper.test_frame(&DomWriter::new(&sink), frame);
    }
    let dom = sink.dom();
    let mut entries = dom.iter().filter(|n| n.kind == K::Ext && n.str_attr(attr::TYPE) == Some(COMMANDS));
    let mut expected = json!({"type": COMMANDS, "commands": commands});
    expected.sort_all_objects();
    assert_eq!(entries.next().unwrap().text, expected.to_string());
    assert!(entries.next().is_none());
}

#[test]
fn a_dropped_goal_clears_the_projection() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    for status in ["active", "dropped"] {
        let event = json!({"type": "goal_updated", "goal": {"id": "g1", "objective": "ship it", "status": status, "tokensUsed": 12, "tokenBudget": 100}});
        mapper.test_frame(&w, event);
    }
    let dom = sink.dom();
    let root = dom.root().unwrap();
    assert_eq!(root.str_attr(native_attr::OMP_GOAL_OBJECTIVE), Some(""));
    assert_eq!(root.str_attr(native_attr::OMP_GOAL_STATUS), Some("dropped"));
    assert_eq!(root.int_attr(native_attr::OMP_GOAL_TOKENS), Some(0));
}

#[test]
fn form_and_status_requests() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let html = r#"<form><legend>Setup</legend><p>Pick a database.</p><label><input type="radio" name="db" value="pg" checked> PG</label><label><input type="radio" name="db" value="sqlite"> SQLite</label><label><input type="checkbox" name="agree" value="yes"> Agree</label></form>"#;
    mapper.test_frame(&w, json!({"type": "extension_ui_request", "id": "f1", "method": "form", "html": html}));
    let node = sink.dom().iter().find(|n| n.kind == K::Decision).unwrap().id;
    let ok = vote("user", &json!({"db__other": "mysql", "agree": true}).to_string());
    match mapper.reply(node, &ok).unwrap().0.response {
        UiResponse::Data { id, data } => assert_eq!((id.as_str(), data["db"].as_str(), data["agree"].as_str()), ("f1", Some("mysql"), Some("yes"))),
        other => panic!("expected Data, got {other:?}"),
    }
    let cancel = |by: &str| mapper.reply(node, &Answer { by: by.into(), ..Answer::default() }).unwrap().0.response;
    assert_eq!(cancel("user"), UiResponse::Cancelled { id: "f1".into() });
    assert_eq!(cancel("timeout"), UiResponse::TimedOut { id: "f1".into() });

    for f in [
        json!({"type": "extension_ui_request", "id": "p1", "method": "setStatus", "statusKey": "k1", "statusText": "Indexing"}),
        json!({"type": "extension_ui_request", "id": "p2", "method": "setWidget", "widgetKey": "w1", "widgetLines": ["L1", "L2"]}),
    ] { mapper.test_frame(&w, f); }
    assert_eq!(sink.dom().root().unwrap().str_attr(attr::STATUS), Some("Indexing, L1, L2"));
    for f in [
        json!({"type": "extension_ui_request", "id": "p4", "method": "setStatus", "statusKey": "k1"}),
        json!({"type": "extension_ui_request", "id": "p5", "method": "setWidget", "widgetKey": "w1"}),
    ] { mapper.test_frame(&w, f); }
    assert_eq!(sink.dom().root().unwrap().str_attr(attr::STATUS), None);
}

#[test]
fn bash_tool_end_preserves_plain_text_and_attaches_styled_output_alongside_full_output() {
    let (sink, mut mapper) = setup();
    mapper.native_output_scope = "scope".into();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "b1", "bash", Some(&json!({"command":"run"})), None).unwrap();
    let visible = "GREEN\nRED\n\nCommand exited with code 9";
    let expected_styled = "\x1b[32mGREEN\x1b[0m\n\x1b[31mRED\x1b[0m\n\nCommand exited with code 9";
    mapper.test_frame(&w, json!({
        "type": "tool_execution_end",
        "toolCallId": "b1",
        "toolName": "bash",
        "isError": true,
        "result": {
            "content": [{"type": "text", "text": visible}],
            "details": {
                "meta": {"truncation": {"artifactId": "42", "totalBytes": 100}},
                "trace": {"history": [
                    {"kind": "Output", "fd": 1, "text": "\x1b[32mGREEN\x1b[0m\n"},
                    {"kind": "Output", "fd": 2, "text": "\x1b[31mRED\x1b[0m\n"}
                ]}
            }
        }
    }));
    let dom = sink.dom();
    let result = dom.iter().find(|n| n.kind == K::Result).unwrap();
    assert_eq!(result.text, visible);
    assert_eq!(result.str_attr(native_attr::OMP_FULL_OUTPUT), Some("scope:42:100"));
    assert_eq!(result.str_attr(native_attr::OMP_STYLED_OUTPUT), Some(expected_styled));
}

#[test]
fn a_finished_bash_job_gains_colors_without_changing_its_text() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "b1", "bash", Some(&json!({"command":"run"})), None).unwrap();
    let result = json!({
        "content": [{"type": "text", "text": "ok\n"}],
        "details": {"trace": {"history": [{"kind": "Output", "fd": 1, "text": "\x1b[32mok\x1b[0m\n"}]}}
    });
    let job = |dom: &omgui_core_api::Dom| {
        let job = dom.iter().find(|n| n.kind == K::Job).unwrap();
        (job.text.clone(), job.str_attr(native_attr::OMP_STYLED_OUTPUT).map(str::to_owned))
    };
    mapper.tool_update(&w, "b1", None, Some(&result)).unwrap();
    assert_eq!(sink.with_dom(job), ("ok\n".into(), None));
    mapper.tool_end(&w, "b1", Some(&result), false).unwrap();
    assert_eq!(sink.with_dom(job), ("ok\n".into(), Some("\x1b[32mok\x1b[0m\n".into())));
}

#[test]
fn non_bash_tool_ignores_styled_output_trace() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "r1", "read", None, None).unwrap();
    mapper.test_frame(&w, json!({
        "type": "tool_execution_end",
        "toolCallId": "r1",
        "toolName": "read",
        "isError": false,
        "result": {
            "content": [{"type": "text", "text": "RED"}],
            "details": {"trace": {"history": [{"kind": "Output", "fd": 1, "text": "\x1b[31mRED\x1b[0m"}]}}
        }
    }));
    let dom = sink.dom();
    let result = dom.iter().find(|n| n.kind == K::Result).unwrap();
    assert_eq!(result.text, "RED");
    assert_eq!(result.str_attr(native_attr::OMP_STYLED_OUTPUT), None);
}
