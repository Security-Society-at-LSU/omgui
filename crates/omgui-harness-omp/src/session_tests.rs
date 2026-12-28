use omgui_harness_api::{CacheWarming, InterruptMode, QueueMode};
use super::*;
#[cfg(unix)]
#[path = "../tests/support/mod.rs"]
mod support;
#[cfg(unix)]
use omgui_harness::testing::{FakeProcess, assert_startup_error, reply};
#[cfg(unix)]
use support::{fake_adapter, session_script};

#[path = "../tests/support/isolation.rs"]
mod isolation;
use isolation::{HELP, assert_isolated};

fn omp(memory: MemoryMode) -> (tempfile::TempDir, OmpAdapterConfig) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = OmpAdapterConfig::new("owner", dir.path());
    assert_eq!(config.memory, MemoryMode::AppDigests);
    config.memory = memory;
    (dir, config)
}

fn tool(name: &str, read_only: bool, destructive: bool) -> ToolSpec {
    ToolSpec {
        name: name.into(), description: String::new(), input_schema: json!({}), read_only, destructive,
        run: Arc::new(|_, _| Box::pin(async { Ok(omgui_tools_api::ToolOutput::text("")) })),
    }
}

fn policy_for(mode: &str, session: &SessionConfig) -> Json {
    let settings = json!({"tools.approvalMode":{"value":mode},"tools.approval":{"value":{}},"bash.patterns":{"value":[]}});
    writable_policy(&settings, AccessLevel::Edits, session).unwrap().1
}

fn overlays(args: &[OsString]) -> Vec<String> {
    args.windows(2).filter(|w| w[0] == "--config").map(|w| std::fs::read_to_string(&w[1]).unwrap()).collect()
}

fn last_overlay(options: &SpawnOptions) -> Json {
    serde_json::from_str(overlays(&options.args).last().unwrap()).unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn failed_access_probe_is_unknown_and_preserves_verified_support() {
    let help = "  --no-tools    load no MCP, extensions or custom tools\n";
    let (adapter, fake) = fake_adapter("", help, "test", "19.4.1");
    let ready = adapter.availability().await;
    assert!(ready.is_ready());
    assert_eq!(adapter.delegation_access(), &[AccessLevel::ReadOnly]);

    std::fs::write(fake.dir().join("help-stderr"), format!("{:2048}help probe stderr", "")).unwrap();
    let unknown = adapter.availability().await;
    assert_eq!(unknown.status, AvailabilityStatus::Unknown);
    assert_eq!(unknown.detail.as_deref(), Some("probe_failed: --help exit 1"));
    assert_eq!(unknown.executable, ready.executable);
    assert_eq!(unknown.version, ready.version);
    assert_eq!(adapter.delegation_access(), &[AccessLevel::ReadOnly]);

    let config = SessionConfig {
        delegated_access: Some(AccessLevel::ReadOnly), ..fake.config("child")
    };
    let error = adapter.start(config, Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.message, "probe_failed: --help exit 1");
}

#[cfg(unix)]
#[tokio::test]
async fn delegated_launch_reports_target_and_source_config_probe_failures() {
    let help = "  --approval-mode <value>    always-ask|always-ask-cached|write|yolo\n  --no-extensions\n";
    let (adapter, fake) = fake_adapter("", help, "test", "19.0.0");
    let source = fake.dir().join("source");
    let checkout = fake.dir().join("checkout");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&checkout).unwrap();
    let config = SessionConfig {
        cwd: checkout.clone(), session_id: "child".into(), delegated_access: Some(AccessLevel::Edits),
        delegation_source_cwd: Some(source.clone()), ..Default::default()
    };
    let launch_error = || async {
        adapter.start(config.clone(), Arc::new(MemorySink::new())).await.err().unwrap().message
    };

    assert_eq!(launch_error().await, "probe_failed: config exit 1");
    std::fs::write(checkout.join("native-policy.json"), "{}").unwrap();
    assert_eq!(launch_error().await, "probe_failed: config exit 1");
    std::fs::write(source.join("native-policy.json"), "invalid JSON").unwrap();
    assert_eq!(launch_error().await, "probe_failed: config JSON exit 0");
}

#[test]
fn omp_memory_skips_context_and_refused_built_ins_are_dropped() {
    let (_dir, config) = omp(MemoryMode::OmpMemory);
    let session = SessionConfig { context: Some("Ctx".into()), disabled_tools: vec!["bash".into()], ..Default::default() };
    let mut opts = config.spawn_options(&session, Some("f.jsonl")).unwrap();
    assert!(!opts.args.iter().any(|a| a == "--append-system-prompt"));
    assert!(overlays(&opts.args).is_empty());
    assert!(opts.args.windows(2).any(|w| w[0] == "--resume" && w[1] == "f.jsonl"));
    assert!(drop_unavailable_tools(&mut opts, "Error: Built-in tools unavailable in this session: find, lsp."));
    let tools = opts.args.last().unwrap().to_string_lossy().into_owned();
    assert!(tools.starts_with("--tools=read,") && !tools.contains("find") && !tools.contains("lsp") && !tools.contains("bash"), "{tools}");
    assert!(!drop_unavailable_tools(&mut opts, "Error: Built-in tool unavailable in this session: find."));
}

#[test]
fn delegated_tool_refusals_do_not_restore_default_tools() {
    let (dir, config) = omp(MemoryMode::AppDigests);
    let mut session = SessionConfig {
        cwd: dir.path().join("worktree"), delegated_access: Some(AccessLevel::ReadOnly),
        disabled_tools: DEFAULT_TOOLS.iter().filter(|&&tool| tool != "find").map(|&tool| tool.to_owned()).collect(),
        ..Default::default()
    };
    let mut opts = config.spawn_options(&session, None).unwrap();
    opts.args.push(tools_arg(&["find"]));
    assert_eq!(opts.cwd.as_deref(), Some(session.cwd.as_path()));
    assert!(drop_unavailable_tools(&mut opts, "Error: Built-in tools unavailable in this session: find."));
    let assert_empty_native_set = |opts: SpawnOptions| {
        assert_eq!(opts.args.iter().filter(|arg| *arg == "--no-tools").count(), 1);
        assert!(opts.args.iter().all(|arg| !arg.to_string_lossy().starts_with("--tools=")));
    };
    assert_empty_native_set(opts);
    session.disabled_tools.push("find".into());
    assert_empty_native_set(config.spawn_options(&session, None).unwrap());
}

