mod docker;
mod full_output;
mod local_image;
pub(crate) mod peer_docker;

use std::sync::Arc;
use omgui_napi::Lease;
use omgui_settings::app::BrowserCapture;
use omgui_surfaces::{CaptureMode, McpEndpoint, SurfaceHub};
use tokio::sync::{broadcast::error::RecvError, watch};
use tokio::task::AbortHandle;
use crate::configuration::preferences;
use crate::tool_actions::tools::Runtime;

async fn observe(lease: &Lease, hub: Arc<SurfaceHub>, revision: watch::Sender<u64>) -> Option<AbortHandle> {
    let manager = lease.state().resource::<Runtime>().mcp_manager(lease.data_dir()).await.ok()?;
    let mut events = manager.events();
    let _ = hub.refresh_declared(&manager).await;
    let hub = Arc::downgrade(&hub);
    let task = tokio::spawn(async move {
        while let Ok(_) | Err(RecvError::Lagged(_)) = events.recv().await {
            let Some(hub) = hub.upgrade() else { return };
            let _ = hub.refresh_declared(&manager).await;
            revision.send_modify(|revision| *revision += 1);
        }
    });
    Some(task.abort_handle())
}

pub fn surface_host() -> omgui_node_surfaces::SurfaceHost {
    omgui_node_surfaces::SurfaceHost {
        session_path: |data, session, target| Box::pin(local_image::session_path(data, session, target)),
        session_document: |data, session, target| Box::pin(local_image::session_document(data, session, target)),
        capture: |dir| match preferences::browser_capture(dir) {
            Ok(BrowserCapture::VirtualDisplay) => CaptureMode::VirtualDisplay,
            _ => CaptureMode::Screencast,
        },
        save_capture: |dir, mode| preferences::set_browser_capture(dir, match mode {
            CaptureMode::VirtualDisplay => BrowserCapture::VirtualDisplay,
            CaptureMode::Screencast => BrowserCapture::Screencast,
        }),
        observe: |lease, hub, revision| Box::pin(observe(lease, hub, revision)),
        endpoint: |hub| Box::pin(McpEndpoint::start(hub, omgui_mcp::HttpServer)),
        docker_endpoint: |lease, hub| Box::pin(docker::endpoint(lease, hub)),
        ticket: || omgui_id::random_hex(24),
        peer_docker_offers: peer_docker::offered,
        open_peer_docker: |lease, uri| Box::pin(peer_docker::open(lease, uri)),
    }
}
