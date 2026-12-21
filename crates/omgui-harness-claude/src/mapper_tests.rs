use super::*;
use omgui_core::MemorySink;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn handles_arbitrary_frames(
        mut raw in omgui_harness::testing::arbitrary_json(),
        kind in prop::option::of(prop::sample::select(vec![
            "system", "assistant", "user", "result", "rate_limit_event", "command_lifecycle",
            "control_request", "control_cancel_request", "stream_event", "tool_progress",
        ])),
    ) {
        if let (Some(kind), Some(fields)) = (kind, raw.as_object_mut()) {
            fields.insert("type".into(), kind.into());
        }
        let (_, mut mapper) = mapper_fixture("session");
        mapper.open_turn(&owner_prompt("prompt"), "turn").unwrap();
        let _ = mapper.handle(raw);
    }
}

#[test]
fn removal_warnings_respect_native_reason_metadata() {
    let reason = "Dangerous rmdir operation on system root";
    for kind in ["safetyCheck", "subcommandResults"] {
        assert_eq!(removal_safety_reason(&json!({"decision_reason_type":kind, "classifier_approvable":false, "decision_reason":reason})), Some(reason));
    }
    for frame in [
        json!({"decision_reason_type":"hook", "decision_reason":reason}),
        json!({"decision_reason_type":"rule", "decision_reason":reason}),
        json!({"decision_reason_type":"safetyCheck", "classifier_approvable":true, "decision_reason":reason}),
        json!({"decision_reason_code":"outside_reads_blocked", "decision_reason":reason}),
        json!({"decision_reason":"Rule text mentions Dangerous rm operation on system root"}),
    ] {
        assert_eq!(removal_safety_reason(&frame), None);
    }
}

pub(super) fn mapper_fixture(session: &str) -> (Arc<MemorySink>, Mapper) {
    Mapper::for_test(&SessionConfig { session_id: session.into(), ..Default::default() })
}

fn owner_prompt(text: &str) -> Prompt {
    Prompt { text: text.into(), by: "owner".into(), ..Default::default() }
}

#[cfg(unix)]
#[test]
fn live_shell_journals_deltas_between_bounded_compactions() {
    use std::io::Write;
    use omgui_core_api::Op;

    let temp = tempfile::tempdir().unwrap();
    let config = SessionConfig {
        session_id: "shell-journal".into(),
        cwd: temp.path().to_owned(),
        env: [("CLAUDE_CODE_TMPDIR".into(), "logs".into())].into(),
        ..Default::default()
    };
    let directory = temp.path().join("logs").join(format!("claude-{}", unsafe { libc::getuid() })).join("project/s/tasks");
    std::fs::create_dir_all(&directory).unwrap();
    let mut file = std::fs::File::create(directory.join("job.output")).unwrap();
    let limit = task_output::LIMIT;
    file.write_all(&vec![b'x'; limit]).unwrap();
    let root = task_output::Root::discover(&config).unwrap();
    let (sink, mut mapper) = Mapper::for_test(&config);
    mapper.open_turn(&owner_prompt("shell"), "turn").unwrap();
    mapper.on_task_started("job", &json!({"task_type":"local_bash"})).unwrap();
    let poll_once = |mapper: &mut Mapper| {
        let poll = mapper.shell_tasks(false).pop().unwrap();
        let chunk = root.read("s", "job", false, poll.cursor.as_ref()).unwrap();
        mapper.shell_live_output(poll, chunk).unwrap();
        assert!(mapper.shell_tasks["job"].text.len() <= limit);
    };
    poll_once(&mut mapper);
    let before = sink.patches().len();
    let line = "y".repeat(128);
    for _ in 0..2049 {
        file.write_all(line.as_bytes()).unwrap();
        poll_once(&mut mapper);
    }
    poll_once(&mut mapper);
    let patches = sink.patches();
    let updates = &patches[before..];
    let mut appends = 0;
    let mut replacements = 0;
    let mut bytes = 0;
    for patch in updates {
        match &patch.op {
            Op::Append { text } => {
                assert_eq!(text, &line);
                appends += 1;
                bytes += text.len();
            }
            Op::Set { name, value: Some(V::Str(text)) } if name == omgui_core_api::schema::TEXT => {
                assert_eq!(text.len(), limit / 2);
                replacements += 1;
                bytes += text.len();
            }
            other => panic!("unexpected shell patch {other:?}"),
        }
    }
    assert_eq!((appends, replacements), (2047, 2));
    assert!(bytes <= 2 * 2049 * line.len());
}