#[test]
fn both_task_and_subagent_disable_native_task() {
    let (_dir, config) = omp(MemoryMode::AppDigests);
    for disabled in ["task", "subagent"] {
        let session = SessionConfig { disabled_tools: vec![disabled.into()], ..Default::default() };
        let opts = config.spawn_options(&session, None).unwrap();
        let tools = opts.args.iter().find_map(|arg| arg.to_str()?.strip_prefix("--tools=")).unwrap();
        assert!(tools.split(',').any(|tool| tool == "read"), "{tools}");
        assert!(!tools.split(',').any(|tool| matches!(tool, "task" | "subagent")), "{tools}");

        let policy = policy_for("write", &session);
        assert_eq!(policy["tools"]["approval"]["task"], "deny");
    }
}

#[test]
fn disabled_lsp_excludes_automatic_diagnostics_too() {
    let (_dir, config) = omp(MemoryMode::AppDigests);
    let session = SessionConfig { disabled_tools: vec!["lsp".into()], ..Default::default() };
    let options = config.spawn_options(&session, None).unwrap();
    let tools = options.args.iter().find_map(|arg| arg.to_str()?.strip_prefix("--tools=")).unwrap();
    assert!(options.args.iter().any(|arg| arg == "--no-lsp"));
    assert!(!tools.split(',').any(|name| name == "lsp"));
}

#[test]
fn omp_launch_discards_approval_modes_from_other_adapters() {
    let (_dir, mut config) = omp(MemoryMode::AppDigests);
    let session = SessionConfig { approval_mode: Some("acceptEdits".into()), ..Default::default() };
    config.approval_mode = Some("always-ask".into());
    let args = config.spawn_options(&session, None).unwrap().args;
    assert!(args.windows(2).any(|w| w[0] == "--approval-mode" && w[1] == "always-ask"));
    config.approval_mode = Some("bypassPermissions".into());
    assert!(!config.spawn_options(&session, None).unwrap().args.iter().any(|arg| arg == "--approval-mode"));
}

#[test]
fn sandbox_only_launch_keeps_the_workers_harness_off_host_tools() {
    let dir = tempfile::tempdir().unwrap();
    let config = OmpAdapterConfig {
        memory: MemoryMode::OmpMemory, approval_mode: Some("yolo".into()), ..OmpAdapterConfig::new("owner", dir.path().join("state"))
    };
    for delegated_access in [None, Some(AccessLevel::Full)] {
        let session = SessionConfig {
            approval_mode: Some("yolo".into()), sandbox_only: true, delegated_access,
            disabled_tools: vec!["bash".into()], ..Default::default()
        };
        let args = config.spawn_options(&session, None).unwrap().args;
        assert_isolated(&args, None, &SANDBOX_FLAGS);
    }
}

#[test]
fn sandbox_launch_needs_every_isolation_flag_and_strict_no_tools() {
    assert!(sandbox_support(HELP));
    assert!(!sandbox_support(&HELP.replace("load no MCP,", "run tools,")), "no-tools must promise no MCP");
    assert!(!sandbox_support(&HELP.replace("(always-ask|always-ask-cached|write|yolo)", "(write|yolo)")), "always-ask must be available");
    for flag in &SANDBOX_FLAGS[1..] {
        assert!(!sandbox_support(&HELP.replace(flag, "--unrelated")), "{flag} must be required");
    }
}

#[test]
fn sandbox_policy_allows_only_registered_host_tools() {
    let tools = vec![tool("sandbox_bash", false, false), tool("sandbox_read", false, false)];
    let policy = sandbox_policy(&tools);
    assert_eq!((policy["extensions"].clone(), policy["mcp"]["enableProjectConfig"].clone()), (json!([]), json!(false)));
    assert_eq!(policy["tools"]["approval"], json!({"sandbox_bash": "allow", "sandbox_read": "allow"}));
    assert_eq!(unexpected_tool(&[json!({"name": "sandbox_read"}), json!({"name": "bash"})], &[], &tools, true), Some("bash"));
    assert_eq!(unexpected_tool(&[json!({"name": "sandbox_bash"}), json!({"name": "sandbox_read"})], &[], &tools, true), None);
    assert_eq!(unexpected_tool(&[json!({})], &[], &tools, true), None);
    assert_eq!(unexpected_tool(&[json!({})], &[], &tools, false), Some("an unnamed tool"));
}

#[test]
fn disabled_host_aliases_do_not_change_omp_builtin_tool_rules() {
    let (_dir, config) = omp(MemoryMode::OmpMemory);
    let session = SessionConfig {
        session_id: "host-aliases".into(),
        host_tools: vec![tool("read", true, false), tool("board_post", true, false), tool("delegate", false, false)],
        disabled_tools: vec!["loa__read".into(), "mcp__omgui_1234abcd_loa_board_post".into(), "mcp__foreign__delegate".into()],
        ..Default::default()
    };
    assert_eq!(enabled_builtins(&["read", "task"], &session.disabled_tools), ["read", "task"]);
    assert_eq!(enabled_builtins(&["read", "task"], &["subagent".into()]), ["read"]);
    assert!(!host_tool_disabled(&["subagent".into()], "task"));
    let options = config.spawn_options(&session, None).unwrap();
    assert_eq!(options.host_tools.iter().map(|spec| spec.name.as_str()).collect::<Vec<_>>(), ["delegate"]);
    let policy = policy_for("yolo", &session);
    assert_eq!(policy["tools"]["approval"]["board_post"], "deny");
    assert_eq!(policy["tools"]["approval"]["read"], "deny");
    assert!(policy["tools"]["approval"].get("delegate").is_none());
}

#[test]
fn omp_allows_read_only_host_tools_and_still_asks_for_the_rest() {
    let (_dir, config) = omp(MemoryMode::OmpMemory);
    let session = SessionConfig {
        session_id: "s1".into(),
        host_tools: vec![tool("board_post", true, false), tool("delegate", false, false), tool("bash", true, false), tool("delete", true, true)],
        ..Default::default()
    };
    let policy = last_overlay(&config.spawn_options(&session, None).unwrap());
    assert_eq!(policy["tools"]["approval"], json!({"board_post": "allow"}));
    let session = SessionConfig { host_tools: vec![tool("delegate", false, false)], ..session };
    assert!(overlays(&config.spawn_options(&session, None).unwrap().args).is_empty());
}

