use std::sync::Arc;
use std::time::Duration;

use crate::runtime::AppHandle;
use omgui_tools_api::{CallCtx, ToolSpec};
use omgui_harness_runtime::SessionConfig;
use omgui_harness_api::SessionState;
use omgui_mcp::{CancellationToken, DropGuard, HttpHost, ToolServer};
use omgui_core_api::attr;
use omgui_settings::app::ConfigStore;
use omgui_settings_api::ProjectTools;
use omgui_util_api::error::{Errc, Result};

use crate::runtime::Lease;
use omgui_napi::{Operation, blocking};

async fn await_ready(manager: &omgui_mcp::Manager) {
    let waits = manager.specs().into_iter().filter(|spec| spec.enabled).filter_map(|spec| manager.watch(&spec.name))
        .map(|mut status| async move {
            let _ = tokio::time::timeout(Duration::from_secs(3), status.wait_for(|status| {
                !matches!(status, omgui_mcp::Status::Starting | omgui_mcp::Status::Stopped)
            })).await;
        });
    futures::future::join_all(waits).await;
}

fn retain_allowed(tools: &mut Vec<ToolSpec>, disabled: &[String]) {
    tools.retain(|tool| !disabled.contains(&tool.name));
}

struct ToolScope {
    app: AppHandle,
    session: String,
    harness: String,
    project: Option<String>,
    policy: ProjectTools,
    closed: CancellationToken,
}

impl ToolScope {
    fn allows(&self, ctx: Option<&CallCtx>) -> bool {
        !self.closed.is_cancelled() && ctx.is_some_and(|ctx| ctx.session_id == self.session)
    }

    async fn install(self: Arc<Self>, config: &mut SessionConfig, mut tools: Vec<ToolSpec>, direct: bool) -> Result<DropGuard> {
        Errc::InvalidArgument.reject_if(self.session.is_empty(), "The session is not available for tools")?;
        scope_tools(&mut tools, self.clone());
        if direct {
            config.host_tools.extend(tools);
            return Ok(self.closed.clone().drop_guard());
        }
        let scope = self.clone();
        let server = ToolServer::new(tools, "workspace")
            .with_instructions("Tools this session may use. Calls follow the project's tool settings and the host's limits.")
            .with_tool_filter(move |_, ctx| scope.allows(ctx));
        let host = HttpHost::start_cancellable(vec![("mcp".to_owned(), server)], self.closed.clone()).await?;
        let token = host.token(CallCtx { session_id: self.session.clone(), ..CallCtx::default() });
        config.mcp_servers.push(host.spec("workspace", "mcp", &token));
        Ok(host.into_guard())
    }

    async fn check(self: Arc<Self>, ctx: &CallCtx) -> Result<()> {
        Errc::PermissionDenied.reject_if(ctx.session_id != self.session,
            "These tools belong to a different session.")?;
        tokio::task::spawn_blocking(move || {
            let config = self.app.config().load_shared()?;
            let current = config.projects.get(self.project.as_deref().unwrap_or_default());
            let binding = self.app.binding(&self.session);
            let session_matches = self.app.library().live(&self.session).is_some_and(|live| live.writer.with_dom(|dom| {
                dom.root().is_some_and(|root| {
                    root.str_attr(attr::PROJECT) == self.project.as_deref()
                        && root.str_attr(attr::NODE) == Some(self.app.node())
                        && root.attr(attr::DELEGATED_ACCESS).is_none()
                })
            }));
            let stale = self.closed.is_cancelled() || !session_matches || current.unwrap_or(&ProjectTools::default()) != &self.policy || binding.is_none_or(|binding| {
                binding.harness() != self.harness || binding.state() == SessionState::Closed || binding.plan_only()
            });
            Errc::PermissionDenied.reject_if(stale,
                "Workspace tools no longer match the session or project settings. Reconnect this session to refresh them.")
        }).await.map_err(omgui_task::join_error)?
    }
}

fn scope_tools(tools: &mut [ToolSpec], scope: Arc<ToolScope>) {
    for tool in tools {
        let run = Arc::clone(&tool.run);
        let scope = Arc::clone(&scope);
        tool.run = Arc::new(move |ctx, args| {
            let scope = Arc::clone(&scope);
            let run = Arc::clone(&run);
            Box::pin(async move {
                scope.check(&ctx).await?;
                run(ctx, args).await
            })
        });
    }
}