#[test]
fn rewinding_a_resumed_agent_restores_the_surviving_execution() {
    for reopen in [false, true] {
        let (sink, mut mapper) = mapper_fixture("agent-rewind");
        let start = |mapper: &mut Mapper, tool: &str, run: &str| {
            mapper.handle(json!({"type":"system","subtype":"task_started","task_type":"local_agent",
                "task_id":"agent","tool_use_id":tool,"run_id":run})).unwrap();
        };
        let terminal = |mapper: &mut Mapper, tool: &str, run: &str, status: &str| {
            mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":"agent",
                "tool_use_id":tool,"run_id":run,"status":status})).unwrap();
        };
        mapper.open_turn(&owner_prompt("first"), "A").unwrap();
        start(&mut mapper, "tool-a", "run-a");
        let first = mapper.jobs["agent"];
        terminal(&mut mapper, "tool-a", "run-a", "completed");
        let summary = |mapper: &mut Mapper, task: &str, tool: &str| {
            mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":task,
                "tool_use_id":tool,"status":"completed","summary":"Finished"})).unwrap();
        };
        summary(&mut mapper, "agent", "tool-a");
        mapper.on_task_started("other", &json!({"task_type":"local_agent","tool_use_id":"tool-other"})).unwrap();
        let other = mapper.jobs["other"];
        summary(&mut mapper, "other", "tool-other");
        mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
        let removed = mapper.open_turn(&owner_prompt("resume"), "B").unwrap();
        start(&mut mapper, "tool-b", "run-b");
        terminal(&mut mapper, "tool-b", "run-b", "failed");
        mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

        if reopen { mapper = Mapper::attach(sink.clone(), &sink.dom()).unwrap(); }
        mapper.after_rewind(removed, "earlier".into());
        assert_eq!(mapper.transcript_tool("agent"), Some("tool-a"));
        if !reopen {
            assert_eq!(mapper.jobs["agent"], first);
            assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Done));
        }
        summary(&mut mapper, "agent", "tool-a");
        summary(&mut mapper, "other", "tool-other");
        assert_eq!(sink.dom().get(first).unwrap().text, "Finished");
        assert_eq!(sink.dom().get(other).unwrap().text, "Finished");
        mapper.open_turn(&owner_prompt("resume again"), "C").unwrap();
        start(&mut mapper, "tool-b", "run-b");
        start(&mut mapper, "tool-c", "run-c");
        let current = mapper.jobs["agent"];
        assert_ne!(current, first);
        assert_eq!(mapper.subagent_tool("agent"), Some("tool-c"));
        terminal(&mut mapper, "tool-b", "run-b", "stopped");
        mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":"agent","status":"failed"})).unwrap();
        assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Running));
        terminal(&mut mapper, "tool-c", "run-c", "stopped");
        assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Cancelled));
        let dom = sink.dom();
        assert_eq!(dom.get(current).unwrap().str_attr(attr::STATUS), Some(JobStatus::Cancelled.as_str()));
        assert_eq!(dom.get(first).unwrap().str_attr(attr::STATUS), Some(JobStatus::Done.as_str()));
    }
}

