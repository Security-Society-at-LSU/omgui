use crate::feed::FrameFeed;
use crate::hub::tools::{CLICK, ClickArgs, ClickButton, SCREENSHOT, SCROLL, ScrollArgs, TYPE, TypeArgs, modifier_keys};
use crate::mode_error;
use crate::pixels::png_size;
use async_trait::async_trait;
use bytes::Bytes;
use crate::stream::{Document, Frame, Surface};
use omgui_base_api::surface::{Encoding, Input, InputEvent, MouseButton, Rect, SurfaceInfo};
use omgui_core_api::SurfaceMode;
use omgui_tools_api::{OutputBlock, ToolOutput};
use omgui_tools_api::mcp::McpClient;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result, fail};
use omgui_util_api::time::now_us;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};
use omgui_task::OwnedTask;

const POLL: Duration = Duration::from_millis(500);

struct Shared {
    manager: Arc<dyn McpClient>,
    server: String,
    info: SurfaceInfo,
    size: Mutex<(u32, u32)>,
    feed: FrameFeed,
    input_done: AtomicU64,
    wake: Notify,
    press: Mutex<Option<MouseButton>>,
}

impl Shared {
    async fn call(&self, tool: &str, arguments: Value) -> Result<ToolOutput> {
        let output = self.manager.call(&self.server, tool, arguments).await?;
        if output.is_error {
            return fail(Errc::Rejected, format!("{tool} on {}: {}", self.server, output.joined_text()));
        }
        Ok(output)
    }

    async fn screenshot(&self) -> Result<Bytes> {
        let output = self.call(SCREENSHOT, json!({ "uri": self.info.uri.as_str() })).await?;
        let image = output.blocks.into_iter().find_map(|b| if let OutputBlock::Image { data, .. } = b { Some(data) } else { None });
        image.ok_or_else(|| omgui_util_api::error::err(Errc::Protocol, format!("{SCREENSHOT} returned no image")))
    }

    async fn publish(&self) -> Result<()> {
        let input_seq = self.input_done.load(Ordering::Acquire);
        let png = self.screenshot().await?;
        let (width, height) = png_size(&png).ok_or_else(|| omgui_util_api::error::err(Errc::Protocol, format!("{SCREENSHOT} isn't a PNG")))?;
        *self.size.locked() = (width, height);
        let region = Rect { x: 0, y: 0, width, height };
        let frame = Frame { seq: 0, captured_us: now_us(), input_seq, width, height, region, encoding: Encoding::Png, keyframe: true, data: png };
        self.feed.publish(frame);
        Ok(())
    }

    async fn input(&self, event: InputEvent) -> Result<()> {
        let uri = || self.info.uri.as_str().to_owned();
        let (tool, args) = match event.input {
            Input::MouseButton { button, pressed: true, .. } => {
                *self.press.locked() = Some(button);
                return Ok(());
            }
            Input::MouseButton { x, y, button, pressed: false, modifiers } => {
                if self.press.locked().take() != Some(button) { return Ok(()); }
                let Ok(button) = ClickButton::try_from(button) else {
                    return fail(Errc::Unsupported, format!("{CLICK} takes left, middle and right clicks"));
                };
                let args = ClickArgs { uri: uri(), x, y, button, count: 1, modifiers: modifier_keys(modifiers) };
                (CLICK, serde_json::to_value(args)?)
            }
            Input::Scroll { x, y, dx, dy, .. } => (SCROLL, serde_json::to_value(ScrollArgs { uri: uri(), x, y, dx, dy })?),
            Input::Text { text } => (TYPE, serde_json::to_value(TypeArgs { uri: uri(), text, submit: false })?),
            Input::Key { key, pressed: true, .. } if key == "Enter" => {
                (TYPE, serde_json::to_value(TypeArgs { uri: uri(), text: String::new(), submit: true })?)
            }
            Input::Key { .. } | Input::MouseMove { .. } | Input::Resize { .. } => return Ok(()),
        };
        self.call(tool, args).await?;
        self.input_done.fetch_max(event.seq, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(())
    }
}

pub(crate) struct McpSurface {
    _poll: Option<OwnedTask>,
    shared: Arc<Shared>,
}

impl McpSurface {
    pub(crate) fn new(manager: Arc<dyn McpClient>, server: String, info: SurfaceInfo) -> Self {
        let pixel = info.mode == SurfaceMode::Pixel;
        let shared = Arc::new(Shared {
            manager,
            server,
            size: Mutex::new((info.width, info.height)),
            info,
            feed: FrameFeed::new(4),
            input_done: AtomicU64::new(0),
            wake: Notify::new(),
            press: Mutex::new(None),
        });
        let poll = pixel.then(|| OwnedTask::new(tokio::spawn(poll(Arc::downgrade(&shared)))));
        Self { _poll: poll, shared }
    }

    fn in_mode(&self, mode: SurfaceMode) -> Result<&SurfaceInfo> {
        let info = &self.shared.info;
        if info.mode != mode {
            return Err(mode_error(&info.uri, info.mode));
        }
        Ok(info)
    }
}

async fn poll(surface: std::sync::Weak<Shared>) {
    while let Some(shared) = surface.upgrade() {
        if shared.feed.viewers() > 0
            && let Err(error) = shared.publish().await
        {
            tracing::debug!(%error, server = shared.server, "mcp surface screenshot");
        }
        let _ = tokio::time::timeout(POLL, shared.wake.notified()).await;
    }
}

#[async_trait]
impl Surface for McpSurface {
    fn info(&self) -> SurfaceInfo {
        let (width, height) = *self.shared.size.locked();
        SurfaceInfo { width, height, ..self.shared.info.clone() }
    }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        self.in_mode(SurfaceMode::Pixel)?;
        let receiver = self.shared.feed.subscribe();
        self.shared.wake.notify_one();
        Ok(receiver)
    }

    async fn request_keyframe(&self) -> Result<()> {
        self.shared.wake.notify_one();
        Ok(())
    }

    async fn input(&self, event: InputEvent) -> Result<()> {
        self.in_mode(SurfaceMode::Pixel)?;
        self.shared.input(event).await
    }

    async fn document(&self) -> Result<Document> {
        let info = self.in_mode(SurfaceMode::Document)?;
        let (mime, data) = self.shared.manager.document(&self.shared.server, &info.uri).await?;
        let mime = mime.or_else(|| info.mime.clone()).unwrap_or_else(|| "application/octet-stream".to_owned());
        Ok(Document { name: info.name.clone(), mime, data })
    }

    async fn screenshot(&self) -> Result<Bytes> {
        self.shared.screenshot().await
    }
}
