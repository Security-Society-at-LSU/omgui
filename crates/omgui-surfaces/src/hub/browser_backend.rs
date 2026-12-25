use super::{CaptureMode, HubConfig, SurfaceHub, VirtualDisplaySetup};
use crate::browser::{BrowserServer, Tab};
use crate::not_found;
use omgui_base_api::surface::SurfaceUri;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result};
use std::sync::Arc;

impl SurfaceHub {
    pub fn capture(&self) -> CaptureMode {
        *self.capture.locked()
    }

    pub fn set_capture(&self, mode: CaptureMode) -> Result<()> {
        if mode == CaptureMode::VirtualDisplay {
            display(&self.config)?;
        }
        *self.capture.locked() = mode;
        Ok(())
    }

    pub async fn capture_pending(&self) -> bool {
        let server = self.browser.lock().await.clone();
        server.is_some_and(|s| mode_of(&s) != self.capture() && s.has_tabs())
    }

    pub async fn tab(&self, uri: &SurfaceUri) -> Result<Arc<Tab>> {
        let server = self.browser.lock().await.clone().ok_or_else(|| not_found(uri))?;
        server.tab(uri)
    }

    pub(super) async fn browser(&self) -> Result<Arc<BrowserServer>> {
        let config = &self.config;
        let mut slot = self.browser.lock().await;
        let mode = self.capture();
        if let Some(server) = &*slot {
            if mode_of(server) == mode || server.has_tabs() {
                return Ok(server.clone());
            }
            if let Err(error) = server.shutdown().await {
                tracing::warn!(%error, "stopping the browser to switch its capture");
            }
            *slot = None;
        }
        let no_browser = "no Chrome or Chromium is installed (looked on PATH, in the usual install locations and among Playwright's browsers)";
        let mut browser = config.browser.clone().ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, no_browser))?;
        if mode == CaptureMode::VirtualDisplay {
            let setup = display(config)?;
            (browser.executable, browser.xvfb) = (setup.chrome, Some(setup.xvfb));
        }
        let server = Arc::new(BrowserServer::launch(browser).await?);
        *slot = Some(server.clone());
        Ok(server)
    }
}

fn display(config: &HubConfig) -> Result<VirtualDisplaySetup> {
    let unavailable = |e| omgui_util_api::error::err(Errc::Unsupported, format!("the virtual display can't run here: {e}"));
    config.virtual_display.clone().map_err(unavailable)
}

fn mode_of(server: &BrowserServer) -> CaptureMode {
    if server.config().xvfb.is_some() { CaptureMode::VirtualDisplay } else { CaptureMode::Screencast }
}