#[test]
fn fork_and_rewind_resumption_treat_the_source_identity_differently() {
    let (sink, _) = mapper_fixture("fork-lineage");
    let root = sink.dom().root().unwrap().id;
    DomWriter::new(&*sink).set(root, attr::NATIVE_ID, "source").unwrap();
    let source = sink.dom();
    let init = |id, parent| json!({"type":"system", "subtype":"init", "session_id":id, "parent_tool_use_id":parent});
    let mut fork = Mapper::attach(sink.clone(), &source).unwrap().expect_fork_init("source");
    fork.handle(json!({"type":"system","subtype":"init","session_id":"source","permissionMode":"plan"})).unwrap();
    fork.handle(json!({"type":"system","subtype":"status","session_id":"source","permissionMode":"plan"})).unwrap();
    fork.handle(json!({"type":"system","subtype":"session_title_changed","session_id":"source","title":"source title"})).unwrap();
    assert_eq!((fork.title_revision(), fork.permission_revision()), (0, 0));
    assert!(fork.confirmed_destination().is_none());
    assert_eq!(fork.input_session_id(), "default");
    fork.handle(init("nested", json!("subagent"))).unwrap();
    assert_eq!(fork.input_session_id(), "default");
    fork.handle(init("fork", Value::Null)).unwrap();
    fork.handle(init("source", Value::Null)).unwrap();
    assert_eq!(fork.input_session_id(), "fork");
    assert_eq!(sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("fork"));

    let (resume_sink, resumed) = Mapper::reattach_for_test(&source);
    let mut resumed = resumed.preserve_native_id();
    resumed.handle(init("different", Value::Null)).unwrap();
    assert_eq!(resumed.state(), SessionState::Closed);
    assert_eq!(resume_sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("source"));
}

#[test]
fn scoped_controls_require_the_confirmed_fork_destination_across_reopen() {
    let (sink, mapper) = mapper_fixture("branch");
    let mut fork = mapper.expect_fork_init("source");
    let request = |id: Option<&str>| {
        let mut frame = json!({"type":"control_request", "request_id":"request",
            "request":{"subtype":"mcp_message","server_name":"test","message":{"method":"tools/call"}}});
        if let Some(id) = id { frame["session_id"] = json!(id); }
        frame
    };
    let check = |mapper: &mut Mapper, confirmed: bool| {
        for (id, accepted) in [(None, true), (Some("source"), false), (Some("foreign"), false), (Some("destination"), confirmed)] {
            let frame = request(id);
            assert_eq!(mapper.handle(frame.clone()).unwrap().is_some(), accepted);
            assert_eq!(mapper.accepts_frame("control_cancel_request", &frame), accepted);
        }
    };
    let initialize = |mapper: &mut Mapper| {
        check(mapper, false);
        mapper.handle(json!({"type":"system","subtype":"init","session_id":"destination"})).unwrap();
        check(mapper, true);
    };
    initialize(&mut fork);
    initialize(&mut Mapper::attach(sink.clone(), &sink.dom()).unwrap().preserve_native_id());
}

#[test]
fn startup_retries_preserve_session_state_and_scope_native_history() {
    let config = SessionConfig { session_id: "retry-state".into(), model: Some("chosen".into()), ..Default::default() };
    let (_, mut mapper) = Mapper::for_test(&config);
    let root = mapper.ledger.session;
    mapper.native.native_id = Some("original".into());
    mapper.native.uncompacted.push(root);
    mapper.active_prompts.insert("failed-attempt".into());
    mapper.mcp_auth_required.insert("pending".into());
    for reason in [StartupRetry::FreshSession, StartupRetry::LegacyMcp] {
        let next = mapper.for_retry(reason);
        assert_eq!(next.ledger.session, root);
        assert!(Arc::ptr_eq(&next.sink, &mapper.sink));
        assert_eq!(next.session.model.as_deref(), Some("chosen"));
        assert!(next.active_prompts.is_empty());
        assert!(next.mcp_auth_required.is_empty());
        match reason {
            StartupRetry::FreshSession => {
                assert!(next.native_id().is_none());
                assert!(next.native.uncompacted.is_empty());
            }
            StartupRetry::LegacyMcp => {
                assert_eq!(next.native_id(), Some("original"));
                assert_eq!(next.native.uncompacted, [root]);
            }
        }
    }
}