pub async fn contribute(lease: &Lease, app: &AppHandle, harness: &str, capabilities: &omgui_harness_api::Capabilities, config: &mut SessionConfig) -> Option<DropGuard> {
    if config.delegated_access.is_some() || harness == "opencode" || app.binding(&config.session_id).is_some() { return None; }
    if !capabilities.mcp_servers && !capabilities.host_tools { return None; }

    let runtime = lease.tools();
    let store = ConfigStore::in_dir(lease.data_dir());
    let mut saved = match blocking(move || store.into_config().operation("Read project tool settings")).await {
        Ok(saved) => saved,
        Err(error) => {
            runtime.clear_hosts();
            eprintln!("Not contributing tools: the project tool settings could not be read ({})", error.reason);
            return None;
        }
    };

    let settings = saved.projects.remove(config.project.as_deref().unwrap_or_default()).unwrap_or_default();
    let service = runtime.remote_service(lease, lease.application()?).await
        .inspect_err(|error| eprintln!("Remote tools are unavailable: {}", error.reason)).ok();
    if service.is_some() {
        let runtime = runtime.clone();
        let data_dir = lease.data_dir().to_owned();
        match blocking(move || Ok(runtime.refresh_hosts(&data_dir, &saved.remote_hosts, false))).await {
            Ok(warnings) => for warning in warnings { eprintln!("A Remote host is unavailable: {warning}") },
            Err(error) => eprintln!("Could not refresh Remote hosts: {}", error.reason),
        }
    }

    if capabilities.host_tools {
        for name in omgui_mcp::session_disabled_tools(&settings) {
            if !config.disabled_tools.contains(&name) {
                config.disabled_tools.push(name);
            }
        }
    }

    let scope = Arc::new(ToolScope {
        app: app.clone(), session: config.session_id.clone(), harness: harness.to_owned(), project: config.project.clone(), policy: settings,
        closed: runtime.session_tools.child_token(),
    });
    let mut tools = match runtime.mcp_manager(lease.data_dir()).await {
        Ok(manager) => {
            await_ready(&manager).await;
            let scope = scope.clone();
            omgui_mcp::host_tools(&manager, Arc::new(move |server, tool| scope.policy.mcp_tool_enabled(server, tool)))
        }
        Err(error) => {
            eprintln!("MCP tools are unavailable: {error}");
            Vec::new()
        }
    };
    if let Some(service) = service {
        tools.extend(omgui_remote::tools(service).into_iter()
            .filter(|spec| scope.policy.mcp_tool_enabled(omgui_remote::SERVER_NAME, &spec.name)));
    }
    tools.retain(|spec| !scope.policy.disabled_tools.contains(&spec.name) && !config.disabled_tools.contains(&spec.name));
    if capabilities.host_tools {
        retain_allowed(&mut config.host_tools, &config.disabled_tools);
    }

    if tools.is_empty() { return None; }
    scope.install(config, tools, capabilities.host_tools).await
        .inspect_err(|error| eprintln!("Session MCP tools are unavailable: {error}")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use omgui_tools_api::ToolOutput;

    fn spec(name: &str) -> omgui_tools_api::ToolSpec {
        omgui_tools_api::ToolSpec {
            name: name.to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({}),
            read_only: false,
            destructive: false,
            run: Arc::new(|_, _| Box::pin(std::future::ready(omgui_util_api::error::fail(Errc::Unsupported, "test tool")))),
        }
    }

    #[test]
    fn project_disables_cover_builtin_and_mcp_names() {
        let settings = ProjectTools {
            disabled_tools: BTreeSet::from(["remote_bash".to_owned()]),
            disabled_mcp_tools: BTreeMap::from([("git".to_owned(), BTreeSet::from(["push".to_owned()]))]),
        };
        let names = omgui_mcp::session_disabled_tools(&settings);
        assert!(names.contains(&"remote_bash".to_owned()));
        assert!(names.contains(&"mcp__git__push".to_owned()));
        assert!(settings.mcp_tool_enabled("git", "pull"));
        assert!(!settings.mcp_tool_enabled("git", "push"));
    }

    #[tokio::test]
    async fn contributed_tools_cannot_run_until_the_session_is_bound() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use omgui_bus_api::NodeKey;

        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(omgui_app::Application::open_local(dir.path().into(), NodeKey([4; 32]), "node".into()).unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tool = spec("workspace_tool");
        let count = Arc::clone(&calls);
        tool.run = Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok(ToolOutput { blocks: Vec::new(), is_error: false }) })
        });
        scope_tools(std::slice::from_mut(&mut tool), Arc::new(ToolScope {
            app, session: "one".into(), harness: "omp".into(), project: None, policy: ProjectTools::default(),
            closed: CancellationToken::new(),
        }));
        for session in ["one", "other"] {
            let error = (tool.run)(CallCtx { session_id: session.into(), ..CallCtx::default() }, serde_json::json!({})).await.unwrap_err();
            assert_eq!(error.code, Errc::PermissionDenied);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn any_single_change_refuses_workspace_tools() {
        use omgui_bus_api::NodeKey;
        use omgui_harness::testing::ScriptedAdapter;
        type Change = fn(&mut ToolScope);

        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(omgui_app::Application::open_local(dir.path().into(), NodeKey([5; 32]), "node".into()).unwrap());
        app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
        let config = SessionConfig {
            session_id: "one".into(), cwd: dir.path().into(), approval_mode: Some("always-ask".into()), ..Default::default()
        };
        app.start_with_tools("scripted", config, None).await.unwrap();
        let ctx = CallCtx { session_id: "one".into(), ..CallCtx::default() };
        let check = async |change: Change| {
            let mut scope = ToolScope {
                app: app.clone(), session: "one".into(), harness: "scripted".into(), project: None,
                policy: ProjectTools::default(), closed: CancellationToken::new(),
            };
            change(&mut scope);
            Arc::new(scope).check(&ctx).await
        };
        check(|_| {}).await.unwrap();
        let changes: [(&str, Change); 4] = [
            ("closed", |scope| scope.closed.cancel()),
            ("project", |scope| scope.project = Some("other".into())),
            ("tool settings", |scope| { scope.policy.disabled_tools.insert("remote_bash".into()); }),
            ("harness", |scope| scope.harness = "other".into()),
        ];
        for (name, change) in changes {
            assert_eq!(check(change).await.unwrap_err().code, Errc::PermissionDenied, "{name}");
        }
        app.shutdown().await.unwrap();
    }

    #[test]
    fn dropping_the_tool_runtime_closes_every_sessions_tools() {
        use crate::tool_actions::tools::Runtime;
        use omgui_bus_api::NodeKey;

        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(omgui_app::Application::open_local(dir.path().into(), NodeKey([6; 32]), "node".into()).unwrap());
        let runtime = Runtime::default();
        let scopes = ["one", "two"].map(|session| ToolScope {
            app: app.clone(), session: session.into(), harness: "omp".into(), project: None,
            policy: ProjectTools::default(), closed: runtime.session_tools.child_token(),
        });
        let allowed = || scopes.each_ref().map(|scope| {
            scope.allows(Some(&CallCtx { session_id: scope.session.clone(), ..CallCtx::default() }))
        });
        assert_eq!(allowed(), [true, true]);
        drop(runtime);
        assert_eq!(allowed(), [false, false]);
    }

    #[test]
    fn disabled_names_remove_host_tools_by_their_harness_name() {
        let mut tools = vec![spec("remote_bash"), spec("remote_file"), spec("git__push")];
        retain_allowed(&mut tools, &["remote_bash".to_owned()]);
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["remote_file", "git__push"]);
    }

    async fn check_workspace_binding(node: u8, direct: bool, reject: bool) {
        use crate::tool_actions::tools::Runtime;
        use omgui_bus_api::NodeKey;
        use omgui_core_api::SessionMode;
        use omgui_harness::testing::ScriptedAdapter;

        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(omgui_app::Application::open_local(dir.path().into(), NodeKey([node; 32]), "node".into()).unwrap());
        let adapter = ScriptedAdapter::new("scripted");
        let adapter = if reject { adapter.rejecting_plan_resume() } else { adapter };
        app.register_adapter(Arc::new(adapter), &["always-ask"]);
        let runtime = Runtime::default();
        let ctx = CallCtx { session_id: "one".into(), ..Default::default() };
        let prepare = async || {
            let scope = Arc::new(ToolScope {
                app: app.clone(), session: ctx.session_id.clone(), harness: "scripted".into(), project: None,
                policy: ProjectTools::default(), closed: runtime.session_tools.child_token(),
            });
            let mut config = SessionConfig {
                session_id: ctx.session_id.clone(), cwd: dir.path().into(), approval_mode: Some("always-ask".into()), ..Default::default()
            };
            let mut tool = spec("workspace_tool");
            if direct || reject {
                tool.run = Arc::new(|_, _| Box::pin(async { Ok(ToolOutput::text("authorized")) }));
            }
            let guard = scope.clone().install(&mut config, vec![tool], direct).await.unwrap();
            assert_eq!(config.host_tools.len(), usize::from(direct));
            assert_eq!(config.mcp_servers.len(), usize::from(!direct));
            (config, guard, scope)
        };
        let (start, guard, original) = prepare().await;
        let direct_tool = start.host_tools.first().cloned();
        let transport = (!direct && !reject).then(|| start.mcp_servers[0].transport.clone());
        app.start_with_tools("scripted", start, Some(guard)).await.unwrap();
        let _discovery = if let Some(transport) = transport {
            let manager = omgui_mcp::Manager::new(omgui_mcp::Options::default()).unwrap();
            manager.add(omgui_mcp::ServerSpec::new("workspace", transport).unwrap()).unwrap();
            await_ready(&manager).await;
            let tools = manager.tools("workspace", &omgui_mcp::allow_all).unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0].name, "workspace_tool");
            manager.shutdown().await;
            Some((manager, tools))
        } else {
            None
        };
        assert!(!original.allows(None));
        assert!(!original.allows(Some(&CallCtx { session_id: "two".into(), ..CallCtx::default() })));
        assert!(original.allows(Some(&ctx)));
        original.clone().check(&ctx).await.unwrap();
        let swap = app.set_mode("one", SessionMode::Plan).await;
        if reject {
            assert_eq!(swap.unwrap_err().code, Errc::Unsupported);
        } else {
            swap.unwrap();
            if let Some(tool) = &direct_tool {
                assert_eq!((tool.run)(ctx.clone(), serde_json::json!({})).await.unwrap_err().code, Errc::PermissionDenied);
            } else {
                assert_eq!(original.clone().check(&ctx).await.unwrap_err().code, Errc::PermissionDenied);
            }
            app.set_mode("one", SessionMode::Normal).await.unwrap();
            if let Some(tool) = &direct_tool {
                assert_eq!((tool.run)(ctx.clone(), serde_json::json!({})).await.unwrap().joined_text(), "authorized");
            } else {
                original.clone().check(&ctx).await.unwrap();
            }
            app.retire("one", &app.binding("one").unwrap()).unwrap().await.unwrap();
        }
        assert!(original.closed.is_cancelled());
        let (resume, guard, replacement) = prepare().await;
        app.resume_with_tools("one", resume, Some(guard)).await.unwrap();
        assert!(replacement.allows(Some(&ctx)));
        assert!(!original.allows(Some(&ctx)));
        assert_eq!(original.check(&ctx).await.unwrap_err().code, Errc::PermissionDenied);
        replacement.clone().check(&ctx).await.unwrap();
        if let Some(stale) = direct_tool {
            assert_eq!((stale.run)(ctx.clone(), serde_json::json!({})).await.unwrap_err().code, Errc::PermissionDenied);
        }
        omgui_napi::Resource::shutdown(&runtime).await.unwrap();
        assert!(replacement.closed.is_cancelled());
        assert!(!replacement.allows(Some(&ctx)));
        assert_eq!(replacement.check(&ctx).await.unwrap_err().code, Errc::PermissionDenied);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn revoked_workspace_scope_cannot_authorize_a_replacement_with_the_same_session_id() {
        check_workspace_binding(4, false, false).await;
    }

    #[tokio::test]
    async fn workspace_tools_expire_on_failed_plan_swaps_and_cannot_follow_the_next_binding() {
        for (direct, reject) in [(true, false), (true, true), (false, true)] {
            check_workspace_binding(6, direct, reject).await;
        }
    }
}
