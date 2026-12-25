pub mod surfaces;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use futures::future::BoxFuture;
use napi::Result;
use omgui_napi::Lease;
use omgui_base_api::surface::SurfaceUri;
use omgui_surfaces::stream::Surface;
use omgui_surfaces::{CaptureMode, McpEndpoint, SurfaceHub};
use tokio::sync::watch;
use tokio::task::AbortHandle;

type SessionFile<T> = fn(String, String, String) -> BoxFuture<'static, Result<Option<T>>>;
type Observe = for<'a> fn(&'a Lease, Arc<SurfaceHub>, watch::Sender<u64>) -> BoxFuture<'a, Option<AbortHandle>>;
type Endpoint = fn(Arc<SurfaceHub>) -> BoxFuture<'static, omgui_util_api::error::Result<McpEndpoint>>;
type DockerEndpoint = for<'a> fn(&'a Lease, Arc<SurfaceHub>) -> BoxFuture<'a, omgui_util_api::error::Result<Option<McpEndpoint>>>;
type PeerView = for<'a> fn(&'a Lease, SurfaceUri) -> BoxFuture<'a, omgui_util_api::error::Result<Arc<dyn Surface>>>;

pub struct SurfaceHost {
    pub session_path: SessionFile<PathBuf>,
    pub session_document: SessionFile<(PathBuf, Vec<u8>)>,
    pub capture: fn(&Path) -> CaptureMode,
    pub save_capture: fn(&Path, CaptureMode) -> Result<()>,
    pub observe: Observe,
    pub endpoint: Endpoint,
    pub docker_endpoint: DockerEndpoint,
    pub ticket: fn() -> String,
    pub peer_docker_offers: fn(&Lease) -> Vec<(SurfaceUri, String)>,
    pub open_peer_docker: PeerView,
}

static HOST: OnceLock<SurfaceHost> = OnceLock::new();

pub fn install(host: SurfaceHost) {
    assert!(HOST.set(host).is_ok(), "surface host already installed");
}

#[cfg(test)]
use omgui_app_node::surface_host as host;

#[cfg(not(test))]
fn host() -> &'static SurfaceHost {
    HOST.get().expect("addon must install surface host")
}