#[test]
fn claude_rate_failure_distinguishes_proxy_cooldown_and_overload() {
    assert_eq!(rate_failure("429: reset after 2h 15m."), Some(("rate_limited", Some(8_100))));
    assert_eq!(rate_failure("Reset after 1h2m3s"), Some(("rate_limited", Some(3_723))));
    assert_eq!(rate_failure("429: reset after 529s"), Some(("rate_limited", Some(529))));
    assert_eq!(rate_failure("HTTP 529: reset after 429s"), Some(("overloaded", Some(429))));
    assert_eq!(rate_failure("API Error: 429, service overloaded"), Some(("rate_limited", None)));
    assert_eq!(rate_failure("request 529 timed out"), None);
    assert_eq!(rate_failure("529 overloaded"), Some(("overloaded", None)));
    assert_eq!(rate_failure("error reference 14290"), None);
    for duration in ["5m 2h", "500ms", "1h 500ms", "1m2", "1hour", "2m.5s", "3m2x"] {
        assert_eq!(rate_failure(&format!("429: reset after {duration}")), Some(("rate_limited", None)), "{duration}");
    }
}

#[test]
fn shell_summary_is_written_once_on_either_side_of_the_final_read() {
    for drain_first in [false, true] {
        let (sink, mut mapper) = mapper_fixture("shell-summary");
        mapper.handle(json!({"type":"system","subtype":"task_started","task_id":"shell","task_type":"local_bash"})).unwrap();
        mapper.handle(json!({"type":"system","subtype":"task_updated","task_id":"shell","patch":{"status":"completed"}})).unwrap();
        let poll = mapper.shell_tasks(false).pop().unwrap();
        assert!(poll.final_read);
        let notification = json!({"type":"system","subtype":"task_notification","task_id":"shell","status":"failed","summary":"Command finished"});
        if !drain_first {
            mapper.handle(notification.clone()).unwrap();
        }
        mapper.shell_output(poll, Some("last line".into())).unwrap();
        mapper.handle(notification.clone()).unwrap();
        mapper.handle(notification).unwrap();
        let dom = sink.dom();
        let job = dom.iter().find(|node| node.kind == E::Job).unwrap();
        assert_eq!(job.text, "last line\nCommand finished");
        assert_eq!(job.str_attr(attr::STATUS), Some("done"));
    }
}

impl Mapper {
    pub(crate) fn for_test(config: &SessionConfig) -> (Arc<MemorySink>, Self) {
        let sink = Arc::new(MemorySink::new());
        let mapper = Self::create(sink.clone(), config).unwrap();
        (sink, mapper)
    }

    pub(crate) fn reattach_for_test(dom: &Dom) -> (Arc<MemorySink>, Self) {
        let sink = Arc::new(MemorySink::from_dom(dom.clone()));
        let mapper = Self::attach(sink.clone(), dom).unwrap();
        (sink, mapper)
    }

    pub(super) fn test_tool(&mut self, id: &str, name: &str, input: Value, text: &str, failed: Option<bool>, output: Option<Value>) {
        self.handle(json!({"type":"assistant","message":{"id":id,"content":[
            {"type":"tool_use","id":id,"name":name,"input":input}
        ]}})).unwrap();
        let mut result = json!({"type":"tool_result","tool_use_id":id,"content":text});
        if let Some(failed) = failed {
            result["is_error"] = failed.into();
        }
        let mut reply = json!({"type":"user","message":{"content":[result]}});
        if let Some(output) = output {
            reply["tool_use_result"] = output;
        }
        self.handle(reply).unwrap();
    }

    fn stream(&mut self, event: Value) {
        self.handle(json!({"type":"stream_event","event":event})).unwrap();
    }
}

