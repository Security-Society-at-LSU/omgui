use crate::not_found;
use crate::vnc::RfbSurface;
use crate::stream::Surface;
use omgui_base_api::surface::{SurfaceInfo, SurfaceUri};
use omgui_core_api::SurfaceMode;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result, fail};
use std::sync::{Arc, Mutex, Weak};

pub const SERVER_NAME: &str = "vm";

pub(super) struct Endpoint {
    pub uri: SurfaceUri,
    pub password: Mutex<Option<String>>,
    open: Mutex<Weak<RfbSurface>>,
}

#[derive(Default)]
pub struct RfbServer {
    endpoints: Mutex<Vec<Arc<Endpoint>>>,
}

impl RfbServer {
    pub fn uri(&self, address: &str) -> Result<SurfaceUri> {
        let address = address.trim();
        let (host, port) = address.rsplit_once(':').unwrap_or_default();
        if host.is_empty() || host.contains('/') || port.parse::<u16>().is_err() {
            return fail(Errc::InvalidArgument, format!("`{address}` isn't a host:port address"));
        }
        SurfaceUri::new(SERVER_NAME, address)
    }

    pub fn add(&self, address: &str, password: Option<String>) -> Result<SurfaceUri> {
        let uri = self.uri(address)?;
        let password = password.filter(|p| !p.is_empty());
        let mut endpoints = self.endpoints.locked();
        if let Some(endpoint) = endpoints.iter().find(|e| e.uri == uri) {
            *endpoint.password.locked() = password;
        } else {
            endpoints.push(Arc::new(Endpoint { uri: uri.clone(), password: Mutex::new(password), open: Mutex::default() }));
        }
        Ok(uri)
    }

    pub fn list(&self) -> Vec<SurfaceInfo> {
        self.endpoints.locked().clone().into_iter().map(|endpoint| match endpoint.open.locked().upgrade() {
            Some(surface) => surface.info(),
            None => SurfaceInfo {
                uri: endpoint.uri.clone(), name: endpoint.uri.name().to_owned(),
                width: 0, height: 0, mode: SurfaceMode::Pixel, mime: None,
            },
        }).collect()
    }

    pub async fn open(&self, uri: &SurfaceUri) -> Result<Arc<RfbSurface>> {
        self.open_registered(uri).await?.ok_or_else(|| not_found(uri))
    }

    pub(crate) async fn open_registered(&self, uri: &SurfaceUri) -> Result<Option<Arc<RfbSurface>>> {
        if uri.server() != SERVER_NAME { return Ok(None); }
        let endpoint = self.endpoints.locked().iter().find(|e| &e.uri == uri).cloned();
        let Some(endpoint) = endpoint else { return Ok(None) };
        if let Some(surface) = endpoint.open.locked().upgrade() { return Ok(Some(surface)); }
        let surface = RfbSurface::connect(endpoint.clone()).await?;
        let mut open = endpoint.open.locked();
        if let Some(existing) = open.upgrade() { return Ok(Some(existing)); }
        let surface = Arc::new(surface);
        *open = Arc::downgrade(&surface);
        Ok(Some(surface))
    }
}
