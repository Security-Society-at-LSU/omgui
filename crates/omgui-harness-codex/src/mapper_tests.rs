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
fn a_policy_denial_links_its_command_and_never_opens_a_turn() {
    let sink = MemorySink::new();
    let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
    let command = "item/commandExecution/requestApproval";
    mapper.request_denied(&json!("early"), command, &json!({"turnId":"other"}), true, &w).unwrap();
    assert!(sink.with_dom(|dom| dom.turns().next().is_none()));
    mapper.notify(&w, "turn/started", json!({"turn":{"id":"turn"}}));
    mapper.notify(&w, "item/started", json!({"turnId":"turn","item":{"id":"run","type":"commandExecution","command":"touch x"}}));
    mapper.request_denied(&json!("run"), command, &json!({"turnId":"turn","itemId":"run"}), true, &w).unwrap();
    mapper.request_denied(&json!("tool"), "item/tool/call", &json!({"turnId":"turn","tool":"surface_click"}), true, &w).unwrap();
    mapper.request_denied(&json!("late"), command, &json!({"turnId":"finished","itemId":"run"}), true, &w).unwrap();
    mapper.request_denied(&json!("agent"), command, &json!({"turnId":"agent-turn","itemId":"run"}), false, &w).unwrap();
    let dom = sink.dom();
    let denied: Vec<_> = dom.iter().filter(|node| node.kind == E::Decision).map(|node| {
        assert_eq!((node.str_attr(attr::KIND), node.str_attr(attr::STATUS)), (Some("approval"), Some("answered")));
        assert!(node.attr(attr::ANSWER).unwrap().str_items().eq([answer::DENY]));
        (dom.get(node.parent).unwrap().kind, node.str_attr(attr::TITLE).unwrap(), node.attr(attr::CALL).is_some())
    }).collect();
    assert_eq!(denied, [(E::Session, "Run command", false), (E::Call, "Run command", true), (E::Turn, "surface_click", false), (E::Turn, "Run command", false)]);
    assert_eq!(mapper.ledger.state(), SessionState::Running);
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
fn interrupt_signal_stays_bound_to_the_prompted_turn() {
    let sink = MemorySink::new();
    let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
    mapper.begin_turn(&Prompt::default(), &w).unwrap();
    let (turn, turn_id) = mapper.request_interrupt().unwrap();
    assert_eq!(turn_id, None);
    assert_eq!(mapper.interrupt_signal(), InterruptSignal::Pending(turn));
    mapper.notify(&w, "turn/started", json!({"turn":{"id":"t1"}}));
    assert_eq!(mapper.interrupt_signal(), InterruptSignal::Ready { turn, turn_id: "t1".into() });
    mapper.notify(&w, "turn/completed", json!({"turn":{"id":"t1","status":"completed"}}));
    mapper.notify(&w, "turn/started", json!({"turn":{"id":"t2"}}));
    assert_eq!(mapper.interrupt_signal(), InterruptSignal::None, "a later turn must not inherit the earlier interrupt");
}

#[test]
fn failed_command_is_cancelled_only_when_codex_confirms_the_interrupt() {
    for (name, interrupt, exit_code, turn_status, expected_status, expected_error) in [
        ("without_interrupt", false, None, "interrupted", "error", true),
        ("confirmed_without_exit_code", true, None, "interrupted", "cancelled", false),
        ("confirmed_with_exit_code", true, Some(1), "interrupted", "error", true),
        ("unconfirmed_turn_completed", true, None, "completed", "error", true),
        ("unconfirmed_turn_failed", true, None, "failed", "error", true),
    ] {
        let sink = MemorySink::new();
        let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
        mapper.notify(&w, "turn/started", json!({"turn":{"id":"t1"}}));
        if interrupt {
            assert_eq!(mapper.request_interrupt().and_then(|(_, id)| id).as_deref(), Some("t1"), "{name}");
        }
        let item = json!({"id":"cmd1","type":"commandExecution","command":"sleep 60"});
        mapper.notify(&w, "item/started", json!({"turnId":"t1","item":item}));
        let completed = json!({
            "id":"cmd1","type":"commandExecution","command":"sleep 60",
            "status":"failed","exitCode":exit_code,"aggregatedOutput":null
        });
        mapper.notify(&w, "item/completed", json!({"turnId":"t1","item":completed}));
        mapper.notify(&w, "turn/completed", json!({"turn":{"id":"t1","status":turn_status}}));
        let dom = sink.dom();
        let call = dom.iter().find(|n| n.kind == E::Call && n.str_attr(attr::CALL_ID) == Some("cmd1")).unwrap();
        let result = dom.children_of_kind(call.id, E::Result).next().unwrap();
        assert_eq!(call.str_attr(attr::STATUS), Some(expected_status), "{name}");
        assert_eq!(result.bool_attr(attr::IS_ERROR), Some(expected_error), "{name}");
        if interrupt {
            mapper.notify(&w, "turn/started", json!({"turn":{"id":"t2"}}));
            let next = json!({"id":"cmd2","type":"commandExecution","command":"false"});
            mapper.notify(&w, "item/started", json!({"turnId":"t2","item":next}));
            let next_done = json!({
                "id":"cmd2","type":"commandExecution","command":"false",
                "status":"failed","exitCode":null,"aggregatedOutput":null
            });
            mapper.notify(&w, "item/completed", json!({"turnId":"t2","item":next_done}));
            let dom = sink.dom();
            let call = dom.iter().find(|n| n.kind == E::Call && n.str_attr(attr::CALL_ID) == Some("cmd2")).unwrap();
            let result = dom.children_of_kind(call.id, E::Result).next().unwrap();
            assert_eq!(call.str_attr(attr::STATUS), Some("error"), "{name} next turn");
            assert_eq!(result.bool_attr(attr::IS_ERROR), Some(true), "{name} next turn");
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

fn metered_fixture<'a>(w: DomWriter<'a>, dir: &std::path::Path, provider: &str, config_read: Option<Json>) -> (DomWriter<'a>, Mapper) {
    std::fs::create_dir_all(dir.join("tokenmunchers")).unwrap();
    let (w, mut mapper) = Mapper::fixture(w, "session");
    let reporter = omgui_harness_runtime::usage_report::UsageReporter::at(dir.to_owned(), HARNESS, None);
    mapper.set_meter(Meter::new(reporter, provider, "thread", &config_read.unwrap_or_default()));
    (w, mapper)
}

fn recorded_usage(dir: &std::path::Path) -> Vec<Json> {
    let Ok(text) = std::fs::read_to_string(dir.join("tokenmunchers").join("external-usage.jsonl")) else { return Vec::new() };
    text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn usage_event(thread: &str, turn: &str, input: u64, cached: u64, cache_write: u64, output: u64, total: u64) -> Json {
    json!({
        "threadId": thread,
        "turnId": turn,
        "tokenUsage": {
            "last": {
                "inputTokens": input,
                "cachedInputTokens": cached,
                "cacheWriteInputTokens": cache_write,
                "outputTokens": output,
                "reasoningOutputTokens": 10,
                "totalTokens": input + output,
            },
            "total": { "totalTokens": total },
        },
    })
}

#[test]
fn usage_splits_cached_and_cache_write_from_input_and_follows_rerouted_model() {
    let dir = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let (w, mut mapper) = metered_fixture(DomWriter::new(&sink), dir.path(), "openai", None);
    mapper.set_model("gpt-5", &w).unwrap();
    mapper.notify(&w, "turn/started", json!({"threadId": "thread", "turn": {"id": "t1"}}));
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", "t1", 1000, 600, 150, 80, 1080));
    mapper.notify(&w, "model/rerouted", json!({"toModel": "gpt-5-mini"}));
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", "t1", 50, 40, 20, 10, 1140));
    let rows = recorded_usage(dir.path());
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0]["session_id"].as_str(), rows[0]["id"].as_str(), rows[0]["provider"].as_str(), rows[0]["model"].as_str()),
        (Some("codex:thread"), Some("codex:thread:1080"), Some("openai"), Some("gpt-5")));
    assert_eq!((rows[0]["input_tokens"].as_u64(), rows[0]["output_tokens"].as_u64(), rows[0]["cache_read_tokens"].as_u64(), rows[0]["cache_write_tokens"].as_u64()),
        (Some(250), Some(80), Some(600), Some(150)));
    assert_eq!((rows[1]["id"].as_str(), rows[1]["model"].as_str(), rows[1]["input_tokens"].as_u64(), rows[1]["output_tokens"].as_u64(), rows[1]["cache_read_tokens"].as_u64(), rows[1]["cache_write_tokens"].as_u64()),
        (Some("codex:thread:1140"), Some("gpt-5-mini"), Some(0), Some(10), Some(40), Some(20)));
}

#[test]
fn replayed_usage_for_old_turn_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let (w, mut mapper) = metered_fixture(DomWriter::new(&sink), dir.path(), "openai", None);
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", "old", 100, 0, 0, 20, 120));
    mapper.notify(&w, "turn/started", json!({"threadId": "thread", "turn": {"id": "t1"}}));
    mapper.notify(&w, "turn/completed", json!({"threadId": "thread", "turn": {"id": "t1", "status": "completed"}}));
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", "t1", 100, 0, 0, 20, 240));
    assert!(recorded_usage(dir.path()).is_empty());
}