#[test]
fn finalized_tool_keeps_the_streamed_input_and_records_the_assistant_cursor() {
    let (sink, mut mapper) = mapper_fixture("streamed-call");
    let turn = mapper.open_turn(&owner_prompt("work"), "turn").unwrap();
    mapper.stream(json!({"type":"message_start","message":{"id":"m"}}));
    let block = json!({"type":"tool_use","id":"c","name":"Read","input":{"path":"file"}});
    mapper.stream(json!({"type":"content_block_start","index":0,"content_block":block}));
    let partial = r#"{  "path": "file" }"#;
    mapper.stream(json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":partial}}));
    mapper.handle(json!({"type":"assistant","uuid":"a","message":{"id":"m","content":[block]}})).unwrap();
    let dom = sink.dom();
    let call = dom.children_of_kind(turn, E::Call).next().unwrap();
    assert_eq!(dom.children_of_kind(turn, E::Call).count(), 1);
    assert_eq!(dom.children_of_kind(call.id, E::Input).next().unwrap().text, partial);
    assert_eq!(mapper.native.assistant_cursors["a"].node, call.id);
}

fn context_rows(dom: &Dom) -> Vec<&str> {
    dom.iter().filter(|node| node.str_attr(attr::TYPE) == Some("Context usage")).map(|node| node.text.as_str()).collect()
}

#[test]
fn claude_task_plan_updates_only_when_its_tool_succeeds() {
    let (sink, mut mapper) = mapper_fixture("task-list-fixture");
    mapper.open_turn(&owner_prompt("plan"), "turn").unwrap();
    mapper.test_tool("create", "TaskCreate", json!({"subject":"Test the plan"}), "Task #1 created successfully: Test the plan", Some(false), None);
    let update = json!({"taskId":"1","status":"completed"});
    mapper.test_tool("update-rejected", "TaskUpdate", update.clone(), "Denied", Some(true), None);
    let state = || sink.with_dom(|dom| dom.iter().find(|n| n.kind == E::Todo).unwrap().str_attr(attr::STATE).unwrap().to_owned());
    assert_eq!(state(), TodoState::Pending.as_str());

    mapper.test_tool("update-accepted", "TaskUpdate", update, "Task updated", Some(false), None);
    assert_eq!(state(), TodoState::Done.as_str());
    mapper.stream(json!({"type":"message_start",
        "message":{"id":"usage","usage":{"input_tokens":17}}}));
    mapper.handle(json!({"type":"result","subtype":"error","is_error":true,
        "result":"429 rate limit","modelUsage":{"model":{"contextWindow":200_000}}})).unwrap();
    assert_eq!(state(), TodoState::Done.as_str());
    let dom = sink.dom();
    let usage = dom.iter().find(|node| node.str_attr(attr::TYPE) == Some("Context usage")).unwrap();
    assert_eq!(usage.text, "17 / 200000 context tokens");
    let notice = dom.iter().find(|node| node.str_attr(attr::TYPE) == Some("rate_limit")).unwrap();
    assert_eq!(notice.str_attr("failure"), Some("rate_limited"));
    assert_eq!(usage.parent, notice.parent);
}

#[test]
fn claude_rate_notices_use_effective_overage_and_preserve_explicit_errors() {
    let (sink, mut mapper) = mapper_fixture("limits");
    mapper.open_turn(&owner_prompt("work"), "turn").unwrap();
    for (key, value) in [("overageStatus", json!("allowed")), ("overageStatus", json!("allowed_warning")),
        ("isUsingOverage", json!(true)), ("overageInUse", json!(true))] {
        let info = json!({"status":"rejected", "rateLimitType":"five_hour", key:value});
        mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":info})).unwrap();
    }
    mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}})).unwrap();
    let notices = || sink.dom().iter().filter(|n| n.str_attr(attr::TYPE) == Some("rate_limit")).map(|n| n.text.clone()).collect::<Vec<_>>();
    assert!(notices().is_empty());
    mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":{
        "status":"rejected","rateLimitType":"seven_day","overageStatus":"rejected"
    }})).unwrap();
    mapper.handle(json!({"type":"result","subtype":"error","result":"529 overloaded","rate_limit_info":{
        "status":"rejected","isUsingOverage":true
    }})).unwrap();
    assert_eq!(notices(), ["Claude 7-day limit: rejected", "Claude API is overloaded (529) — 529 overloaded"]);
}

