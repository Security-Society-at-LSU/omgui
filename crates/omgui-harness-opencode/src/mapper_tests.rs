use super::*;
use crate::usage::proxied_providers;
use omgui_core::MemorySink;
use omgui_harness_runtime::usage_report::UsageReporter;
use std::collections::HashSet;
use std::path::Path;

fn temp_agent() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("tokenmunchers")).unwrap();
    dir
}

fn usage_lines(agent: &Path) -> Vec<Json> {
    std::fs::read_to_string(agent.join("tokenmunchers").join("external-usage.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn meter_for(agent: &Path, proxied: &[&str], env: &[(&str, &str)]) -> Meter {
    let reporter = UsageReporter::at(agent.to_owned(), HARNESS, None);
    let proxied = proxied.iter().map(|p| (*p).to_owned()).collect();
    let env = env.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    Meter::new(reporter, proxied, Some(&env))
}

fn emit(mapper: &mut Mapper, w: &DomWriter, value: Json) {
    mapper.apply_event(w, serde_json::from_value(value).unwrap()).unwrap();
}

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
    omgui_harness_runtime::check_legacy_todos(&w, initial.root(), X_PRIORITY, (X_STATUS, "blocked"), Some("pending"), "blocked", |clear| {
        let mut mapper = Mapper::from_dom(&sink.dom()).unwrap();
        let todos = if clear { json!([]) } else { json!([{"content": "Compile", "status": "blocked"}, {"content": "Review", "status": "pending"}]) };
        let event = serde_json::from_value(json!({"type": "todo.updated", "properties": {"sessionID": "native", "todos": todos}})).unwrap();
        mapper.apply_event(&w, event).unwrap();
        sink.dom()
    });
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

#[test]
fn step_finish_reports_exact_token_split_with_reasoning_added() {
    let agent = temp_agent();
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.set_meter(meter_for(agent.path(), &[], &[]));
    mapper.begin_turn(&w, "u1", &Prompt::default()).unwrap();
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
        "id":"m1","sessionID":"native","role":"assistant","parentID":"u1","providerID":"anthropic","modelID":"claude-sonnet"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
        "id":"p1","sessionID":"native","messageID":"m1","type":"step-finish",
        "tokens":{"input":100,"output":25,"reasoning":15,"cache":{"read":40,"write":10}}
    }}}));
    let mut lines = usage_lines(agent.path());
    assert_eq!(lines.len(), 1);
    let ts = lines[0].as_object_mut().unwrap().remove("ts").unwrap();
    assert!(ts.as_i64().unwrap() > 0);
    assert_eq!(lines[0], json!({
        "v": 1, "source": "omgui", "harness": "opencode", "id": "opencode:p1", "session_id": "opencode:native",
        "provider": "anthropic", "model": "claude-sonnet",
        "input_tokens": 100, "output_tokens": 40, "cache_read_tokens": 40, "cache_write_tokens": 10
    }));
}

#[test]
fn repeated_step_finish_part_is_recorded_once() {
    let agent = temp_agent();
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.set_meter(meter_for(agent.path(), &[], &[]));
    mapper.begin_turn(&w, "u1", &Prompt::default()).unwrap();
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
        "id":"m1","sessionID":"native","role":"assistant","parentID":"u1","providerID":"anthropic","modelID":"claude"
    }}}));
    let part = json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
        "id":"p1","sessionID":"native","messageID":"m1","type":"step-finish",
        "tokens":{"input":10,"output":5,"reasoning":2,"cache":{"read":3,"write":1}}
    }}});
    emit(&mut mapper, &w, part.clone());
    emit(&mut mapper, &w, part);
    assert_eq!(usage_lines(agent.path()).len(), 1);
}

#[test]
fn two_steps_use_each_messages_own_model() {
    let agent = temp_agent();
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.set_meter(meter_for(agent.path(), &[], &[]));
    mapper.begin_turn(&w, "u1", &Prompt::default()).unwrap();
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
        "id":"m1","sessionID":"native","role":"assistant","parentID":"u1","providerID":"anthropic","modelID":"claude-a"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
        "id":"m2","sessionID":"native","role":"assistant","parentID":"u1","providerID":"openai","modelID":"gpt-b"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
        "id":"p1","sessionID":"native","messageID":"m1","type":"step-finish",
        "tokens":{"input":10,"output":4,"reasoning":1,"cache":{"read":0,"write":0}}
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
        "id":"p2","sessionID":"native","messageID":"m2","type":"step-finish",
        "tokens":{"input":20,"output":6,"reasoning":2,"cache":{"read":0,"write":0}}
    }}}));
    let lines = usage_lines(agent.path());
    assert_eq!(lines.len(), 2);
    assert_eq!((&lines[0]["id"], &lines[0]["provider"], &lines[0]["model"]), (&json!("opencode:p1"), &json!("anthropic"), &json!("claude-a")));
    assert_eq!((&lines[1]["id"], &lines[1]["provider"], &lines[1]["model"]), (&json!("opencode:p2"), &json!("openai"), &json!("gpt-b")));
}

