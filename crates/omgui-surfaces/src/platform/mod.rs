mod discovery;
#[cfg(target_os = "linux")]
mod x11;
#[cfg(target_os = "linux")]
mod xvfb;

pub(super) use discovery::{PLAYWRIGHT, installed_browsers};
pub(crate) use discovery::user_namespaces;
use super::chrome::{BrowserConfig, TAB_SIZE};
use super::tab::Tab;
use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
use super::{FRAME_BACKLOG, cdp, screencast};
use crate::stream::Frame;
use tokio::sync::broadcast;
use crate::feed::{FrameFeed, InputLog};
use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::page::EventScreencastFrame;
use chromiumoxide::browser::{Browser, BrowserConfig as CdpConfig};
use futures::StreamExt;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, OrCode, Result};
use std::time::Duration;
use std::path::Path;
use omgui_task::OwnedTask;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::task::JoinHandle;

#[cfg(target_os = "linux")]
use {
    omgui_workload::Owner,
    x11::{CaptureTarget, X11Capture, spawn_capture},
};
#[cfg(target_os = "linux")]
use xvfb::VirtualDisplay;

pub(crate) const VIRTUAL_DISPLAY_SUPPORTED: bool = cfg!(target_os = "linux");
pub const VIRTUAL_DISPLAY_UNAVAILABLE: &str = "needs Linux (Xvfb)";

#[cfg(target_os = "linux")]
fn display_error(e: impl std::fmt::Display) -> Error {
    omgui_util_api::error::err(Errc::Io, format!("virtual display: {e}"))
}

#[cfg(target_os = "linux")]
const DISPLAY_FPS: u32 = 60;

#[cfg(target_os = "linux")]
const CHROMIUM_CGROUP: &str = "_OMGUI_CHROMIUM_CGROUP";
#[cfg(target_os = "linux")]
const CHROMIUM_BINARY: &str = "_OMGUI_CHROMIUM_BINARY";

#[cfg(target_os = "linux")]
pub fn bootstrap_chromium() -> std::io::Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::io;
    use std::os::unix::{ffi::OsStringExt, process::CommandExt};

    let Some(group) = std::env::var_os(CHROMIUM_CGROUP) else { return Ok(()) };
    let binary = std::env::var_os(CHROMIUM_BINARY)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing Chromium bootstrap executable"))?;
    let decode = |value: std::ffi::OsString| {
        STANDARD.decode(value.into_encoded_bytes())
            .map(std::ffi::OsString::from_vec)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    };
    let binary = decode(binary)?;
    let group = decode(group)?;
    omgui_workload::join_terminal(Path::new(&group))?;
    Err(std::process::Command::new(binary)
        .args(std::env::args_os().skip(1))
        .env_remove(CHROMIUM_CGROUP)
        .env_remove(CHROMIUM_BINARY)
        .exec())
}

const HEADED_ARGS: [&str; 26] = [
    "disable-background-networking", "enable-features=NetworkService,NetworkServiceInProcess",
    "disable-background-timer-throttling", "disable-backgrounding-occluded-windows", "disable-breakpad",
    "disable-client-side-phishing-detection", "disable-component-extensions-with-background-pages", "disable-default-apps",
    "disable-dev-shm-usage", "disable-features=TranslateUI", "disable-hang-monitor", "disable-ipc-flooding-protection",
    "disable-popup-blocking", "disable-prompt-on-repost", "disable-renderer-backgrounding", "disable-sync",
    "force-color-profile=srgb", "metrics-recording-only", "no-first-run", "password-store=basic", "use-mock-keychain",
    "enable-blink-features=IdleDetection", "lang=en_US", "disable-infobars",
    "test-type", "noerrdialogs",
];

pub(super) fn create_profile(root: Option<&Path>) -> std::io::Result<TempDir> {
    let mut profile = tempfile::Builder::new();
    profile.prefix("omgui-chrome-");
    match root {
        Some(root) => {
            std::fs::create_dir_all(root)?;
            profile.tempdir_in(root)
        }
        None => profile.tempdir(),
    }
}

async fn set_viewport(page: &Page, width: u32, height: u32) -> Result<()> {
    page.execute(SetDeviceMetricsOverrideParams::new(i64::from(width), i64::from(height), 1.0, false)).await.map_err(cdp)?;
    Ok(())
}