#[test]
fn claude_advisor_usage_separates_latest_message_context_from_billing() {
    let (sink, mut mapper) = mapper_fixture("advisor");
    mapper.open_turn(&owner_prompt("work"), "turn").unwrap();
    mapper.stream(json!({"type":"message_start","message":{"id":"one","usage":{
        "input_tokens":900, "iterations":[{"type":"message","input_tokens":90},{"type":"advisor","input_tokens":700},
            {"type":"message","input_tokens":100,"output_tokens":5,"cache_read_input_tokens":10},{"type":"advisor","input_tokens":80}],
        "cache_creation":{"ephemeral_1h_input_tokens":12}
    }}}));
    mapper.stream(json!({"type":"message_delta","usage":{"iterations":[{"type":"message"},{"type":"advisor"},
        {"type":"message","input_tokens":null,"cache_read_input_tokens":0,"output_tokens":9}]}}));
    mapper.stream(json!({"type":"message_delta","usage":{"output_tokens":800}}));
    for iterations in [json!([]), json!([{"type":"advisor","input_tokens":600}])] {
        mapper.stream(json!({"type":"message_delta","usage":{"output_tokens":800,"iterations":iterations}}));
    }
    let context = || sink.with_dom(|dom| context_rows(dom)[0].to_owned());
    assert_eq!(context(), "109 context tokens, 12 1-hour cache tokens");
    mapper.stream(json!({"type":"message_delta","usage":{"iterations":[{"type":"message"},{"type":"advisor"},
        {"type":"message"},{"type":"advisor"},{"type":"message","input_tokens":88}]}}));
    assert_eq!(context(), "88 context tokens, 12 1-hour cache tokens");
    mapper.stream(json!({"type":"message_delta","usage":{"iterations":[{"type":"message"}]}}));
    sink.with_dom(|dom| assert!(context_rows(dom).is_empty()));
    mapper.stream(json!({"type":"message_start","message":{"id":"two","usage":{"input_tokens":49}}}));
    mapper.handle(json!({"type":"result","subtype":"success","usage":{"input_tokens":900,"output_tokens":800}})).unwrap();
    let dom = sink.dom();
    assert_eq!(context(), "49 context tokens");
    let billed = dom.iter().find(|n| n.kind == E::Usage).unwrap();
    assert_eq!(billed.int_attr(attr::INPUT_TOKENS), Some(900));
    assert_eq!(billed.int_attr(attr::OUTPUT_TOKENS), Some(800));
}