#[test]
fn inactive_and_forked_history_step_finish_is_ignored() {
    let agent = temp_agent();
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.set_meter(meter_for(agent.path(), &[], &[]));
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{"id":"u1","sessionID":"native","role":"user"}}}));
    mapper.cancel_turn(&w).unwrap();
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
        "id":"m1","sessionID":"native","role":"assistant","parentID":"u1","providerID":"anthropic","modelID":"claude"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
        "id":"p_inactive","sessionID":"native","messageID":"m1","type":"step-finish",
        "tokens":{"input":10,"output":5,"reasoning":0,"cache":{"read":0,"write":0}}
    }}}));
    assert!(usage_lines(agent.path()).is_empty());
    mapper.begin_turn(&w, "u2", &Prompt::default()).unwrap();
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
        "id":"m2","sessionID":"native","role":"assistant","parentID":"u2","providerID":"anthropic","modelID":"claude"
    }}}));
    mapper.set_native_id(&w, "forked").unwrap();
    mapper.cancel_turn(&w).unwrap();
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"forked","part":{
        "id":"p_fork_hist","sessionID":"forked","messageID":"m2","type":"step-finish",
        "tokens":{"input":10,"output":5,"reasoning":0,"cache":{"read":0,"write":0}}
    }}}));
    assert!(usage_lines(agent.path()).is_empty());
    mapper.begin_turn(&w, "u3", &Prompt::default()).unwrap();
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"forked","info":{
        "id":"m3","sessionID":"forked","role":"assistant","parentID":"u3","providerID":"anthropic","modelID":"claude"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"forked","part":{
        "id":"p_live","sessionID":"forked","messageID":"m3","type":"step-finish",
        "tokens":{"input":7,"output":3,"reasoning":0,"cache":{"read":0,"write":0}}
    }}}));
    let lines = usage_lines(agent.path());
    assert_eq!(lines.len(), 1);
    assert_eq!((&lines[0]["id"], &lines[0]["session_id"]), (&json!("opencode:p_live"), &json!("opencode:forked")));
}

#[test]
fn sub_agent_steps_are_recorded_at_any_depth_and_after_the_task_returns_without_changing_the_parent_dom() {
    let agent = temp_agent();
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.set_meter(meter_for(agent.path(), &[], &[]));
    mapper.begin_turn(&w, "u1", &Prompt::default()).unwrap();
    emit(&mut mapper, &w, json!({"type":"session.created","properties":{"info":{"id":"child","parentID":"native"}}}));
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"child","info":{
        "id":"cm0","sessionID":"child","role":"assistant","providerID":"openai","modelID":"gpt-mini"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"child","part":{
        "id":"cp0","sessionID":"child","messageID":"cm0","type":"step-finish",
        "tokens":{"input":5,"output":2,"reasoning":0,"cache":{"read":0,"write":0}}
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
        "id":"m1","sessionID":"native","role":"assistant","parentID":"u1","providerID":"anthropic","modelID":"claude"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
        "id":"pt","sessionID":"native","messageID":"m1","type":"tool","callID":"c1","tool":"task",
        "state":{"status":"running","input":{"description":"subtask"},"metadata":{"sessionId":"child"}}
    }}}));
    let before = sink.dom();
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"child","info":{
        "id":"cm1","sessionID":"child","role":"assistant","providerID":"openai","modelID":"gpt-mini"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"child","part":{
        "id":"cp1","sessionID":"child","messageID":"cm1","type":"step-finish",
        "tokens":{"input":12,"output":3,"reasoning":4,"cache":{"read":5,"write":0}}
    }}}));
    assert_eq!(sink.with_dom(Dom::seq), before.seq());
    let lines = usage_lines(agent.path());
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1]["id"], "opencode:cp1");
    assert_eq!(lines[1]["session_id"], "opencode:child");
    assert_eq!(lines[1]["provider"], "openai");
    assert_eq!(lines[1]["model"], "gpt-mini");
    assert_eq!(lines[1]["input_tokens"], 12);
    assert_eq!(lines[1]["output_tokens"], 7);
    assert_eq!(lines[1]["cache_read_tokens"], 5);
    assert!(lines[1].get("cache_write_tokens").is_none());
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
        "id":"pt","sessionID":"native","messageID":"m1","type":"tool","callID":"c1","tool":"task",
        "state":{"status":"completed","input":{"description":"subtask"},"output":"done","metadata":{"sessionId":"child"}}
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"child","part":{
        "id":"cp2","sessionID":"child","messageID":"cm1","type":"step-finish",
        "tokens":{"input":9,"output":3,"reasoning":0,"cache":{"read":0,"write":0}}
    }}}));
    emit(&mut mapper, &w, json!({"type":"session.created","properties":{"info":{"id":"grandchild","parentID":"child"}}}));
    emit(&mut mapper, &w, json!({"type":"session.created","properties":{"info":{"id":"stranger","parentID":"elsewhere"}}}));
    for session in ["grandchild", "stranger"] {
        emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":session,"info":{
            "id":format!("{session}-m"),"sessionID":session,"role":"assistant","providerID":"openai","modelID":"gpt-mini"
        }}}));
        emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":session,"part":{
            "id":format!("{session}-p"),"sessionID":session,"messageID":format!("{session}-m"),"type":"step-finish",
            "tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}
        }}}));
    }
    let ids: Vec<_> = usage_lines(agent.path()).iter().map(|line| line["id"].as_str().unwrap().to_owned()).collect();
    assert_eq!(ids, ["opencode:cp0", "opencode:cp1", "opencode:cp2", "opencode:grandchild-p"]);
}

