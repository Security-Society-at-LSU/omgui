use super::{BrowserConfig, Capture, Instance, cdp, open_display_tab, screencast, set_viewport};
use crate::browser::input::{Command, InputMapper};
use crate::browser::structured::PageInfo;
use crate::feed::InputLog;
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::page::{CaptureScreenshotFormat, CaptureScreenshotParams, StopScreencastParams};
use crate::stream::{Frame, Surface};
use omgui_base_api::surface::{Input, InputEvent, SurfaceInfo, SurfaceUri};
use omgui_core_api::SurfaceMode;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, OrCode, Result};
use omgui_util_api::time::now_us;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{Semaphore, broadcast};

const WHEEL_WINDOW: u32 = 2;

pub struct Tab {
    uri: SurfaceUri,
    pub(in crate::browser) page: Page,
    log: Arc<Mutex<InputLog>>,
    mapper: Mutex<InputMapper>,
    input_slots: Semaphore,
    pub(in crate::browser) label: Mutex<String>,
    capture: Capture,
}

impl Tab {
    pub(in crate::browser) async fn create(uri: SurfaceUri, config: &BrowserConfig, shared: Option<&Arc<Instance>>) -> Result<Arc<Self>> {
        let log = Arc::<Mutex<InputLog>>::default();
        let (page, capture) = match shared {
            Some(instance) => instance.open_screencast(log.clone()).await?,
            None => open_display_tab(config, log.clone()).await?,
        };
        let label = Mutex::new(uri.name().to_owned());
        let input_slots = Semaphore::new(WHEEL_WINDOW as usize);
        Ok(Arc::new(Self { uri, page, log, mapper: Mutex::default(), input_slots, label, capture }))
    }

    pub fn uri(&self) -> &SurfaceUri {
        &self.uri
    }

    pub async fn navigate(&self, url: &str) -> Result<PageInfo> {
        self.page.goto(url).await.map_err(cdp)?;
        self.page_info().await
    }

    pub async fn reload(&self) -> Result<()> {
        self.page.reload().await.map_err(cdp)?;
        Ok(())
    }

    pub async fn page_info(&self) -> Result<PageInfo> {
        let info = self.metadata().await?;
        let label = if info.title.is_empty() { &info.url } else { &info.title };
        label.clone_into(&mut self.label.locked());
        Ok(info)
    }

    pub async fn current_url(&self) -> Result<String> {
        Ok(self.metadata().await?.url)
    }

    pub async fn page_text(&self) -> Result<String> {
        let value = self.page.evaluate_expression("document.body ? document.body.innerText : ''").await.map_err(cdp)?;
        value.into_value().or_code(Errc::Protocol)
    }

    pub async fn page_source(&self) -> Result<String> {
        self.page.content().await.map_err(cdp)
    }

    pub(in crate::browser) async fn close(&self) {
        if let Err(error) = self.shutdown(true).await {
            tracing::warn!(%error, uri = %self.uri(), "closing tab");
        }
    }

    pub(in crate::browser) async fn shutdown(&self, close_page: bool) -> Result<()> {
        self.stop_feed();
        match &self.capture {
            Capture::Screencast { .. } if close_page => self.page.clone().close().await.map_err(cdp),
            Capture::Screencast { .. } => Ok(()),
            #[cfg(target_os = "linux")]
            Capture::Display { instance, owner, .. } => {
                instance.shutdown().await;
                let session = owner.locked().take();
                let Some((display, thread)) = session else { return Ok(()) };
                let result = display.stop().await;
                let _ = tokio::task::spawn_blocking(move || thread.join()).await;
                result
            }
        }
    }

    pub(in crate::browser) fn size(&self) -> (u32, u32) {
        match &self.capture {
            Capture::Screencast { size, .. } => *size.locked(),
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.size(),
        }
    }

    async fn resize(&self, width: u32, height: u32) -> Result<()> {
        match &self.capture {
            Capture::Screencast { size, .. } => {
                if (width, height) == *size.locked() { return Ok(()); }
                self.page.execute(StopScreencastParams::default()).await.map_err(cdp)?;
                set_viewport(&self.page, width, height).await?;
                screencast::start(&self.page, width, height).await?;
                *size.locked() = (width, height);
            }
            #[cfg(target_os = "linux")]
            Capture::Display { target, screen, .. } => {
                let (width, height) = (width.min(screen.0), height.min(screen.1));
                if (width, height) == target.size() { return Ok(()); }
                set_viewport(&self.page, width, height).await?;
                target.resize(width, height);
            }
        }
        Ok(())
    }

    fn stop_feed(&self) {
        match &self.capture {
            Capture::Screencast { pump, .. } => pump.abort(),
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.stop(),
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.stop_feed();
    }
}

#[async_trait]
impl Surface for Tab {
    fn info(&self) -> SurfaceInfo {
        let (width, height) = self.size();
        let name = self.label.locked().clone();
        SurfaceInfo { uri: self.uri.clone(), name, width, height, mode: SurfaceMode::Pixel, mime: None }
    }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        match &self.capture {
            Capture::Screencast { feed, .. } => {
                let receiver = feed.subscribe();
                feed.republish_keyframe();
                Ok(receiver)
            }
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.subscribe(),
        }
    }

    async fn request_keyframe(&self) -> Result<()> {
        match &self.capture {
            Capture::Screencast { feed, .. } => feed.republish_keyframe(),
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.request_keyframe()?,
        }
        Ok(())
    }

    async fn input(&self, event: InputEvent) -> Result<()> {
        let slots = if matches!(event.input, Input::Scroll { .. }) { 1 } else { WHEEL_WINDOW };
        let _permit = self.input_slots.acquire_many(slots).await.expect("tab input semaphore is never closed");
        let Some(command) = self.mapper.locked().map(&event.input, Instant::now()) else { return Ok(()) };
        match command {
            Command::Mouse(params) => drop(self.page.execute(params).await.map_err(cdp)?),
            Command::Key(params) => drop(self.page.execute(params).await.map_err(cdp)?),
            Command::Text(params) => drop(self.page.execute(params).await.map_err(cdp)?),
            Command::Resize { width, height } => self.resize(width, height).await?,
        }
        self.log.locked().record(event.seq, now_us());
        Ok(())
    }

    async fn screenshot(&self) -> Result<Bytes> {
        let params = CaptureScreenshotParams { format: Some(CaptureScreenshotFormat::Png), ..Default::default() };
        let shot = self.page.execute(params).await.map_err(cdp)?;
        Ok(Bytes::from(STANDARD.decode(shot.result.data.as_ref() as &str).or_code(Errc::Protocol)?))
    }
}