#[test]
fn claude_context_usage_honors_the_configured_target_and_clears_between_turns() {
    let config = SessionConfig {
        session_id: "context-fixture".into(),
        env: [("CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(), "120k".into()),
            ("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".into(), "50".into())].into_iter().collect(),
        ..Default::default()
    };
    let (sink, mut mapper) = Mapper::for_test(&config);
    mapper.configure_context(&config);
    mapper.open_turn(&owner_prompt("first"), "turn-one").unwrap();
    mapper.stream(json!({"type":"message_start",
        "message":{"id":"msg-one","usage":{"input_tokens":1_000,"cache_read_input_tokens":2_000}}}));
    mapper.handle(json!({"type":"result","subtype":"success","modelUsage":{"model":{"contextWindow":200_000}}})).unwrap();
    assert_eq!(context_rows(&sink.dom())[0], "3000 / 200000 context tokens, configured auto-compact target 60000 tokens");

    mapper.open_turn(&owner_prompt("second"), "turn-two").unwrap();
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
    assert_eq!(context_rows(&sink.dom()).len(), 1);
}

#[test]
fn claude_stream_usage_keeps_known_counts_until_the_next_message() {
    let (sink, mut mapper) = mapper_fixture("partial-usage");
    mapper.open_turn(&owner_prompt("first"), "turn").unwrap();
    mapper.stream(json!({"type":"message_start","message":{"id":"one","usage":{
        "input_tokens":100, "output_tokens":4, "cache_read_input_tokens":50, "cache_creation_input_tokens":20,
        "cache_creation":{"ephemeral_5m_input_tokens":15, "ephemeral_1h_input_tokens":5}
    }}}));
    mapper.stream(json!({"type":"message_delta","usage":{
        "input_tokens":null, "output_tokens":7, "cache_read_input_tokens":0, "cache_creation_input_tokens":null,
        "cache_creation":{"ephemeral_5m_input_tokens":null, "ephemeral_1h_input_tokens":0}
    }}));
    assert_eq!(context_rows(&sink.dom()), ["127 context tokens, 15 5-minute cache tokens"]);
    mapper.stream(json!({"type":"message_start","message":{"id":"two"}}));
    assert!(context_rows(&sink.dom()).is_empty());
    mapper.stream(json!({"type":"message_delta","usage":{"input_tokens":null}}));
    mapper.stream(json!({"type":"message_stop"}));
    mapper.handle(json!({"type":"result","subtype":"success","usage":{"output_tokens":300}})).unwrap();
    assert!(context_rows(&sink.dom()).is_empty());
    assert_eq!(sink.dom().iter().filter(|node| node.kind == E::Usage).count(), 1);
}

#[test]
fn claude_reporting_uses_the_current_stream_and_ignores_an_old_terminal_result() {
    let (sink, mut mapper) = Mapper::for_test(&SessionConfig {
        session_id: "replaced-stream".into(), model: Some("configured".into()), ..Default::default()
    });
    mapper.open_turn(&owner_prompt("first"), "turn-one").unwrap();
    mapper.stream(json!({"type":"message_start",
        "message":{"id":"first","model":"configured","usage":{"input_tokens":1_000}}}));
    mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":"turn-one",
        "modelUsage":{"configured":{"contextWindow":200_000}}})).unwrap();

    mapper.open_turn(&owner_prompt("second"), "turn-two").unwrap();
    mapper.stream(json!({"type":"message_start",
        "message":{"id":"tool-use","model":"configured","usage":{"input_tokens":21,
            "cache_creation":{"ephemeral_5m_input_tokens":10}}}}));
    mapper.stream(json!({"type":"message_start",
        "message":{"id":"response","model":"actual"}}));
    mapper.stream(json!({"type":"message_delta","usage":{"output_tokens":7}}));
    mapper.handle(json!({"type":"result","subtype":"error","user_message_uuid":"turn-one",
        "is_error":true,"result":"529 overloaded",
        "modelUsage":{"actual":{"contextWindow":100_000}}})).unwrap();

    let dom = sink.dom();
    assert_eq!(context_rows(&dom), ["1000 / 200000 context tokens", "7 context tokens"]);
    assert!(!dom.iter().any(|node| node.str_attr(attr::TYPE) == Some("rate_limit")));
    assert_eq!(mapper.state(), SessionState::Running);

    mapper.handle(json!({"type":"result","subtype":"error","user_message_uuid":"turn-two",
        "is_error":true,"result":"429 rate limit","modelUsage":{
            "configured":{"contextWindow":200_000}, "actual":{"contextWindow":1_000_000}
        }})).unwrap();
    let dom = sink.dom();
    assert_eq!(context_rows(&dom), ["1000 / 200000 context tokens", "7 / 1000000 context tokens"]);
    let notices: Vec<_> = dom.iter().filter(|node| node.str_attr(attr::TYPE) == Some("rate_limit")).collect();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].str_attr("failure"), Some("rate_limited"));
}

#[test]
fn an_independent_native_abort_keeps_the_next_steer_until_its_own_result() {
    let (sink, mut mapper) = Mapper::for_test(&SessionConfig::default());
    let first = mapper.open_turn(&owner_prompt("opening prompt"), "opening").unwrap();
    mapper.steer(owner_prompt("next turn"), "next").unwrap();
    mapper.handle(json!({"type":"result","terminal_reason":"aborted_streaming","user_message_uuid":"opening"})).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":"next"})).unwrap();
    let dom = sink.dom();
    assert_eq!(dom.get(first).unwrap().str_attr(attr::STATUS), Some("cancelled"));
    let user = dom.iter().find(|node| node.is_user_message() && node.str_attr(attr::ID) == Some("next")).unwrap();
    let turn = dom.iter().find(|node| node.kind == E::Turn && node.str_attr(attr::ID) == Some("next")).unwrap();
    assert_eq!(user.parent, turn.id);
    assert_eq!(turn.str_attr(attr::STATUS), Some("done"));
    assert!(!mapper.has_pending_steers());
}