#[test]
fn disabled_host_tools_are_removed_from_discovery_and_denied_in_policy() {
    let (_dir, config) = omp(MemoryMode::OmpMemory);
    let session = SessionConfig {
        session_id: "s1".into(),
        host_tools: vec![tool("board_post", true, false), tool("delegate", false, false)],
        disabled_tools: vec!["mcp__loa__board_post".into(), "loa/delegate".into()],
        ..Default::default()
    };
    let opts = config.spawn_options(&session, None).unwrap();
    assert!(opts.host_tools.is_empty());
    assert!(overlays(&opts.args).is_empty());
    let policy = policy_for("yolo", &session);
    assert_eq!(policy["tools"]["approval"]["board_post"], "deny");
    assert_eq!(policy["tools"]["approval"]["delegate"], "deny");
}

#[test]
fn omp_routes_host_delegate_to_native_tasks_by_default_only_outside_capped_access() {
    let (_dir, config) = omp(MemoryMode::OmpMemory);
    let mut session = SessionConfig {
        instructions: Some("Keep the operator's instructions.".into()),
        host_tools: vec![ToolSpec { run: Arc::new(|_, _| Box::pin(async { unreachable!() })), ..tool("delegate", false, false) }],
        ..Default::default()
    };
    let prompt = |session: &SessionConfig| {
        let opts = config.spawn_options(session, None).unwrap();
        let path = &opts.args.windows(2).find(|pair| pair[0] == "--append-system-prompt").unwrap()[1];
        std::fs::read_to_string(path).unwrap()
    };
    let ordinary = prompt(&session);
    assert!(ordinary.starts_with("Keep the operator's instructions.\n\n"));
    assert!(ordinary.contains("built-in `task` tool") && ordinary.contains("explicitly requested separate CLI session"));
    for access in [AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Edits] {
        session.delegated_access = Some(access);
        assert_eq!(prompt(&session), "Keep the operator's instructions.");
    }
}

fn broker(endpoint: &str, token: &str) -> omgui_harness_api::LspBroker {
    omgui_harness_api::LspBroker {
        command: std::env::current_exe().unwrap(), endpoint: endpoint.parse().unwrap(), token: token.into(),
    }
}

#[test]
fn broker_routes_native_rust_only_and_keeps_credentials_private() {
    let (dir, config) = omp(MemoryMode::AppDigests);
    let route = broker("127.0.0.1:12345", "private-lsp-credential");
    let mut session = SessionConfig {
        cwd: dir.path().to_owned(), lsp_broker: Some(route.clone()), approval_mode: Some("yolo".into()),
        ..Default::default()
    };
    let (opts, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let plugin = plugin.unwrap();
    let root = plugin.path().to_owned();
    let env = |name: &str| &opts.env.iter().find(|(key, _)| key == name).unwrap().1;
    assert_eq!(env("OMGUI_LSP_ENDPOINT"), "127.0.0.1:12345");
    assert_eq!(env("PI_DISABLE_LSPMUX"), "1");
    let token = Path::new(env("OMGUI_LSP_TOKEN_FILE"));
    assert_eq!(token.parent(), Some(root.as_path()));
    assert_eq!(std::fs::read_to_string(token).unwrap(), route.token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(token).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(!format!("{session:?} {:?} {:?}", opts.args, opts.env).contains(&route.token));
    assert!(!opts.args.iter().any(|arg| arg == "--append-system-prompt" || arg == "--no-lsp"));
    assert!(opts.args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "yolo"));
    let lsp: Json = serde_json::from_slice(&std::fs::read(root.join(".lsp.json")).unwrap()).unwrap();
    let bridge = Path::new(lsp["servers"]["rust-analyzer"]["command"].as_str().unwrap());
    assert!(bridge.is_absolute() && bridge.is_file());
    #[cfg(unix)]
    {
        assert_eq!(bridge, root.join("rust-analyzer"));
        assert_eq!(std::fs::read_link(bridge).unwrap(), route.command);
    }
    assert_eq!(lsp, json!({"servers":{"rust-analyzer":{"command":bridge,"args":["lsp-bridge"]}}}));
    let policy = last_overlay(&opts);
    assert_eq!(policy["lsp"]["shared"], false);
    assert_eq!(policy["task"]["workerThreads"], 0);
    assert!(policy.get("tools").is_none());
    drop(plugin);
    assert!(!root.exists());

    session.approval_mode = None;
    session.delegated_access = Some(AccessLevel::Full);
    session.delegation_source_cwd = Some(session.cwd.clone());
    session.env.insert("OMGUI_LSP_TOKEN_FILE".into(), "parent-token".into());
    session.env.insert("OMGUI_LSP_ENDPOINT".into(), "parent-endpoint".into());
    session.env.insert("OMGUI_LSP_TOKEN".into(), "parent-secret".into());
    let (worker, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let worker_root = plugin.unwrap();
    assert_ne!(worker_root.path(), root);
    assert!(worker.args.iter().any(|arg| arg == "--omgui-shared-lsp"));
    assert!(worker.args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "yolo"));
    assert!(!worker.env.iter().any(|(_, value)| value.to_string_lossy().starts_with("parent-")));
    assert_eq!(std::fs::read_to_string(worker_root.path().join("lsp-token")).unwrap(), route.token);
    session.approval_mode = Some("yolo".into());
    session.delegated_access = None;

    session.mcp_servers.push(McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
        url: "http://127.0.0.1:9/loa".into(), headers: Default::default(),
    }});
    let (opts, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let plugin = plugin.unwrap();
    assert_eq!(opts.args.iter().filter(|arg| *arg == "--plugin-dir").count(), 1);
    assert!(plugin.path().join(".mcp.json").is_file() && plugin.path().join(".lsp.json").is_file());
}