#[test]
fn sub_agent_usage_records_own_model_and_id_without_changing_parent_aggregation() {
    let dir = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let (w, mut mapper) = metered_fixture(DomWriter::new(&sink), dir.path(), "openai", None);
    mapper.set_model("gpt-5", &w).unwrap();
    mapper.notify(&w, "turn/started", json!({"threadId": "sub", "turn": {"id": "s1"}}));
    mapper.notify(&w, "item/started", json!({"threadId": "thread", "turnId": "p1", "item": {"id": "sa", "type": "subAgentActivity", "model": "gpt-5-mini", "agentThreadId": "sub"}}));
    mapper.notify(&w, "turn/started", json!({"threadId": "thread", "turn": {"id": "p1"}}));
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", "p1", 100, 0, 0, 20, 120));
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("sub", "s1", 200, 50, 0, 30, 230));
    mapper.notify(&w, "turn/completed", json!({"threadId": "thread", "turn": {"id": "p1", "status": "completed"}}));
    mapper.notify(&w, "turn/completed", json!({"threadId": "sub", "turn": {"id": "s1", "status": "completed"}}));
    let rows = recorded_usage(dir.path());
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0]["session_id"].as_str(), rows[0]["id"].as_str(), rows[0]["model"].as_str(), rows[0]["input_tokens"].as_u64(), rows[0]["output_tokens"].as_u64()),
        (Some("codex:thread"), Some("codex:thread:120"), Some("gpt-5"), Some(100), Some(20)));
    assert_eq!((rows[1]["session_id"].as_str(), rows[1]["id"].as_str(), rows[1]["model"].as_str(), rows[1]["input_tokens"].as_u64(), rows[1]["output_tokens"].as_u64(), rows[1]["cache_read_tokens"].as_u64()),
        (Some("codex:sub"), Some("codex:sub:230"), Some("gpt-5-mini"), Some(150), Some(30), Some(50)));
    let dom = sink.dom();
    let parent = dom.turns().find(|t| t.str_attr(attr::ID) == Some("p1")).unwrap();
    let usage = dom.children_of_kind(parent.id, E::Usage).next().unwrap();
    assert_eq!((usage.int_attr(attr::INPUT_TOKENS), usage.int_attr(attr::OUTPUT_TOKENS), usage.int_attr(attr::TOTAL_TOKENS)),
        (Some(100), Some(20), Some(120)));
}

