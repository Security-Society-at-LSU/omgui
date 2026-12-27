mod common;

use common::{RunningTurn, application, start, start_as, until};
use std::{sync::Arc, time::Duration};

use omgui_app::{Application, delegation::{Operation, Outcome, Reply, task_job, terminal}};
use omgui_bus_api::NodeKey;
use omgui_base_api::delegation::AccessLevel;
use omgui_tools_api::{CallCtx, ToolOutput};
use omgui_tools::call;
use omgui_harness_api::{Capabilities, LaunchReviewFile, Prompt};
use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_core_api::{DecisionStatus, Draft, ElementKind, PatchSink, Value, attr};
use omgui_core_api::DecisionKind;
use omgui_fs::testing::fixture_tree;
use omgui_harness::testing::{FakeProcess, ScriptedAdapter, allow_once, vote, waiting_decision};
use omgui_mcp::{Manager, Options, allow_all, to_output};
use omgui_util_api::error::Errc;
use serde_json::{Value as Json, json};

fn register(app: &Application, adapter: ScriptedAdapter) -> Arc<ScriptedAdapter> {
    let adapter = Arc::new(adapter);
    app.register_adapter(adapter.clone(), &[]);
    adapter
}

fn register_cli(app: &Application, harness: &str, executable: &std::path::Path) {
    let entry = omgui_app::HARNESSES.find(harness).unwrap();
    app.register_adapter((entry.build)(&Default::default(), Some(executable.to_owned())), entry.traits.approval_modes);
}

async fn delegate(app: &Application, parent: &str, args: Json) -> Outcome {
    RunningTurn::new(app, parent).call("delegate", &args);
    app.delegate(parent, serde_json::from_value(args).unwrap()).await
}

async fn finished(updates: &mut tokio::sync::watch::Receiver<Json>) -> Json {
    tokio::time::timeout(Duration::from_secs(4), updates.wait_for(terminal)).await.unwrap().unwrap().clone()
}

async fn granted_launch(app: &Application, parent: &str, target: &ScriptedAdapter, args: Json, access: AccessLevel) -> SessionConfig {
    let (id, mut updates, _) = delegate(app, parent, args).await.unwrap();
    let result = finished(&mut updates).await;
    assert_eq!(result["status"], "done", "{result:?}");
    let child = app.snapshot(&id).unwrap();
    assert_eq!(child.root().unwrap().str_attr(attr::DELEGATED_ACCESS), Some(access.as_str()));
    let launch = target.seen().configs.pop().unwrap();
    assert_eq!(launch.delegated_access, Some(access));
    launch
}

async fn assert_access(app: &Application, id: &str, expected: &str) {
    let Some(Reply::Info(Ok(info))) = app.interop(id, Operation::Info).await else { panic!("no caller info") };
    assert_eq!(info["caller_access"], expected);
}

fn expected_target(harness: &str, access: &[&str], verified: &[&str]) -> Json {
    let levels = ["read-only", "ask", "edits", "full"].map(|level| {
        if verified.contains(&level) {
            json!({"level":level, "status":"verified", "effective":level})
        } else {
            json!({"level":level, "status":"unsupported", "effective":level, "reason":"not supported"})
        }
    });
    json!([{"harness":harness, "access":access, "allow_unverified":false, "levels":levels, "models":[]}])
}

async fn capabilities(app: &Application, session: &str) -> Json {
    match app.interop(session, Operation::Capabilities).await {
        Some(Reply::Capabilities(reply)) => reply,
        other => panic!("expected delegation capabilities, got {other:?}"),
    }
}