#[test]
fn proxied_providers_from_config_and_env_are_skipped() {
    let agent = temp_agent();
    let config = json!({"providers":[
        {"id":"munch-a","options":{"baseURL":"http://127.0.0.1:8787/_tm/abc/a"}},
        {"id":"direct","options":{"baseURL":"https://api.example.com/v1"}},
        {"id":"mixed","models":{"routed":{"api":{"url":"http://127.0.0.1:8787/_tm/abc/c"}},"plain":{"api":{"url":"https://api.example.com/v1"}}}},
        {"id":"no-url"}
    ]});
    let proxied = proxied_providers(&config);
    assert_eq!(proxied, HashSet::from(["munch-a".to_owned(), "mixed/routed".to_owned()]));
    let reporter = UsageReporter::at(agent.path().to_owned(), HARNESS, None);
    let env = [
        ("MY_ENV_PROV_BASE_URL".to_owned(), "http://127.0.0.1:8787/_tm/def/b".to_owned()),
        ("DIRECT_BASE_URL".to_owned(), "https://api.example.com/v1".to_owned()),
    ].into_iter().collect();
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.set_meter(Meter::new(reporter, proxied, Some(&env)));
    mapper.begin_turn(&w, "u1", &Prompt::default()).unwrap();
    for (msg, part, provider) in [("m1", "p1", "munch-a"), ("m2", "p2", "my-env-prov"), ("m3", "p3", "direct")] {
        emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
            "id":msg,"sessionID":"native","role":"assistant","parentID":"u1","providerID":provider,"modelID":"model"
        }}}));
        emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
            "id":part,"sessionID":"native","messageID":msg,"type":"step-finish",
            "tokens":{"input":10,"output":4,"reasoning":0,"cache":{"read":0,"write":0}}
        }}}));
    }
    let lines = usage_lines(agent.path());
    assert_eq!(lines.len(), 1);
    assert_eq!((&lines[0]["id"], &lines[0]["provider"]), (&json!("opencode:p3"), &json!("direct")));
}

#[test]
fn without_meter_nothing_is_recorded() {
    let agent = temp_agent();
    let sink = MemorySink::new();
    let (w, mut mapper) = setup(&sink);
    mapper.begin_turn(&w, "u1", &Prompt::default()).unwrap();
    emit(&mut mapper, &w, json!({"type":"message.updated","properties":{"sessionID":"native","info":{
        "id":"m1","sessionID":"native","role":"assistant","parentID":"u1","providerID":"anthropic","modelID":"claude"
    }}}));
    emit(&mut mapper, &w, json!({"type":"message.part.updated","properties":{"sessionID":"native","part":{
        "id":"p1","sessionID":"native","messageID":"m1","type":"step-finish",
        "tokens":{"input":10,"output":5,"reasoning":2,"cache":{"read":1,"write":1}}
    }}}));
    mapper.finish(&w).unwrap();
    assert!(!agent.path().join("tokenmunchers").join("external-usage.jsonl").exists());
    assert!(sink.dom().iter().any(|node| node.kind == K::Usage));
}
