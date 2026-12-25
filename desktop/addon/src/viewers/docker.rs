use std::sync::Arc;
use omgui_app::Application;
use omgui_core_api::attr;
use omgui_harness_api::SessionState;
use omgui_napi::Lease;
use omgui_surfaces::docker::{Approve, Authorize, MCP_NAME, not_approved};
use omgui_surfaces::{McpEndpoint, SurfaceHub};
use omgui_util_api::error::{Errc, Result, err};
use crate::runtime::{self, AppHandle};

pub(super) async fn endpoint(lease: &Lease, hub: Arc<SurfaceHub>) -> Result<Option<McpEndpoint>> {
    let Some(app) = runtime::application(lease) else { return Ok(None) };
    let approving = Arc::downgrade(&app);
    let approve: Approve = Arc::new(move |session, title, detail| {
        let app = approving.upgrade();
        Box::pin(async move {
            match app {
                Some(app) if app.confirm_local_operation(session, title, detail).await => Ok(()),
                _ => Err(not_approved()),
            }
        })
    });
    let authorizing = Arc::downgrade(&app);
    let authorize: Authorize = Arc::new(move |session, tool| {
        let app = authorizing.upgrade();
        Box::pin(async move {
            let app: AppHandle = app.ok_or_else(denied)?;
            tokio::task::spawn_blocking(move || authorize_tool(&app, &session, &tool)).await.map_err(std::io::Error::from)?
        })
    });
    McpEndpoint::start_docker(hub, omgui_mcp::HttpServer, approve, authorize).await
}

fn denied() -> omgui_util_api::error::Error {
    err(Errc::PermissionDenied, "Docker MCP requires a live local session")
}

fn authorize_tool(app: &Application, session: &str, tool: &str) -> Result<()> {
    let _binding = app.binding(session).filter(|binding| binding.state() != SessionState::Closed).ok_or_else(denied)?;
    let live = app.library().live(session).ok_or_else(denied)?;
    let project = live.writer.with_dom(|dom| {
        crate::owned_root(dom, session, app.node()).filter(|root| root.attr(attr::DELEGATED_ACCESS).is_none())
            .map(|root| root.str_attr(attr::PROJECT).unwrap_or_default().to_owned())
    }).ok_or_else(denied)?;
    let policy = app.config().load()?.project_tools(&project);
    if !policy.mcp_tool_enabled(MCP_NAME, tool) || policy.disabled_tools.contains(tool) {
        return Err(err(Errc::PermissionDenied, "This project disables that Docker MCP tool"));
    }
    Ok(())
}