#[test]
fn a_refused_turn_that_repeats_the_last_reading_is_not_reported_again() {
    let dir = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let (w, mut mapper) = metered_fixture(DomWriter::new(&sink), dir.path(), "openai", None);
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", "before-resume", 100, 0, 0, 20, 120));
    for (turn, total) in [("limited", 120), ("next", 300), ("limited-again", 300)] {
        mapper.notify(&w, "turn/started", json!({"threadId": "thread", "turn": {"id": turn}}));
        mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", turn, 100, 0, 0, 20, total));
        mapper.notify(&w, "turn/completed", json!({"threadId": "thread", "turn": {"id": turn, "status": "completed"}}));
    }
    let rows = recorded_usage(dir.path());
    assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["codex:thread:300"]);
}

#[test]
fn duplicate_usage_update_is_recorded_once() {
    let dir = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let (w, mut mapper) = metered_fixture(DomWriter::new(&sink), dir.path(), "openai", None);
    mapper.notify(&w, "turn/started", json!({"threadId": "thread", "turn": {"id": "t1"}}));
    let event = usage_event("thread", "t1", 100, 0, 0, 20, 120);
    mapper.notify(&w, "thread/tokenUsage/updated", event.clone());
    mapper.notify(&w, "thread/tokenUsage/updated", event);
    assert_eq!(recorded_usage(dir.path()).len(), 1);
}

#[test]
fn no_meter_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("tokenmunchers")).unwrap();
    let sink = MemorySink::new();
    let (w, mut mapper) = Mapper::fixture(DomWriter::new(&sink), "session");
    mapper.notify(&w, "turn/started", json!({"threadId": "thread", "turn": {"id": "t1"}}));
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", "t1", 100, 0, 0, 20, 120));
    assert!(recorded_usage(dir.path()).is_empty());
}

#[test]
fn munch_provider_and_proxied_urls_give_no_meter() {
    let dir = tempfile::tempdir().unwrap();
    let reporter = || omgui_harness_runtime::usage_report::UsageReporter::at(dir.path().to_owned(), HARNESS, None);
    assert!(Meter::new(reporter(), "munch_chatgpt", "thread", &Json::Null).is_none());
    let openai_proxied = json!({"config": {"openai_base_url": "http://127.0.0.1:1/_tm/openai"}});
    assert!(Meter::new(reporter(), "openai", "thread", &openai_proxied).is_none());
    let custom_proxied = json!({"config": {"model_providers": {"custom": {"base_url": "http://127.0.0.1:1/_tm/custom"}}}});
    assert!(Meter::new(reporter(), "custom", "thread", &custom_proxied).is_none());
    let direct = json!({"config": {"openai_base_url": "https://api.openai.com/v1"}});
    assert!(Meter::new(reporter(), "openai", "thread", &direct).is_some());
    let sink = MemorySink::new();
    let (w, mut mapper) = metered_fixture(DomWriter::new(&sink), dir.path(), "munch_chatgpt", None);
    mapper.notify(&w, "turn/started", json!({"threadId": "thread", "turn": {"id": "t1"}}));
    mapper.notify(&w, "thread/tokenUsage/updated", usage_event("thread", "t1", 100, 0, 0, 20, 120));
    assert!(recorded_usage(dir.path()).is_empty());
}