#[test]
fn broker_never_leaks_into_restricted_sandbox_or_unrouted_omp() {
    let (dir, config) = omp(MemoryMode::AppDigests);
    let session = SessionConfig {
        cwd: dir.path().to_owned(), lsp_broker: Some(broker("127.0.0.1:12345", "secret")),
        env: [("OMGUI_LSP_TOKEN_FILE".into(), "inherited".into())].into(), ..Default::default()
    };
    let check = |session: &SessionConfig| {
        let (options, plugin) = config.spawn_options_with_mcp(session, None).unwrap();
        assert!(plugin.is_none());
        assert!(!options.env.iter().any(|(key, _)| key.to_string_lossy().starts_with("OMGUI_LSP_")));
        assert!(options.env_remove.iter().any(|key| key == "OMGUI_LSP_TOKEN_FILE"));
        if session.lsp_broker.is_some() { assert!(options.args.iter().any(|arg| arg == "--no-lsp")); }
    };
    for access in [AccessLevel::Full, AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Edits] {
        let mut delegated = SessionConfig { delegated_access: Some(access), ..session.clone() };
        check(&delegated);
        if access != AccessLevel::Full {
            delegated.delegation_source_cwd = Some(session.cwd.clone());
            check(&delegated);
        }
    }
    let unrestricted = SessionConfig {
        delegation_source_cwd: Some(session.cwd.clone()), approval_mode: Some("yolo".into()), ..session
    };
    for restricted in [
        SessionConfig { approval_mode: Some("always-ask".into()), ..unrestricted.clone() },
        SessionConfig { disabled_tools: vec!["read".into()], ..unrestricted.clone() },
        SessionConfig { sandbox_only: true, ..unrestricted.clone() },
        SessionConfig { app_plan: true, ..unrestricted.clone() },
        SessionConfig { lsp_broker: None, ..unrestricted },
    ] {
        check(&restricted);
    }
}

#[test]
fn broker_configuration_fails_closed_before_writing_a_credential() {
    let dir = tempfile::tempdir().unwrap();
    let mut route = broker("127.0.0.1:0", "secret");
    let reject = |route: &omgui_harness_api::LspBroker| {
        let mut opts = SpawnOptions::new("omp");
        let error = crate::configure_lsp_broker(route, dir.path(), dir.path(), &mut opts).unwrap_err();
        assert!(opts.env.is_empty() && opts.args.is_empty() && dir.path().read_dir().unwrap().next().is_none());
        error
    };
    assert_eq!(reject(&route).message, "OMGUI shared LSP endpoint is unavailable");
    route.endpoint = "192.0.2.1:12345".parse().unwrap();
    assert_eq!(reject(&route).code, Errc::InvalidArgument);
    route.endpoint = "[::1]:12345".parse().unwrap();
    route.command = "omgui-bridge".into();
    assert_eq!(reject(&route).code, Errc::InvalidArgument);
    route.command = dir.path().join("missing");
    assert_eq!(reject(&route).code, Errc::NotFound);
}