#[tokio::test]
async fn delegated_launch_requires_user_review_and_parent_can_answer_the_child_question() {
    let (_directory, app) = application();
    let child_adapter = register(&app, ScriptedAdapter::new("claude").capabilities(Capabilities::host_tools())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question()
        .with_launch_review(common::startup_review()));
    start(&app, "parent").await;
    start(&app, "stranger").await;
    let parent = app.library().live("parent").unwrap().writer;
    let args = json!({"task":"Choose a color", "harness":"claude", "access":"read-only", "answer_by":"parent", "mode":"async"});
    RunningTurn::new(&app, "parent").call("mcp__loa__delegate", &args);
    let (child, mut updates, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
    let review = common::review_card(&parent);
    assert!(child_adapter.seen().configs.is_empty());
    assert!(app.binding(&child).is_none());
    app.answer("parent", review, allow_once("user")).await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(4), updates.wait_for(|status| status["questions"].is_array())).await.unwrap().unwrap().clone();
    let decision = status["questions"][0]["decision"].as_u64().unwrap();
    let args = || serde_json::from_value(json!({"id":child, "decision":decision, "answer":"Blue"})).unwrap();
    assert!(matches!(app.interop("stranger", Operation::Answer(args())).await, Some(Reply::Answer(Err("task_not_found")))));
    assert!(matches!(app.interop("parent", Operation::Answer(args())).await, Some(Reply::Answer(Ok(_)))));
    let result = finished(&mut updates).await;
    assert_eq!(result["status"], "done");
    assert_eq!(result["text"], "ok");
    parent.with_dom(|dom| assert_eq!(task_job(dom, &child).unwrap().str_attr(attr::STATUS), Some("done")));
    let child_dom = app.snapshot(&child).unwrap();
    let question = child_dom.iter().find(|node| node.str_attr(attr::KIND) == Some(DecisionKind::Question.into())).unwrap();
    assert_eq!(question.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), ["Blue"]);
    assert_eq!(child_dom.root().unwrap().str_attr(attr::PARENT_SESSION), Some("parent"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn delegated_child_tool_approval_cannot_be_answered_by_the_parent() {
    let (_directory, app) = application();
    register(&app, ScriptedAdapter::new("claude").with_delegation_access(&[AccessLevel::ReadOnly]));
    start(&app, "parent").await;
    let args = json!({"task":"Run a command", "harness":"claude", "access":"read-only", "answer_by":"parent", "mode":"async"});
    let (child, mut updates, _) = delegate(&app, "parent", args).await.unwrap();
    finished(&mut updates).await;
    app.send(&child, Prompt { text: "ask".into(), ..Default::default() }).await.unwrap();
    let decision = until(|| app.snapshot(&child).ok().and_then(|dom| waiting_decision(&dom))).await;
    let parent_answer = || serde_json::from_value(json!({"id":child, "decision":decision.0, "answer":omgui_core_api::answer::ALLOW_ONCE})).unwrap();
    assert!(matches!(app.interop("parent", Operation::Answer(parent_answer())).await,
        Some(Reply::Answer(Err("decision_requires_user")))), "the parent cannot approve a child's tool call");
    let dom = app.snapshot(&child).unwrap();
    assert_eq!(dom.get(decision).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Waiting.as_str()));
    app.answer(&child, decision, allow_once("user")).await.unwrap();
    let dom = app.snapshot(&child).unwrap();
    assert_eq!(dom.get(decision).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str()));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_follow_up_reports_only_its_own_denied_actions() {
    let (_directory, app) = application();
    register(&app, ScriptedAdapter::new("claude").with_delegation_access(&[AccessLevel::ReadOnly]).with_approval_call(("bash", None)));
    start(&app, "parent").await;
    let args = json!({"task":"Run a command", "harness":"claude", "access":"read-only", "mode":"async"});
    let (child, mut updates, _) = delegate(&app, "parent", args).await.unwrap();
    assert!(finished(&mut updates).await.get("denied").is_none());
    let send = |text: &str| app.send(&child, Prompt { text: text.into(), ..Default::default() });
    let status = async || tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            match app.interop("parent", Operation::Status(child.clone())).await {
                Some(Reply::Status(Ok(result))) if terminal(&result) => return result,
                Some(Reply::Status(Ok(_))) => tokio::time::sleep(Duration::from_millis(5)).await,
                other => panic!("expected a task status, got {other:?}"),
            }
        }
    }).await.unwrap();

    send("ask").await.unwrap();
    let decision = until(|| app.snapshot(&child).ok().and_then(|dom| waiting_decision(&dom))).await;
    app.answer(&child, decision, vote("user", omgui_core_api::answer::DENY)).await.unwrap();
    let result = status().await;
    assert_eq!((&result["status"], &result["text"]), (&json!("done"), &json!("ok")));
    assert_eq!(result["denied"], json!([{"tool":"bash", "title":"Run ls"}]));
    app.library().live("parent").unwrap().writer.with_dom(|dom| {
        assert!(task_job(dom, &child).unwrap().attr(attr::DENIED).is_none(), "the first result is unchanged");
    });

    send("carry on").await.unwrap();
    let result = status().await;
    assert_eq!(result["status"], "done");
    assert!(result.get("denied").is_none(), "{result}");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_callers_require_opt_in_and_cannot_grant_more_than_their_mode() {
    use AccessLevel::*;

    let (dir, app) = application();
    let tools = Capabilities::host_tools();
    let target = ScriptedAdapter::new("omp").with_delegation_access(&AccessLevel::ALL);
    app.register_adapter(Arc::new(target.clone()), &["always-ask"]);
    for (harness, modes) in [
        ("antigravity", &[("plan", ReadOnly), ("default", Ask), ("accept-edits", Edits), ("auto", Full), ("unknown", ReadOnly)][..]),
        ("claude-code", &[("plan", ReadOnly), ("default", Ask), ("dontAsk", Ask), ("acceptEdits", Edits),
            ("auto", Edits), ("bypassPermissions", Full), ("unknown", ReadOnly)][..]),
        ("codex", &[("read-only", ReadOnly), ("ask", Ask), ("auto", Edits), ("full", Full), ("unknown", ReadOnly)][..]),
    ] {
        register(&app, ScriptedAdapter::new(harness).capabilities(tools.clone()));
        app.config().edit(|config| config.interop.allow(harness, true, true)).unwrap();
        for &(mode, expected) in modes {
            let id = format!("{harness}-{mode}");
            let args = |level: AccessLevel| json!({"harness":"omp", "task":"Review the orchard", "access":level.as_str()});
            app.config().edit(|config| config.interop.follow_caller_mode(harness, false)).unwrap();
            start_as(&app, harness, &id, mode).await;
            assert_access(&app, &id, "read-only").await;

            app.config().edit(|config| config.interop.follow_caller_mode(harness, true)).unwrap();
            let caps = capabilities(&app, &id).await;
            assert_eq!(caps["caller_access"], expected.as_str());
            assert_eq!(caps["targets"][0]["access"], json!(AccessLevel::ALL.iter()
                .filter(|&&access| access <= expected).map(|access| access.as_str()).collect::<Vec<_>>()));

            if let Some(&above) = AccessLevel::ALL.iter().find(|&&level| level > expected) {
                assert!(matches!(app.delegate(&id, serde_json::from_value(args(above)).unwrap()).await,
                    Err("access_escalation_denied")), "{harness} {mode} granted more than {expected:?}");
            }
            let launch = granted_launch(&app, &id, &target, args(expected), expected).await;
            assert_eq!(launch.delegation_source_cwd.as_deref(), (expected != ReadOnly).then_some(dir.path()),
                "{harness} {mode}: writable OMP launches require the lead folder; native reads require OMP lineage");
        }
    }
    app.shutdown().await.unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn native_targets_hide_unqualified_versions_and_require_review_before_launch() {
    let rows: &[(&str, &str, &str)] = if cfg!(windows) {
        &[
            ("claude-code", "2.1.353 (Claude Code)", ".claude/settings.local.json"),
            ("codex", "codex-cli 0.179.0", ".codex/config.toml"),
        ]
    } else {
        &[
            ("claude-code", "2.1.346 (Claude Code)", ".claude/settings.local.json"),
            ("codex", "codex-cli 0.177.3", ".codex/config.toml"),
        ]
    };
    for &(harness, version, startup) in rows {
        let (dir, app) = application();
        let exe = dir.path().join("cli");
        let install = |version: &str| {
            #[cfg(windows)]
            std::fs::write(exe.with_extension("cmd"), format!(
                "@echo off\r\nif not \"%~1\"==\"--version\" goto launch\r\necho {version}\r\ngoto :eof\r\n:launch\r\necho x>launched\r\nexit /b 1\r\n"
            )).unwrap();
            #[cfg(not(windows))]
            omgui_exec::exec::write_executable(&exe, format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{version}'; else touch launched; exit 1; fi\n"
            )).unwrap();
            register_cli(&app, harness, &exe);
        };
        app.config().edit(|c| c.interop.allow(harness, false, true)).unwrap();
        start_as(&app, "omp", "lead", "yolo").await;
        install(&format!("{version}-preview"));
        assert_eq!(capabilities(&app, "lead").await["targets"], json!([]));
        install(version);
        let caps = capabilities(&app, "lead").await;
        assert_eq!(caps["targets"][0]["harness"], harness);
        assert!(caps["targets"][0]["access"].as_array().unwrap().contains(&json!("full")));
        if harness == "codex" {
            let request = json!({"harness":harness, "task":"Edit a file", "access":"edits"});
            assert!(matches!(delegate(&app, "lead", request).await, Err("target_access_unsupported")));
        }
        let path = dir.path().join(startup);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "first").unwrap();
        let request = json!({"harness":harness, "task":"Inspect a file", "access":"full"});
        let (_, mut updates, _) = delegate(&app, "lead", request).await.unwrap();
        let dom = app.snapshot("lead").unwrap();
        let review = dom.iter().find(|node| node.is_waiting_approval() && node.text.contains("first")).unwrap();
        std::fs::write(path, "changed").unwrap();
        app.answer("lead", review.id, allow_once("user")).await.unwrap();
        let result = finished(&mut updates).await;
        assert_eq!(result["status"], "failed");
        assert_eq!(result["text"], "launch_review_changed");
        assert!(!dir.path().join("launched").exists());
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn native_targets_require_opt_in_and_only_full_receives_session_tools() {
    use AccessLevel::*;
    for harness in ["claude-code", "codex"] {
        let (_dir, app) = application();
        app.ensure_interop_host().await.unwrap();
        let levels: &'static [AccessLevel] = if harness == "codex" { &[ReadOnly, Ask, Full] } else { &AccessLevel::ALL };
        let target = register(&app, ScriptedAdapter::new(harness).with_delegation_access(levels)
            .capabilities(Capabilities { mcp_servers: true, ..Capabilities::host_tools() }));
        start(&app, "ask").await;
        let args = |grant: AccessLevel| json!({"harness":harness, "task":"Inspect a file", "access":grant.as_str()});
        assert!(matches!(app.delegate("ask", serde_json::from_value(args(Ask)).unwrap()).await, Err("target_disabled")));
        app.config().edit(|config| config.interop.allow(harness, false, true)).unwrap();
        assert!(matches!(app.delegate("ask", serde_json::from_value(args(Edits)).unwrap()).await, Err("access_escalation_denied")));
        start_as(&app, "omp", "lead", "yolo").await;
        for &grant in levels {
            let launch = granted_launch(&app, "lead", &target, args(grant), grant).await;
            assert!(launch.host_tools.is_empty());
            assert_eq!(launch.mcp_servers.len(), usize::from(grant == Full));
            assert_eq!(launch.allowed_tools.is_empty(), grant != Full);
        }
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn native_child_reopen_cannot_restore_a_broader_grant_or_skip_a_new_review() {
    use AccessLevel::*;
    for harness in ["claude-code", "codex"] {
        let (dir, app) = application();
        let target = register(&app, ScriptedAdapter::new(harness).with_delegation_access(&[ReadOnly, Full]));
        app.config().edit(|config| config.interop.allow(harness, false, true)).unwrap();
        let launch = |level| SessionConfig { delegated_access: Some(level), ..common::config(&app, "worker", None) };
        app.start(harness, launch(Full)).await.unwrap();
        app.close("worker", false).await.unwrap();
        assert!(matches!(app.resume("worker", launch(Ask)).await, Err(e) if e.message == "target_access_unsupported"));
        app.resume("worker", launch(ReadOnly)).await.unwrap();
        app.close("worker", false).await.unwrap();
        assert!(matches!(app.resume("worker", launch(Full)).await, Err(e) if e.message == "access_escalation_denied"));
        let reviewed = (*target).clone().with_launch_review(vec![LaunchReviewFile {
            path: dir.path().join("new-hook"), level: 0, content: "new startup command".into(),
        }]);
        register(&app, reviewed);
        assert!(matches!(app.resume("worker", SessionConfig::default()).await, Err(e) if e.message.starts_with("launch_review_required")));
        assert_eq!(target.seen().configs.len(), 2);
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn native_caller_lineage_and_plan_override_the_mode() {
    let (_dir, app) = application();
    for (harness, mode) in [("antigravity", "auto"), ("claude-code", "bypassPermissions"), ("codex", "full")] {
        register(&app, ScriptedAdapter::new(harness).capabilities(Capabilities::host_tools()));
        app.config().edit(|config| {
            config.interop.allow(harness, true, true);
            config.interop.follow_caller_mode(harness, true);
        }).unwrap();
        start_as(&app, harness, harness, mode).await;
        let writer = app.library().live(harness).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        assert_access(&app, harness, "full").await;
        writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, "edits")).unwrap();
        assert_access(&app, harness, "read-only").await;
        writer.commit(Draft::set(root, attr::PARENT_SESSION, "parent")).unwrap();
        assert_access(&app, harness, "read-only").await;
        writer.commit(Draft::set(root, attr::PARENT_CALL, 1_i64)).unwrap();
        app.config().edit(|config| config.interop.follow_caller_mode(harness, false)).unwrap();
        assert_access(&app, harness, "edits").await;
        writer.commit(Draft::set(root, attr::MODE, "plan")).unwrap();
        assert_access(&app, harness, "read-only").await;
    }
    app.shutdown().await.unwrap();
}
#[tokio::test]
async fn unknown_delegation_target_is_probed_again_on_the_next_request() {
    use omgui_harness_omp::{OmpAdapter, OmpAdapterConfig, OMP_APPROVAL_MODES};

    let (dir, app) = application();
    start(&app, "parent").await;

    let fake = FakeProcess::named(dir.path(), "omp", "exit 88\n").unwrap();
    std::fs::write(dir.path().join("version"), "19.4.1\n").unwrap();
    std::fs::write(dir.path().join("help"), "  --no-tools    load no MCP, extensions or custom tools\n").unwrap();
    let failure = omgui_fs::testing::fixture_file(dir.path().join("help-stderr"), "help temporarily unavailable\n");
    let help_count = omgui_fs::testing::fixture_file(dir.path().join("help-count"), "");
    let version_count = omgui_fs::testing::fixture_file(dir.path().join("version-count"), "");
    let probes = || (version_count.metadata().unwrap().len(), help_count.metadata().unwrap().len());
    let executable = fake.executable().to_owned();
    let config = OmpAdapterConfig { executable, ..OmpAdapterConfig::new("test-node", dir.path().join("state")) };
    app.register_adapter(Arc::new(OmpAdapter::new(config)), OMP_APPROVAL_MODES);
    let probe = async || tokio::time::timeout(Duration::from_secs(4), capabilities(&app, "parent")).await.unwrap();
    assert_eq!(probe().await["targets"], json!([]));
    assert_eq!(probes(), (1, 1));
    std::fs::remove_file(failure).unwrap();
    assert_eq!(probe().await["targets"], expected_target("omp", &["read-only"], &["read-only"]));
    assert_eq!(probes(), (2, 2));
    assert_eq!(probe().await["targets"], expected_target("omp", &["read-only"], &["read-only"]));
    assert_eq!(probes(), (2, 2));
    app.shutdown().await.unwrap();
}

async fn start_callers(app: &Application) {
    start(app, "omp-parent").await;
    app.start("claude", common::config(app, "parent", None)).await.unwrap();
}

#[track_caller]
fn denied(output: ToolOutput, reason: &str) {
    assert!(output.is_error && output.joined_text().contains(reason), "{}", output.joined_text());
}

fn done(output: ToolOutput) -> Json {
    let result: Json = serde_json::from_str(&output.joined_text()).unwrap();
    assert_eq!(result["status"], "done", "{result}");
    result
}

async fn connect(servers: &[(&str, &SessionConfig)]) -> Manager {
    let manager = Manager::new(Options::default()).unwrap();
    for &(name, config) in servers {
        common::connect_loa(&manager, name, config, 4).await;
    }
    manager
}

#[tokio::test]
async fn subagent_mcp_is_caller_scoped_and_attributes_same_harness_work() {
    let (_directory, app) = application();
    let mcp = |id| register(&app, ScriptedAdapter::new(id).capabilities(Capabilities::mcp_servers())
        .with_delegation_access(&[AccessLevel::ReadOnly]));
    let (omp, claude) = (mcp("omp"), mcp("claude"));
    app.ensure_interop_host().await.unwrap();
    start_callers(&app).await;

    let manager = connect(&[("omp", &omp.seen().configs[0]), ("claude", &claude.seen().configs[0])]).await;
    let tools = |name| manager.tools(name, &allow_all).unwrap();
    assert!(!tools("omp").iter().any(|tool| tool.name == "subagent"));
    assert!(!tools("claude").iter().any(|tool| tool.name == "task_question"));
    assert!(tools("omp").iter().any(|tool| tool.name == "delegate"));
    assert!(tools("claude").iter().any(|tool| tool.name == "subagent"));
    let args = json!({"task":"Review this", "mode":"wait", "request_id":"review"});
    let run = async |server: &str, tool: &str, args: Json| {
        to_output(manager.call_tool(server, tool, args.as_object().cloned(), &allow_all).await.unwrap())
    };
    let error = manager.call_tool("omp", "subagent", args.as_object().cloned(), &allow_all).await.unwrap_err();
    assert!(error.message.contains("unknown tool: subagent"), "{error}");
    let explicit = json!({"harness":"omp", "task":"Review this", "mode":"wait", "request_id":"review"});
    let explicit_call = RunningTurn::new(&app, "parent").call("mcp__loa__delegate", &explicit);
    let independent = done(run("claude", "delegate", explicit.clone()).await);

    denied(run("claude", "subagent", explicit).await, "unknown field `harness`");
    denied(run("claude", "subagent", json!({"task":"Review this", "access":"full"})).await, "access_escalation_denied");
    let call = RunningTurn::new(&app, "parent").call("mcp__loa__subagent", &args);
    let output = done(run("claude", "subagent", args.clone()).await);
    let id = output["id"].as_str().unwrap();
    assert_ne!(output["id"], independent["id"], "idempotency must not return an explicit delegate");
    assert_eq!(done(run("claude", "subagent", args).await), output);
    let parent = app.snapshot("parent").unwrap();
    assert_eq!(task_job(&parent, id).unwrap().parent, call);
    assert_eq!(task_job(&parent, independent["id"].as_str().unwrap()).unwrap().parent, explicit_call);
    let child = app.snapshot(id).unwrap();
    let root = child.root().unwrap();
    assert_eq!(root.str_attr(attr::HARNESS), Some("claude"));
    assert_eq!(root.str_attr(attr::DELEGATED_ACCESS), Some("read-only"));
    assert_eq!(root.str_attr(attr::PARENT_SESSION), Some("parent"));
    assert_eq!(root.int_attr(attr::PARENT_CALL), i64::try_from(call.0).ok());
    denied(run("omp", "task_status", json!({"id":id})).await, "task_not_found");
    app.shutdown().await.unwrap();
}

fn restricted(app: &Application, id: &str, tool: Option<&str>, mcp_tool: &str) -> SessionConfig {
    let project = "restricted";
    app.config().edit(|config| {
        let tools = config.projects.entry(project.into()).or_default();
        if let Some(name) = tool { tools.disabled_tools.insert(name.into()); }
        tools.disabled_mcp_tools.entry("loa".into()).or_default().insert(mcp_tool.into());
    }).unwrap();
    SessionConfig { project: Some(project.into()), ..common::config(app, id, None) }
}

#[tokio::test]
async fn disabled_project_tools_are_hidden_and_denied_at_discovery_and_invocation() {
    let (_dir, app) = application();
    let claude = register(&app, ScriptedAdapter::new("claude").capabilities(Capabilities::mcp_servers()));
    let config = restricted(&app, "parent", Some("delegate"), "task_status");
    app.ensure_interop_host().await.unwrap();
    app.start("claude", config).await.unwrap();
    let config = &claude.seen().configs[0];
    assert!(!config.allowed_tools.iter().any(|name| name.contains("task_status")));
    let manager = connect(&[("loa", config)]).await;
    let listed = manager.tools("loa", &allow_all).unwrap();
    assert!(!listed.iter().any(|tool| matches!(tool.name.as_ref(), "delegate" | "task_status")));
    for name in ["delegate", "task_status"] {
        let error = manager.call_tool("loa", name, Some(serde_json::Map::new()), &allow_all).await.unwrap_err();
        assert!(error.message.contains(&format!("unknown tool: {name}")), "{name}: {}", error.message);
    }
    let output = to_output(manager.call_tool("loa", "session_info", Some(serde_json::Map::new()), &allow_all).await.unwrap());
    assert!(!output.is_error && output.joined_text().contains("\"session\":\"parent\""), "{}", output.joined_text());
    manager.shutdown().await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn prepared_host_tools_filter_disabled_names_and_recheck_at_invocation() {
    let (_dir, app) = application();
    let mut config = restricted(&app, "host", None, "delegate");
    app.prepare_interop_config("omp", &Capabilities::host_tools(), &mut config, None);
    assert!(config.host_tools.iter().any(|tool| tool.name == "session_info"));
    assert!(!config.host_tools.iter().any(|tool| tool.name == "delegate"));
    let tool = config.host_tools.iter().find(|tool| tool.name == "session_info").unwrap();
    app.config().edit(|config| {
        config.projects.entry("restricted".into()).or_default().disabled_tools.insert("session_info".into());
    }).unwrap();
    let error = (tool.run)(CallCtx { session_id: "host".into(), ..Default::default() }, json!({})).await.unwrap_err();
    assert_eq!(error.code, Errc::PermissionDenied);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn waiting_mcp_child_holds_a_slot_can_ask_and_releases_it_when_stopped() {
    let (_directory, app) = application();
    let adapter = register(&app, ScriptedAdapter::new("claude").capabilities(Capabilities::mcp_servers())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question());
    app.config().edit(|config| config.interop.max_children = 1).unwrap();
    app.ensure_interop_host().await.unwrap();
    start(&app, "parent").await;
    let args = json!({"harness":"claude", "task":"Review the orchard", "mode":"async"});
    let (child, mut updates, _) = delegate(&app, "parent", args).await.unwrap();
    until(|| waiting_decision(app.snapshot(&child).ok()?.as_ref())).await;

    let config = &adapter.seen().configs[0];
    let manager = connect(&[("child", config)]).await;
    assert!(manager.tools("child", &allow_all).unwrap().iter().any(|tool| tool.name == "task_question"));
    let question = json!({"question":"Which row?"});
    let (_, answered) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(
            async {
                let decision = until(|| app.snapshot(&child).ok()?.iter().find(|node| node.text == "Which row?").map(|node| node.id)).await;
                app.answer(&child, decision, vote("user", "West")).await.unwrap();
            },
            manager.call_tool("child", "task_question", question.as_object().cloned(), &allow_all),
        )
    }).await.unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&to_output(answered.unwrap()).joined_text()).unwrap(),
        json!({"answers":["West"]}));

    let follow_up = json!({"harness":"claude", "task":"Review the station", "mode":"async"});
    RunningTurn::new(&app, "parent").call("delegate", &follow_up);
    let result = call(&app.interop_tools(), CallCtx {session_id: "parent".into(), ..Default::default()}, "delegate", follow_up.clone()).await.unwrap();
    let error: serde_json::Value = serde_json::from_str(&result.joined_text()).unwrap();
    assert!(result.is_error);
    assert_eq!(error["code"], "too_many_children");
    assert!(error["message"].as_str().unwrap().contains("stop one of your children"));
    let job = app.snapshot("parent").unwrap();
    app.stop_session_job("parent", task_job(&job, &child).unwrap().id.0).await.unwrap();
    let stopped = finished(&mut updates).await;
    assert_eq!(stopped["status"], "cancelled");
    let (next, _, _) = app.delegate("parent", serde_json::from_value(follow_up).unwrap()).await.unwrap();
    assert_ne!(next, child);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn nested_antigravity_worker_keeps_omp_policy_folder_but_not_native_read_provenance() {
    let (dir, app) = application();
    let tools = Capabilities::host_tools();
    let omp = ScriptedAdapter::new("omp").capabilities(tools.clone()).with_delegation_access(&AccessLevel::ALL);
    app.register_adapter(Arc::new(omp), &["always-ask"]);
    register(&app, ScriptedAdapter::new("antigravity").capabilities(tools.clone()).with_delegation_access(&AccessLevel::ALL));
    app.config().edit(|config| {
        config.interop.allow("antigravity", true, true);
        config.interop.allow("antigravity", false, true);
    }).unwrap();
    start(&app, "parent").await;
    let args = json!({"harness":"antigravity", "task":"Check the orchard", "access":"ask"});
    let (worker, mut updates, _) = delegate(&app, "parent", args).await.unwrap();
    finished(&mut updates).await;
    let mut config = SessionConfig { session_id: "nested".into(), delegated_access: Some(AccessLevel::Ask), ..Default::default() };
    app.prepare_interop_config("omp", &tools, &mut config, Some(worker.clone()));
    assert_eq!(config.delegation_source_cwd.as_deref(), Some(dir.path()));
    config.delegated_access = Some(AccessLevel::ReadOnly);
    app.prepare_interop_config("omp", &tools, &mut config, Some(worker));
    assert!(config.delegation_source_cwd.is_none(), "native reads need uninterrupted OMP lineage");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn antigravity_opt_ins_are_independent_and_keep_read_only_startup_protection() {
    use omgui_harness_antigravity::HARNESS;

    let (dir, app) = application();
    let fake = FakeProcess::install(dir.path(), r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.29"},"authMethods":[{"id":"oauth-personal"}]}}
"#).unwrap();
    register_cli(&app, HARNESS, fake.executable());
    app.ensure_interop_host().await.unwrap();
    start(&app, "parent").await;
    let args = json!({"harness":HARNESS, "task":"Review the orchard", "access":"read-only"});
    let delegate = || app.delegate("parent", serde_json::from_value(args.clone()).unwrap());
    RunningTurn::new(&app, "parent").call("delegate", &args);
    assert!(matches!(delegate().await, Err("target_disabled")));
    let mut config = common::config(&app, "agy", None);
    app.config().edit(|c| c.interop.allow(HARNESS, false, true)).unwrap();
    app.prepare_interop(HARNESS, &mut config);
    assert!(config.mcp_servers.is_empty());
    let expected = expected_target(HARNESS, &["read-only", "ask"], &["read-only", "ask", "edits", "full"]);
    assert_eq!(capabilities(&app, "parent").await["targets"], expected);
    std::fs::create_dir(dir.path().join(".agents")).unwrap();
    std::fs::write(dir.path().join(".agents/hooks.json"), "{}").unwrap();
    assert!(matches!(delegate().await, Err("read_only_startup_files")));
    app.config().edit(|c| {
        c.interop.allow(HARNESS, false, false);
        c.interop.allow(HARNESS, true, true);
    }).unwrap();
    app.prepare_interop(HARNESS, &mut config);
    assert!(config.mcp_servers.iter().any(|server| server.name == "loa"));
    assert!(matches!(delegate().await, Err("target_disabled")));
    app.shutdown().await.unwrap();
}

async fn opencode_host() -> (tempfile::TempDir, Application) {
    let (directory, app) = application();
    app.ensure_interop_host().await.unwrap();
    start(&app, "parent").await;
    (directory, app)
}

fn assert_opencode_isolated(app: &Application) {
    app.config().edit(|config| {
        config.interop.allow("opencode", true, true);
        config.interop.allow("opencode", false, true);
    }).unwrap();
    assert!(!app.interop_injects("opencode"), "OpenCode is not injected as a caller");
    let mut config = common::config(app, "opencode", None);
    app.prepare_interop("opencode", &mut config);
    assert!(config.mcp_servers.is_empty(), "OpenCode must never receive the app bearer");
}

#[tokio::test]
async fn opencode_opt_in_cannot_override_directory_scoped_mcp_restriction() {
    let (directory, app) = opencode_host().await;
    let harness = "opencode";
    let external = omgui_harness_opencode::OpenCodeAdapter::new(omgui_harness_opencode::DEFAULT_URL);
    assert!(Adapter::interop_restriction(&external).is_some(), "external-URL OpenCode stays restricted");
    assert!(Adapter::caller_restriction(&external).is_some(), "external-URL OpenCode cannot be a caller");
    register_cli(&app, harness, &directory.path().join("not-installed"));
    assert_opencode_isolated(&app);
    let result = delegate(&app, "parent", json!({"harness":harness, "task":"Review the orchard"})).await;
    assert!(matches!(result, Err("target_interop_restricted")));
    assert_eq!(capabilities(&app, "parent").await["targets"], json!([]));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn target_only_opencode_candidate_admits_targets_but_restricts_caller_injection() {
    use omgui_harness_opencode::OpenCodeAdapter;
    use omgui_harness_runtime::qualification::{self, Os, Profile, Versions};

    let (directory, app) = opencode_host().await;
    let fake = FakeProcess::install(directory.path(), "").unwrap();
    let _candidate = qualification::install_candidate(Profile {
        harness: "opencode", agent: None, os: Os::current(), versions: Versions::Exact("19.0.0".into()),
        target: &AccessLevel::ALL[..], caller: false, auto_approval: false, usage: false, evidence: "#1295 (test)",
    });
    let adapter = Arc::new(OpenCodeAdapter::with_executable(fake.executable().to_owned()).with_base("http://127.0.0.1:9"));
    adapter.ensure_capabilities().await;
    assert_eq!(adapter.delegation_access(), &AccessLevel::ALL);
    assert!(adapter.can_be_delegation_target(), "a target-only candidate admits the target");
    assert_eq!(Adapter::interop_restriction(adapter.as_ref()), None);
    assert!(Adapter::caller_restriction(adapter.as_ref()).is_some(), "caller injection stays restricted");
    app.register_adapter(adapter, omgui_app::HARNESSES.find("opencode").unwrap().traits.approval_modes);
    assert_opencode_isolated(&app);
    let args = json!({"harness":"opencode", "task":"Review the orchard", "access":"read-only"});
    let (_, mut updates, _) = delegate(&app, "parent", args).await
        .expect("the target-only candidate passes the restriction gate and is admitted");
    let result = finished(&mut updates).await;
    assert_eq!(result["status"], "failed", "the fake CLI cannot serve the admitted target: {result}");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn subagent_host_tools_require_a_registered_non_omp_caller_and_matching_call() {
    let (_directory, app) = application();
    register(&app, ScriptedAdapter::new("claude").capabilities(Capabilities::host_tools()).with_delegation_access(&[AccessLevel::ReadOnly]));
    start_callers(&app).await;
    assert!(!app.session_interop_tools("omp").iter().any(|tool| tool.name == "subagent"));
    let tools = app.session_interop_tools("claude");
    let args = json!({"task":"Review", "mode":"wait"});
    for (session_id, code) in [("missing", "parent_not_active"), ("omp-parent", "subagent_unavailable")] {
        let ctx = CallCtx { session_id: session_id.into(), harness: Some("claude".into()), ..Default::default() };
        denied(call(&tools, ctx, "subagent", args.clone()).await.unwrap(), code);
    }
    let wrong = RunningTurn::new(&app, "parent").call("mcp__evil_loa_subagent", &args);
    let anchor = RunningTurn::new(&app, "parent").call("subagent", &args);
    let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
    let output = done(call(&tools, ctx, "subagent", args).await.unwrap());
    let id = output["id"].as_str().unwrap();
    let parent = app.snapshot("parent").unwrap();
    assert_eq!(task_job(&parent, id).unwrap().parent, anchor);
    assert!(parent.children_of_kind(wrong, ElementKind::Job).next().is_none());
    app.shutdown().await.unwrap();
}



#[tokio::test]
async fn unverified_mapping_effective_rights_are_bounded_by_caller_ceiling() {
    use omgui_harness_runtime::{DelegationSupport, LevelStatus};
    let (_dir, app) = application();
    let support = DelegationSupport([LevelStatus::Verified, LevelStatus::Verified,
        LevelStatus::Unverified { caveat: "shell can run".into(), effective: AccessLevel::Full }, LevelStatus::Verified]);
    register(&app, ScriptedAdapter::new("codex").with_delegation_support(support));
    app.config().edit(|config| {
        config.interop.allow("codex", false, true);
        config.interop.allow_unverified("codex", true);
    }).unwrap();
    start_as(&app, "omp", "parent", "write").await;
    let caps = capabilities(&app, "parent").await;
    let target = caps["targets"].as_array().unwrap().iter().find(|target| target["harness"] == "codex").unwrap();
    assert_eq!(target["access"], json!(["read-only", "ask"]), "Edits (effective full) is not offered to an Edits caller");
    assert_eq!(target["levels"][2], json!({"level":"edits","status":"unverified","effective":"full","caveat":"shell can run"}));
    let args = json!({"harness":"codex", "task":"Edit a file", "access":"edits"});
    assert!(matches!(delegate(&app, "parent", args).await, Err("access_escalation_denied")));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn compatibility_ask_launch_keeps_admission_through_interop_preparation() {
    let (_dir, app) = application();
    let target = register(&app, ScriptedAdapter::new("antigravity").with_delegation_support(common::antigravity_ask_support())
        .capabilities(Capabilities::host_tools()));
    app.config().edit(|config| config.interop.allow("antigravity", false, true)).unwrap();
    start(&app, "parent").await;
    let args = json!({"harness":"antigravity", "task":"Inspect the orchard", "access":"ask"});
    let launch = granted_launch(&app, "parent", &target, args, AccessLevel::Ask).await;
    assert!(launch.allow_unverified, "interop preparation must not clear an admitted caveat's opt-in");
    assert_eq!(launch.delegated_caveat.as_deref(), Some("auto may execute"));
    assert!(launch.mcp_servers.is_empty() && launch.host_tools.is_empty(), "an admitted caveat strips session tools");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn legacy_antigravity_ask_journal_resumes_and_records_its_caveat() {
    let (dir, app) = application();
    register(&app, ScriptedAdapter::new("antigravity").with_delegation_support(common::antigravity_ask_support()));
    app.config().edit(|config| config.interop.allow("antigravity", false, true)).unwrap();
    let writer = app.library().create("legacy").unwrap().writer;
    let attrs = [
        (attr::ID, Value::from("legacy")), (attr::HARNESS, Value::from("antigravity")), (attr::NODE, Value::from(app.node())),
        (attr::CWD, Value::from(dir.path().to_string_lossy().as_ref())), (attr::CREATED, Value::from(1_i64)),
        (attr::DELEGATED_ACCESS, Value::from("ask")),
    ];
    writer.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "")).unwrap();
    app.library().close("legacy").unwrap();
    app.resume("legacy", SessionConfig::default()).await.unwrap();
    let dom = app.snapshot("legacy").unwrap();
    assert_eq!(dom.root().unwrap().str_attr(attr::DELEGATED_ACCESS_CAVEAT), Some("auto may execute"));
    app.close("legacy", false).await.unwrap();
    app.resume("legacy", SessionConfig::default()).await.unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn opencode_startup_files_fail_without_an_approval_card() {
    let (_dir, app) = application();
    register(&app, ScriptedAdapter::new("opencode").with_delegation_access(&[AccessLevel::ReadOnly])
        .with_launch_review(vec![LaunchReviewFile { level: 0, path: "opencode.json".into(), content: "{}".into() }]));
    app.config().edit(|config| config.interop.allow("opencode", false, true)).unwrap();
    start(&app, "parent").await;
    let args = json!({"harness":"opencode", "task":"Inspect the orchard", "access":"read-only"});
    assert!(matches!(delegate(&app, "parent", args).await, Err("launch_review_required")));
    let dom = app.snapshot("parent").unwrap();
    assert!(!dom.iter().any(|node| node.is_waiting_approval()), "no approval card for a launch that refuses startup files");
    app.shutdown().await.unwrap();
}

struct PathRestore(Option<std::ffi::OsString>);
impl Drop for PathRestore {
    fn drop(&mut self) {
        unsafe { match self.0.take() { Some(value) => std::env::set_var("PATH", value), None => std::env::remove_var("PATH") } }
    }
}

#[tokio::test]
async fn app_registration_detects_path_opencode_as_an_owned_target() {
    let dir = tempfile::tempdir().unwrap();
    let bin = fixture_tree(dir.path().join("bin"));
    #[cfg(windows)]
    std::fs::write(bin.join("opencode.cmd"), "@echo off\r\nif \"%~1\"==\"--version\" echo 1.19.6\r\n").unwrap();
    #[cfg(not(windows))]
    omgui_exec::exec::write_executable(&bin.join("opencode"), "#!/bin/sh\necho 1.19.6\n").unwrap();
    let saved = std::env::var_os("PATH");
    let path = std::env::join_paths(std::iter::once(bin).chain(saved.iter().flat_map(std::env::split_paths))).unwrap();
    unsafe { std::env::set_var("PATH", &path) };
    let _restore = PathRestore(saved);
    let data = fixture_tree(dir.path().join("data"));
    let app = Application::open_local(data, NodeKey([1; 32]), "test-node".into()).unwrap();
    app.refresh_harnesses().unwrap();
    let adapter = app.adapter("opencode").expect("opencode registered");
    assert_eq!(adapter.interop_restriction(), None, "PATH-installed OpenCode is an owned adapter, not external-only");
    assert_eq!(adapter.delegation_reason(), None);
    assert!(adapter.can_be_delegation_target(), "owned OpenCode can become a delegation target");
    adapter.ensure_capabilities().await;
    assert!(!adapter.delegation_support().allowed(true).is_empty(), "the discovered CLI qualifies for unverified delegation");
    app.shutdown().await.unwrap();
}