#[test]
fn claude_steer_echoes_are_acknowledged_and_shutdown_cancels_unconsumed_steers() {
    let (sink, mut mapper) = mapper_fixture("steer-fixture");
    mapper.open_turn(&owner_prompt("initial prompt"), "initial").unwrap();
    mapper.steer(owner_prompt("accepted steer"), "steer-one").unwrap();
    mapper.steer(owner_prompt("unconsumed steer"), "steer-two").unwrap();

    mapper.handle(json!({
        "type": "user", "uuid": "steer-one", "isReplay": true,
        "message": { "role": "user", "content": "accepted steer" }
    })).unwrap();
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

    let dom = sink.dom();
    assert!(mapper.has_pending_steers());
    assert_eq!(dom.iter().find(|node| node.str_attr(attr::ID) == Some("steer-two")).unwrap().str_attr(attr::STATUS), Some("streaming"));
    mapper.close_cancelled().unwrap();
    let dom = sink.dom();
    let statuses = |id| dom.iter().filter(|node| {
        node.kind == E::Message && node.str_attr(attr::ID) == Some(id)
    }).map(|node| node.str_attr(attr::STATUS)).collect::<Vec<_>>();
    assert_eq!(statuses("steer-one"), [Some(MessageStatus::Done.as_str())]);
    assert_eq!(statuses("steer-two"), [Some(MessageStatus::Cancelled.as_str())]);
}

#[test]
fn approval_without_linked_call_preserves_input_and_session_scope() {
    let (sink, mut mapper) = Mapper::for_test(&SessionConfig::default());
    let turn = mapper.open_turn(&owner_prompt("Check the current branch"), "turn").unwrap();
    let input = json!({"command": "git branch --show-current"});
    mapper.on_can_use_tool("permission-request", json!({
        "tool_name": "Bash", "tool_use_id": "unseen-call", "description": "Show the current branch", "input": input,
        "permission_suggestions": [
            {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "git branch *"}],
             "behavior": "allow", "destination": "localSettings"}
        ]
    }), true).unwrap();
    let dom = sink.dom();
    let card = dom.children_of_kind(turn, E::Decision).find(|node| node.is_waiting_decision()).unwrap();
    assert_eq!(card.text, "Show the current branch");
    let preview: Value = serde_json::from_str(card.str_attr("x-claude-decision-input").unwrap()).unwrap();
    assert_eq!(preview, input);
    let scope: Value = serde_json::from_str(card.str_attr("x-claude-session-permissions").unwrap()).unwrap();
    assert_eq!(scope[0]["rules"][0]["ruleContent"], "git branch *");
    assert_eq!(scope[0]["destination"], "session");
}

#[test]
fn allow_session_rewrites_suggestion_destinations_to_session() {
    let (sink, mut mapper) = mapper_fixture("allow-session");
    mapper.handle(json!({"type": "control_request", "request_id": "req-1", "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "ls"},
        "permission_suggestions": [
            {"type": "addRules", "rules": [{"toolName": "Bash"}], "behavior": "allow", "destination": "localSettings"},
            {"type": "addRules", "rules": [{"toolName": "Read"}], "behavior": "allow", "destination": "userSettings"},
            {"type": "setMode", "mode": "acceptEdits", "destination": "projectSettings"}
        ]
    }})).unwrap();
    let dom = sink.dom();
    let card = dom.iter().find(|node| node.is_waiting_decision()).unwrap();
    let answer = Answer { values: vec![answer::ALLOW_SESSION.into()], reason: None, by: "u".into() };
    let line = mapper.answer(card.id, answer).unwrap().unwrap();
    let resp = &line["response"]["response"];
    assert_eq!(resp["updatedInput"], json!({"command":"ls"}));
    let perms = resp["updatedPermissions"].as_array().unwrap();
    assert_eq!(resp["updatedPermissions"], serde_json::from_str::<Value>(card.str_attr("x-claude-session-permissions").unwrap()).unwrap());
    assert_eq!(perms.len(), 3);
    assert!(perms.iter().all(|p| p["destination"] == "session"));
    assert_eq!(perms[0]["rules"][0]["toolName"], "Bash");
    assert_eq!(perms[2]["mode"], "acceptEdits");
}