#[test]
fn omp_serves_session_mcp_servers_from_a_plugin_dir() {
    let (dir, config) = omp(MemoryMode::AppDigests);
    let session = SessionConfig {
        session_id: "child".into(), cwd: dir.path().to_owned(),
        mcp_servers: vec![McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
            url: "http://127.0.0.1:9/loa".into(),
            headers: std::collections::BTreeMap::from([("Authorization".to_owned(), "Bearer token".to_owned())]),
        }}],
        ..Default::default()
    };
    let (options, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let plugin = plugin.expect("a per-launch MCP plugin directory");
    let pair = options.args.windows(2).find(|pair| pair[0] == "--plugin-dir").expect("--plugin-dir");
    assert_eq!(PathBuf::from(&pair[1]), plugin.path());
    let mcp: Json = serde_json::from_slice(&std::fs::read(plugin.path().join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["loa"]["type"], "http");
    assert_eq!(mcp["mcpServers"]["loa"]["url"], "http://127.0.0.1:9/loa");
    assert_eq!(mcp["mcpServers"]["loa"]["headers"]["Authorization"], "Bearer token");
    assert_eq!(mcp["mcpServers"]["loa"]["timeout"], 1_560_000);
    let presentation = last_overlay(&options);
    assert_eq!(presentation, json!({"tools":{"commands":false},"mcp":{"evalNamespaces":false,"namespaceThreshold":0}}));
    let context_path = &options.args.windows(2).find(|pair| pair[0] == "--append-system-prompt").unwrap()[1];
    let context = std::fs::read_to_string(context_path).unwrap();
    assert!(context.contains("built-in `task` tool") && context.contains("not as a fallback"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(plugin.path()).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(plugin.path().join(".mcp.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let root = plugin.path().to_owned();
    drop(plugin);
    assert!(!root.exists(), "dropping the session removes the bearer token from disk");

    let mut session = session;
    session.mcp_servers[0].name = "user-mcp".into();
    let (options, _plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    assert_eq!(overlays(&options.args), overlays(&config.spawn_options(&session, None).unwrap().args),
        "a session with only user MCP servers keeps its own tool presentation");
    assert!(!options.args.iter().any(|arg| arg == "--append-system-prompt"));
}

fn event(raw: Json) -> Event {
    serde_json::from_value(raw).unwrap()
}

#[test]
fn rpc_commands_and_picker_mapping() {
    assert_eq!(event(json!({"type": "advisor_cost_changed"})), Event::AdvisorCostChanged);
    let gev = event(json!({"type": "goal_updated", "goal": {"id": "g1", "objective": "test", "status": "active", "tokensUsed": 42, "tokenBudget": 100}}));
    assert!(matches!(gev, Event::GoalUpdated { goal: Some(g) } if g.objective == "test" && g.tokens_used == 42 && g.token_budget == Some(100)));
    let row = RpcModelPickerRow { provider: "anthropic".into(), id: "claude".into(), name: "Claude".into(), thinking: vec!["low".into(), "high".into()] };
    let m = picker_model(row);
    assert_eq!(m.id, "anthropic/claude");
    assert_eq!(m.efforts, vec!["low", "high"]);
    let tree = vec![json!({
        "entry": {"id": "u1", "type": "message", "message": {"role": "user", "content": "first"}},
        "children": [
            {"entry": {"id": "u2-old", "type": "message", "message": {"role": "user", "content": "abandoned"}}, "children": []},
            {"entry": {"id": "u2-live", "type": "message", "message": {"role": "user", "content": "active"}}, "children": []}
        ]
    })];
    assert_eq!(branch_user_messages(&tree, "u2-live").collect::<Vec<_>>(), [("u1", Cow::Borrowed("first")), ("u2-live", Cow::Borrowed("active"))]);
    let parts = json!({"entry":{"type":"message","id":"blocks","message":{"role":"user","content":[
        {"type":"text","text":"one"},{"type":"image","text":"ignore"},{"type":"text","text":"two"}
    ]}}});
    assert_eq!(branch_user_messages(&[parts], "blocks").next(), Some(("blocks", Cow::Borrowed("onetwo"))));
}

#[test]
fn rpc_session_effort_preserves_auto_over_the_effective_level() {
    for (raw, expected) in [
        (json!({"sessionId":"s", "configuredThinkingLevel":"auto", "thinkingLevel":"high"}), "auto"),
        (json!({"sessionId":"s", "thinkingLevel":"medium"}), "medium"),
    ] {
        let state: rpc::SessionState = serde_json::from_value(raw).unwrap();
        assert_eq!(state.configured_effort(), Some(expected));
    }
}

#[test]
fn omp_commands_serialize_and_results_deserialize() {
    let cases: &[(Command, Json)] = &[
        (Command::NavigateTree { entry_id: "e1".into() }, json!({"type":"navigate_tree","entryId":"e1"})),
        (Command::Goal { op: GoalOp::Create { objective: "ship it".into(), token_budget: Some(5000) } },
            json!({"type":"goal","op":"create","objective":"ship it","token_budget":5000})),
        (Command::GetModelPicker { query: None, limit: Some(10_000) }, json!({"type":"get_model_picker","limit":10000})),
        (Command::SetModel { provider: "openai".into(), model_id: "gpt-5".into(), role: None }, json!({"type":"set_model","provider":"openai","modelId":"gpt-5"})),
        (Command::SetModel { provider: "openai".into(), model_id: "gpt-5".into(), role: Some("plan".into()) }, json!({"type":"set_model","provider":"openai","modelId":"gpt-5","role":"plan"})),
        (Command::SetSessionName { name: "Demo".into() }, json!({"type":"set_session_name","name":"Demo"})),
        (Command::ClearContext, json!({"type":"clear_context"})),
        (Command::CancelSubagent { subagent_id: "sa-1".into() }, json!({"type":"cancel_subagent","subagentId":"sa-1"})),
        (Command::Bash { command: "ls".into(), exclude_from_context: None }, json!({"type":"bash","command":"ls"})),
        (Command::Bash { command: "pwd".into(), exclude_from_context: Some(true) }, json!({"type":"bash","command":"pwd","excludeFromContext":true})),
        (Command::AbortBash, json!({"type":"abort_bash"})),
        (Command::PredictWord { text: "Hello wor".into(), cursor: 9 }, json!({"type":"predict_word","text":"Hello wor","cursor":9})),
        (Command::PredictWordFeedback { text: "Hello".into(), cursor: 5, suggestion: " world".into(), accepted: false }, json!({"type":"predict_word_feedback","text":"Hello","cursor":5,"suggestion":" world","accepted":false})),
        (Command::RemoveQueuedMessage { message: "Use the parser".into(), queue: QueueKind::Steering }, json!({"type":"remove_queued_message","message":"Use the parser","queue":"steering"})),
        (Command::RemoveQueuedMessage { message: "Then test".into(), queue: QueueKind::FollowUp }, json!({"type":"remove_queued_message","message":"Then test","queue":"followUp"})),
        (Command::PromoteQueuedMessage { message: "Then test".into() }, json!({"type":"promote_queued_message","message":"Then test"})),
        (Command::DictationStart { capture_id: "cap-1".into() }, json!({"type":"dictation_start","captureId":"cap-1"})),
        (Command::DictationStop, json!({"type":"dictation_stop"})),
        (Command::Btw { question: "why".into(), record_id: None }, json!({"type":"btw","question":"why"})),
        (Command::Btw { question: "why".into(), record_id: Some("r1".into()) }, json!({"type":"btw","question":"why","recordId":"r1"})),
        (Command::BtwCancel { record_id: None }, json!({"type":"btw_cancel"})),
        (Command::BtwCancel { record_id: Some("r1".into()) }, json!({"type":"btw_cancel","recordId":"r1"})),
        (Command::GetBtwHistory, json!({"type":"get_btw_history"})),
    ];
    for (cmd, expected) in cases {
        assert_eq!(serde_json::to_value(cmd).unwrap(), *expected);
    }
    assert_eq!(event(json!({"type": "queue_update", "steering": ["a"], "followUp": ["b", "c"]})), Event::QueueUpdate { steering: vec!["a".into()], follow_up: vec!["b".into(), "c".into()] });
    assert_eq!(event(json!({"type": "dictation_state", "captureId": "cap-1", "state": "recording"})), Event::DictationState { capture_id: "cap-1".into(), state: "recording".into() });
    assert_eq!(event(json!({"type": "dictation_transcript", "captureId": "cap-1", "text": "hello there"})), Event::DictationTranscript { capture_id: "cap-1".into(), text: "hello there".into() });
    assert_eq!(event(json!({"type": "dictation_end", "captureId": "cap-1", "text": "hello there"})), Event::DictationEnd { capture_id: "cap-1".into(), text: "hello there".into(), error: None });
    assert_eq!(event(json!({"type": "dictation_end", "captureId": "cap-1", "text": "", "error": "stt.enabled is false"})), Event::DictationEnd { capture_id: "cap-1".into(), text: String::new(), error: Some("stt.enabled is false".into()) });
    assert_eq!(event(json!({"type": "btw_record", "record": {"id": "r1", "question": "why", "answer": "", "status": "running", "leafId": null}})), Event::BtwRecord { record: BtwRecord { id: "r1".into(), question: "why".into(), answer: String::new(), status: "running".into(), ..BtwRecord::default() } });
    assert_eq!(event(json!({"type": "btw_delta", "recordId": "r1", "delta": "Two "})), Event::BtwDelta { record_id: "r1".into(), delta: "Two ".into() });
    let bash: BashResult = serde_json::from_value(json!({"output": "ok\n", "exitCode": 0, "cancelled": false})).unwrap();
    assert_eq!((bash.output.as_str(), bash.exit_code, bash.cancelled), ("ok\n", Some(0), false));
    let restored: RestoredQueue = serde_json::from_value(json!({"steering": [{"text": "a", "images": []}], "followUp": [{"text": "b"}]})).unwrap();
    assert_eq!((restored.steering[0].text.as_str(), restored.follow_up[0].text.as_str()), ("a", "b"));
}

#[test]
fn option_commands_serialize() {
    let wire = |option| serde_json::to_value(option_command(option)).unwrap();
    for enabled in [true, false] {
        assert_eq!(wire(SessionOption::Fast(enabled)), json!({"type":"set_fast_mode","enabled":enabled}));
        assert_eq!(wire(SessionOption::Slow(enabled)), json!({"type":"set_slow_mode","enabled":enabled}));
        assert_eq!(wire(SessionOption::AutoCompaction(enabled)), json!({"type":"set_auto_compaction","enabled":enabled}));
        assert_eq!(wire(SessionOption::AutoRetry(enabled)), json!({"type":"set_auto_retry","enabled":enabled}));
    }
    for (mode, label) in [(CacheWarming::Off, "off"), (CacheWarming::Streaming, "streaming"), (CacheWarming::Idle, "idle")] {
        assert_eq!(wire(SessionOption::CacheWarming(mode)), json!({"type":"set_cache_warming","mode":label}));
    }
    for (mode, label) in [(QueueMode::All, "all"), (QueueMode::OneAtATime, "one-at-a-time")] {
        assert_eq!(wire(SessionOption::Steering(mode)), json!({"type":"set_steering_mode","mode":label}));
        assert_eq!(wire(SessionOption::FollowUp(mode)), json!({"type":"set_follow_up_mode","mode":label}));
    }
    for (mode, label) in [(InterruptMode::Immediate, "immediate"), (InterruptMode::Wait, "wait")] {
        assert_eq!(wire(SessionOption::Interrupt(mode)), json!({"type":"set_interrupt_mode","mode":label}));
    }
}

#[cfg(unix)]
fn native_worker_config() -> NativeWorkerConfig {
    NativeWorkerConfig {
        attempt_id: "attempt-1".into(),
        prompt: "Review the diff.".into(),
        model: Some("provider/model".into()),
        effort: None,
        access: AccessLevel::ReadOnly,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn native_worker_private_lane_scopes_tools_and_revokes_cancelled_attempts() {
    use omgui_tools_api::ToolOutput;
    use omgui_harness_api::NativeWorkerState;

    let (dir, omp) = FakeProcess::temporary(r#"> {"type":"ready"}
jam > {"type":"ready","protocolVersion":1,"supportsJamWorkers":true,"jamWorkerAccess":["read-only","full"]}
jam < start_jam_worker start
jam > {"type":"host_tool_call","id":"early","jamAttemptId":"attempt-1","toolName":"identity","arguments":{"attemptId":"other-worker","sessionId":"lead"}}
jam < early
jam > {"type":"host_tool_call","id":"lead-only","jamAttemptId":"attempt-1","toolName":"lead_only","arguments":{}}
jam < lead-only
jam > {"type":"host_tool_call","id":"unknown","jamAttemptId":"other-worker","toolName":"identity","arguments":{}}
jam < unknown
jam > {"type":"host_tool_call","id":"invalid","jamAttemptId":null,"toolName":"identity","arguments":{}}
jam < invalid
jam > {"type":"host_tool_call","id":"missing","toolName":"identity","arguments":{"jamAttemptId":"attempt-1"}}
jam < missing
> {"type":"host_tool_call","id":"spoof","jamAttemptId":"attempt-1","toolName":"identity","arguments":{}}
< spoof
> {"type":"host_tool_call","id":"lead","toolName":"identity","arguments":{"jamAttemptId":"attempt-1"}}
< lead
jam > {"type":"response","id":"{{start}}","command":"start_jam_worker","success":true,"data":{"workerId":"native-7","state":"running"}}
jam < start_jam_worker sibling
jam > {"type":"host_tool_call","id":"sibling-call","jamAttemptId":"other-worker","toolName":"identity","arguments":{"jamAttemptId":"attempt-1"}}
jam < sibling-call
jam > {"type":"response","id":"{{sibling}}","command":"start_jam_worker","success":true,"data":{"workerId":"native-8","state":"running"}}
jam < cancel_jam_worker cancel
jam > {"type":"response","id":"{{cancel}}","command":"cancel_jam_worker","success":true,"data":{"workerId":"native-7","state":"running"}}
jam < get_jam_worker query
jam > {"type":"response","id":"{{query}}","command":"get_jam_worker","success":true,"data":{"workerId":"native-7","state":"cancelled"}}
jam < get_jam_worker missing
jam > {"type":"host_tool_call","id":"stale","jamAttemptId":"attempt-1","toolName":"identity","arguments":{}}
jam < stale
jam > {"type":"host_tool_call","id":"still-live","jamAttemptId":"other-worker","toolName":"identity","arguments":{}}
jam < still-live
jam > {"type":"response","id":"{{missing}}","command":"get_jam_worker","success":false,"code":"unknown_jam_worker","error":"Unknown jam worker"}
"#).unwrap();
    let identity = |ctx: CallCtx, _: Json| async move { Ok(ToolOutput::text(ctx.session_id)) };
    let mut opts = SpawnOptions::new(omp.executable());
    opts.ctx.session_id = "lead".into();
    opts.jam_extension = Some(dir.path().join("jam-launcher.ts"));
    opts.host_tools = vec![
        omgui_tools::typed("identity", "Caller identity", identity),
        omgui_tools::typed("lead_only", "Lead-only identity", identity),
    ];
    let (client, _events) = RpcClient::spawn(opts).await.unwrap();
    assert_eq!(client.native_worker_access(), [AccessLevel::ReadOnly]);
    let mut elevated = native_worker_config();
    elevated.access = AccessLevel::Full;
    assert_eq!(client.start_native_worker(elevated, Vec::new()).await.unwrap_err().code, Errc::Unsupported);
    let tool = omgui_tools::typed("identity", "Worker identity", identity);
    let parameters = tool.input_schema.clone();
    let started = client.start_native_worker(native_worker_config(), vec![tool]).await.unwrap();
    assert_eq!((started.worker_id.as_str(), started.state), ("native-7", NativeWorkerState::Running));
    assert_eq!(client.start_native_worker(native_worker_config(), Vec::new()).await.unwrap_err().code, Errc::Conflict);
    let mut sibling = native_worker_config();
    sibling.attempt_id = "other-worker".into();
    let tool = omgui_tools::typed("identity", "Sibling identity", identity);
    assert_eq!(client.start_native_worker(sibling, vec![tool]).await.unwrap().worker_id, "native-8");
    assert_eq!(client.cancel_native_worker("attempt-1").await.unwrap().state, NativeWorkerState::Running);
    assert_eq!(client.native_worker_status("attempt-1").await.unwrap().state, NativeWorkerState::Cancelled);
    assert_eq!(client.native_worker_status("nonexistent").await.unwrap_err().code, Errc::NotFound);
    client.shutdown(Duration::from_secs(1)).await;

    let mut frames = omp.received_on_jam_lane();
    let start = frames.remove(0);
    assert_eq!(start, json!({
        "type":"start_jam_worker", "id":start["id"], "attemptId":"attempt-1",
        "prompt":"Review the diff.", "model":"provider/model", "access":"read-only",
        "tools":[{"name":"identity","description":"Worker identity","parameters":parameters,"loadMode":"essential"}]
    }));
    let response = |id| frames.iter().find(|frame| frame["type"] == "host_tool_result" && frame["id"] == id).unwrap();
    assert_eq!(response("early")["result"]["content"][0]["text"], "attempt-1");
    assert_eq!(response("sibling-call")["result"]["content"][0]["text"], "other-worker");
    assert_eq!(response("still-live")["result"]["content"][0]["text"], "other-worker");
    for id in ["lead-only", "unknown", "invalid", "missing", "stale"] {
        assert_eq!(response(id)["isError"], true, "{id}");
    }
    let commands: Vec<_> = frames.iter().filter(|frame| frame["type"] != "host_tool_result").map(|frame| {
        (frame["type"].as_str().unwrap(), frame["attemptId"].as_str().unwrap())
    }).collect();
    assert_eq!(commands, [
        ("start_jam_worker", "other-worker"), ("cancel_jam_worker", "attempt-1"),
        ("get_jam_worker", "attempt-1"), ("get_jam_worker", "nonexistent"),
    ]);
    let stdio = omp.received();
    assert_eq!(stdio.len(), 2, "worker commands must not happen on stdio");
    assert_eq!(stdio[0]["id"], "spoof");
    assert_eq!(stdio[0]["isError"], true);
    assert_eq!(stdio[1]["id"], "lead");
    assert_eq!(stdio[1]["result"]["content"][0]["text"], "lead");
}

#[cfg(unix)]
#[tokio::test]
async fn native_worker_requires_a_valid_private_handshake_without_disabling_stdio() {

    let dir = tempfile::tempdir().unwrap();
    let ready = |version, supported, access: &str| json!({
        "type":"ready", "protocolVersion":version, "supportsJamWorkers":supported, "jamWorkerAccess":[access],
    });
    for (install_extension, private_ready) in [
        (false, None),
        (true, None),
        (true, Some(ready(2, true, "read-only"))),
        (true, Some(ready(1, false, "read-only"))),
        (true, Some(ready(1, true, "unrecognized"))),
    ] {
        let mut script = format!("> {}\n", ready(1, true, "read-only"));
        if let Some(private_ready) = private_ready {
            script.push_str(&format!("jam > {private_ready}\n"));
        }
        script.push_str(&reply("get_state", r#"{"mode":"stdio"}"#));
        let omp = FakeProcess::install(dir.path(), &script).unwrap();
        let mut opts = SpawnOptions::new(omp.executable());
        opts.env.push(("OMGUI_JAM_FD".into(), "3".into()));
        opts.jam_extension = install_extension.then(|| dir.path().join("jam-launcher.ts"));
        let (client, _events) = RpcClient::spawn(opts).await.unwrap();
        assert!(client.native_worker_access().is_empty());
        assert_eq!(client.start_native_worker(native_worker_config(), Vec::new()).await.unwrap_err().code, Errc::Unsupported);
        assert_eq!(client.request::<Json>(Command::GetState).await.unwrap(), json!({"mode":"stdio"}));
        client.shutdown(Duration::from_secs(1)).await;
        assert_eq!(omp.env().get("OMGUI_JAM_FD").map(String::as_str), install_extension.then_some("3"));
        assert!(omp.received_on_jam_lane().is_empty());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn app_plan_rejects_unsafe_or_unverified_roster() {
    let weak = "  --no-tools    Run the named tools.";
    let zero_help = HELP.replace("Allow only the built-in tools named in --tools; load no MCP,", "load no MCP,");
    for (help, roster, disabled, expected) in [
        (weak, None, None, Err((Errc::Unsupported, "verified read-only plan session"))),
        (HELP, None, None, Err((Errc::Unsupported, "read-only roster"))),
        (HELP, Some(json!([{"name":"read"},{"name":"bash"}])), None, Err((Errc::PermissionDenied, "bash"))),
        (HELP, Some(json!([{"name":"read"},{"description":"missing name"}])), None, Err((Errc::PermissionDenied, "unnamed tool"))),
        (HELP, Some(json!([{"name":"read"},{"name":"glob"}])), Some("grep"), Ok(Some("--tools=read,glob"))),
        (zero_help.as_str(), Some(json!([])), None, Ok(None)),
    ] {
        let mut state = json!({"sessionId":"native-1","isStreaming":false});
        if let Some(tools) = roster {
            state["dumpTools"] = tools;
        }
        let (adapter, fake) = fake_adapter(&session_script(&state.to_string()), help, "owner", "19.5.0");
        let config = SessionConfig {
            app_plan: true,
            disabled_tools: disabled.into_iter().map(str::to_owned).collect(),
            approval_mode: Some("always-ask".into()), ..fake.config("plan")
        };
        let result = adapter.start(config, Arc::new(MemorySink::new())).await;
        match expected {
            Err((code, needle)) => {
                assert_startup_error(&result.err().unwrap(), code, needle);
                if help == HELP {
                    assert!(!fake.args().is_empty(), "the roster is checked on the running process");
                }
            }
            Ok(pinned) => {
                let session = result.unwrap();
                let args = fake.args();
                assert_isolated(&args, pinned, &SANDBOX_FLAGS);
                assert!(!args.iter().any(|arg| arg == "--plugin-dir"), "a plan launch never loads MCP plugins: {args:?}");
                session.shutdown().await.unwrap();
            }
        }
    }
}

async fn fake_mcp_server(tools: Arc<Vec<String>>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let tools = tools.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                loop {
                    let Some(head_end) = find_bytes(&buffer, b"\r\n\r\n") else {
                        let mut chunk = [0; 4096];
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                        }
                        continue;
                    };
                    let head = String::from_utf8_lossy(&buffer[..head_end]).to_lowercase();
                    let length = head.lines().find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok()).unwrap_or(0);
                    if buffer.len() < head_end + 4 + length {
                        let mut chunk = [0; 4096];
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                        }
                        continue;
                    }
                    let body = String::from_utf8_lossy(&buffer[head_end + 4..head_end + 4 + length]).into_owned();
                    buffer.drain(..head_end + 4 + length);
                    let request: Json = serde_json::from_str(&body).unwrap_or(Json::Null);
                    if head.starts_with("get ") {
                        let head = "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n";
                        if stream.write_all(head.as_bytes()).await.is_err() { return; }
                        continue;
                    }
                    let Some(id) = request.get("id").cloned() else {
                        if stream.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n").await.is_err() { return; }
                        continue;
                    };
                    let result = match request["method"].as_str() {
                        Some("initialize") => json!({
                            "protocolVersion": request["params"]["protocolVersion"].as_str().unwrap_or("2025-03-26"),
                            "capabilities": {"tools": {"listChanged": false}},
                            "serverInfo": {"name": "loa", "version": "1.0.0"},
                        }),
                        Some("tools/list") => json!({"tools": tools.iter().map(|name| json!({
                            "name": name, "description": format!("LOA tool {name}"),
                            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
                        })).collect::<Vec<_>>()}),
                        _ => json!({}),
                    };
                    let payload = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": id, "result": result})).unwrap();
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len());
                    if stream.write_all(head.as_bytes()).await.is_err() || stream.write_all(&payload).await.is_err() { return; }
                }
            });
        }
    });
    url
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

#[tokio::test]
#[ignore = "requires OMGUI_TEST_OMP pointing to a pinned OMP executable"]
async fn real_omp_keeps_every_loa_tool_directly_callable() {
    let dir = tempfile::tempdir().unwrap();
    let (_state, mut config) = omp(MemoryMode::AppDigests);
    config.executable = std::env::var_os("OMGUI_TEST_OMP").expect("set OMGUI_TEST_OMP").into();
    config.ready_timeout = Duration::from_secs(60);
    let names: Vec<String> = std::iter::once("delegate".to_owned())
        .chain((1..24).map(|index| format!("tool_{index}"))).collect();
    let url = fake_mcp_server(Arc::new(names.clone())).await;
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("models.yml"), json!({"providers": {"fixture": {
        "baseUrl": "http://127.0.0.1:9/v1", "api": "openai-completions", "auth": "none",
        "models": [{"id": "fixture", "name": "Fixture", "reasoning": false, "input": ["text"],
            "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}, "contextWindow": 100_000, "maxTokens": 4096}],
    }}}).to_string()).unwrap();
    let isolated = |key: &str| (key.to_owned(), home.to_string_lossy().into_owned());
    let env: std::collections::BTreeMap<String, String> = ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME",
        "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "PI_CODING_AGENT_DIR", "PI_CONFIG_FILES"]
        .into_iter().map(|key| if key == "PI_CONFIG_FILES" { (key.to_owned(), String::new()) } else { isolated(key) }).collect();
    let session = SessionConfig {
        session_id: "loa-tools".into(), cwd: dir.path().to_owned(), env, model: Some("fixture/fixture".into()),
        mcp_servers: vec![McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
            url, headers: std::collections::BTreeMap::new(),
        }}],
        ..Default::default()
    };
    let (options, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
    let plugin = plugin.expect("a per-launch MCP plugin directory");
    let namespace = plugin.path().file_name().unwrap().to_string_lossy().replace('-', "_");
    let expected: Vec<String> = names.iter().map(|name| format!("mcp__{namespace}_loa_{name}")).collect();
    let (client, _events) = match RpcClient::start(options).await {
        Ok(started) => started,
        Err(StartFailure { stage, error }) => panic!("OMP failed at {stage}: {error}"),
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut offered = Vec::new();
    let result: Result<(), String> = async {
        loop {
            let state = client.request::<rpc::SessionState>(Command::GetState).await.map_err(|error| error.to_string())?;
            offered = state.extra.get("dumpTools").and_then(Json::as_array)
                .map(|tools| tools.iter().filter_map(|tool| tool["name"].as_str().map(str::to_owned)).collect()).unwrap_or_default();
            if expected.iter().all(|name| offered.contains(name)) { return Ok(()); }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!("expected direct MCP tools {expected:?}; OMP offered {offered:?}"));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }.await;
    let status = client.shutdown(config.shutdown_grace).await;
    if let Err(error) = result {
        client.kill();
        panic!("{error}");
    }
    let status = status.expect("missing OMP exit status");
    assert!(status.success(), "OMP did not shut down cleanly: {status}");
}

#[test]
fn host_denials_match_aliases_in_both_directions_without_widening_other_namespaces() {
    let spellings = [
        "delegate", "loa/delegate", "loa_delegate", "loa__delegate", "mcp__loa_delegate",
        "mcp__loa__delegate", "mcp__omgui_08abcdef_loa_delegate",
    ];
    for disabled in spellings {
        let rules = [disabled.to_owned()];
        for tool in spellings {
            assert!(host_tool_disabled(&rules, tool), "{disabled:?} should block {tool:?}");
        }
        for other in [
            "mcp__other__delegate", "mcp__omgui_08abcde_loa_delegate", "mcp__omgui_08abcdef0_loa_delegate",
            "mcp__omgui_08abcdeF_loa_delegate", "mcp__omgui_08abcdeg_loa_delegate", "mcp__loa___delegate",
            "loa___delegate", "loa/loa_delegate", "loa//delegate", " delegate", "Delegate", "delegate ",
        ] {
            assert!(!host_tool_disabled(&rules, other), "{disabled:?} should leave {other:?} alone");
            assert!(host_tool_disabled(&[other.to_owned()], other));
        }
    }
}

#[test]
fn host_denials_preserve_empty_suffixes_and_stop_at_the_first_match() {
    let empty = [String::new()];
    for tool in ["", "loa/", "loa__", "mcp__loa_", "mcp__loa__", "mcp__omgui_01234567_loa_"] {
        assert!(host_tool_disabled(&empty, tool), "{tool:?}");
    }
    for tool in ["loa_", "loa___", "mcp__", "mcp__loa", "loa"] {
        assert!(!host_tool_disabled(&empty, tool), "{tool:?}");
    }
    let literal = "mcp__foreign__read".to_string();
    let disabled = std::iter::once(&literal).chain(std::iter::from_fn(|| panic!("read past a literal denial")));
    assert!(host_tool_disabled(disabled, &literal));
    assert!(!host_tool_disabled(&[], &literal));
}