const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Instance {
    handler: OwnedTask,
    browser: tokio::sync::Mutex<Browser>,
    _profile: TempDir,
}

pub(super) async fn launch(config: &BrowserConfig, display: Option<String>, app: bool) -> Result<Arc<Instance>> {
    let profile = create_profile(config.profile_root.as_deref())?;
    let mut builder = CdpConfig::builder()
        .chrome_executable(&config.executable)
        .user_data_dir(profile.path())
        .viewport(None)
        .window_size(TAB_SIZE.0, TAB_SIZE.1);
    if !config.sandbox {
        builder = builder.no_sandbox();
    }
    if app {
        builder = builder.args([
            "proxy-server=http://omgui-mcp-app.invalid:9", "proxy-bypass-list=<-loopback>",
            "host-resolver-rules=MAP * ~NOTFOUND", "disable-quic", "disable-extensions",
            "force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        ]);
    }
    if let Some(display) = display {
        builder = builder.with_head().disable_default_args().env("DISPLAY", display).args(HEADED_ARGS);
        builder = builder.args(["ozone-platform=x11", "kiosk", "window-position=0,0", "no-default-browser-check"]);
    }
    #[cfg(target_os = "linux")]
    let enrollment = omgui_workload::enroll(Owner::Job(if app { "MCP app browser".into() } else { "Browser surface".into() }))?;
    #[cfg(target_os = "linux")]
    if let Some(group) = &enrollment {
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let canonical = tokio::fs::canonicalize(&config.executable).await?;
        let executable = if canonical.ends_with("snap") { std::path::absolute(&config.executable)? } else { canonical };
        let launcher = profile.path().join("workload-launch");
        let desktop = std::process::id();
        let script = format!("#!/bin/sh\n[ \"$PPID\" = {desktop} ] || exit 1\nexec /proc/{desktop}/exe \"$@\"\n");
        omgui_fs::write_atomic(&launcher, script.as_bytes(), Some(0o700))?;
        builder = builder.chrome_executable(launcher)
            .env(CHROMIUM_BINARY, STANDARD.encode(executable.as_os_str().as_encoded_bytes()))
            .env(CHROMIUM_CGROUP, STANDARD.encode(group.cgroup_procs().as_os_str().as_encoded_bytes()));
    }
    let (browser, mut handler) = Browser::launch(builder.build().or_code(Errc::InvalidArgument)?).await.map_err(cdp)?;
    #[cfg(target_os = "linux")]
    drop(enrollment);
    let handler = tokio::spawn(async move {
        while let Some(event) = handler.next().await {
            if let Err(error) = event {
                tracing::debug!(%error, "chrome devtools connection");
            }
        }
    });
    Ok(Arc::new(Instance {
        handler: OwnedTask::new(handler),
        browser: tokio::sync::Mutex::new(browser),
        _profile: profile,
    }))
}

impl Instance {
    async fn new_page(&self) -> Result<Page> {
        self.browser.lock().await.new_page("about:blank").await.map_err(cdp)
    }

    pub(super) async fn shutdown(&self) {
        {
            let mut browser = self.browser.lock().await;
            let exited = match tokio::time::timeout(CLOSE_TIMEOUT, browser.close()).await {
                Ok(Ok(_)) => matches!(tokio::time::timeout(CLOSE_TIMEOUT, browser.wait()).await, Ok(Ok(_))),
                _ => false,
            };
            if !exited && let Some(Err(error)) = browser.kill().await {
                tracing::warn!(%error, "killing chrome");
            }
        }
        self.handler.abort();
    }

    pub(super) async fn open_screencast(self: &Arc<Self>, log: Arc<Mutex<InputLog>>) -> Result<(Page, Capture)> {
        let page = self.new_page().await?;
        let events = async {
            set_viewport(&page, TAB_SIZE.0, TAB_SIZE.1).await?;
            let events = page.event_listener::<EventScreencastFrame>().await.map_err(cdp)?;
            screencast::start(&page, TAB_SIZE.0, TAB_SIZE.1).await?;
            Ok::<_, Error>(events)
        }.await;
        if events.is_err() {
            let _ = page.clone().close().await;
        }
        let events = events?;
        let feed = Arc::new(FrameFeed::new(FRAME_BACKLOG));
        let pump = tokio::spawn(screencast::pump(page.clone(), events, feed.clone(), log));
        Ok((page, Capture::Screencast { _instance: self.clone(), feed, pump, size: Mutex::new(TAB_SIZE) }))
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn open_display_tab(config: &BrowserConfig, log: Arc<Mutex<InputLog>>) -> Result<(Page, Capture)> {
    let xvfb = config.xvfb.as_deref().expect("a dedicated browser needs a display");
    let (width, height) = TAB_SIZE;
    let display = VirtualDisplay::start(xvfb, width, height).await?;
    let socket = display.socket();
    let capture = tokio::task::spawn_blocking(move || {
        let capture = X11Capture::connect(&socket)?;
        if let Err(error) = capture.set_refresh_rate(240) {
            tracing::warn!(%error, "keeping Xvfb's default refresh rate");
        }
        Ok::<_, Error>(capture)
    }).await.map_err(omgui_task::join_error)??;
    let instance = launch(config, Some(display.display()), false).await?;
    let page = async {
        let page = instance.new_page().await?;
        set_viewport(&page, width, height).await?;
        Ok::<_, Error>(page)
    }.await;
    let page = match page {
        Ok(page) => page,
        Err(error) => {
            instance.shutdown().await;
            let _ = display.stop().await;
            return Err(error);
        }
    };
    let screen = capture.screen;
    let target = Arc::new(CaptureTarget::new(FrameFeed::new(FRAME_BACKLOG), TAB_SIZE));
    let thread = spawn_capture(capture, target.clone(), log, Duration::from_secs(1) / DISPLAY_FPS);
    let owner = Box::new(Mutex::new(Some((display, thread))));
    Ok((page, Capture::Display { instance, target, screen, owner }))
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn open_display_tab(_: &BrowserConfig, _: Arc<Mutex<InputLog>>) -> Result<(Page, Capture)> {
    omgui_util_api::error::fail(Errc::Unsupported, format!("virtual display: {VIRTUAL_DISPLAY_UNAVAILABLE}"))
}

#[cfg(target_os = "linux")]
type DisplayOwner = Mutex<Option<(VirtualDisplay, std::thread::JoinHandle<()>)>>;

pub(super) enum Capture {
    Screencast { _instance: Arc<Instance>, feed: Arc<FrameFeed>, pump: JoinHandle<()>, size: Mutex<(u32, u32)> },
    #[cfg(target_os = "linux")]
    Display { instance: Arc<Instance>, target: Arc<CaptureTarget>, screen: (u32, u32), owner: Box<DisplayOwner> },
}

impl Capture {
    pub(super) fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        match self {
            Self::Screencast { feed, .. } => {
                let receiver = feed.subscribe();
                feed.republish_keyframe();
                Ok(receiver)
            }
            #[cfg(target_os = "linux")]
            Self::Display { target, .. } => target.subscribe(),
        }
    }

    pub(super) fn request_keyframe(&self) -> Result<()> {
        match self {
            Self::Screencast { feed, .. } => feed.republish_keyframe(),
            #[cfg(target_os = "linux")]
            Self::Display { target, .. } => target.request_keyframe()?,
        }
        Ok(())
    }
}

impl Tab {
    pub(super) async fn close(&self) {
        if let Err(error) = self.shutdown(true).await {
            tracing::warn!(%error, uri = %self.uri(), "closing tab");
        }
    }

    pub(super) async fn shutdown(&self, close_page: bool) -> Result<()> {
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

    pub(super) fn size(&self) -> (u32, u32) {
        match &self.capture {
            Capture::Screencast { size, .. } => *size.locked(),
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.size(),
        }
    }

    pub(super) async fn resize(&self, width: u32, height: u32) -> Result<()> {
        match &self.capture {
            Capture::Screencast { size, .. } => {
                if (width, height) == *size.locked() { return Ok(()); }
                screencast::stop(&self.page).await?;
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

    pub(crate) fn stop_feed(&self) {
        match &self.capture {
            Capture::Screencast { pump, .. } => pump.abort(),
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.stop(),
        }
    }
}
