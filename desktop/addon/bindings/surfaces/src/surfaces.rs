use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use bytes::Bytes;
use napi::bindgen_prelude::Buffer;
use napi::{Error, Result};
use napi_derive::napi;
use omgui_account_api::McpServerSpec;
use omgui_base_api::surface::{Encoding, Input, InputEvent, Rect, SurfaceUri};
use omgui_surfaces::stream::{Frame, Surface};
use omgui_core_api::SurfaceMode;
use omgui_harness_api::{Capabilities, Feature};
use omgui_harness_runtime::SessionConfig;
use crate::host;
use omgui_surfaces::docker::{self, PendingInput};
use omgui_surfaces::docs::{Format, LinkTarget, PageSize, Paged, shared_pages};
use omgui_surfaces::pixels::{self, MAX_EDGE, RgbaImage};
use omgui_surfaces::{CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, Origin, SurfaceHub, normalize_url, visible_to};
use omgui_util_api::LockExt;
use serde::Serialize;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{OnceCell, watch};
use tokio::task::AbortHandle;
use tokio_util::task::AbortOnDropHandle;

use omgui_napi::Lease;
use omgui_napi::{Operation, blocking, invalid, invalid_if, validate_session_id};

#[cfg(not(test))]
mod preview;

const MAX_WAIT: Duration = Duration::from_secs(30);
const VIEWER_IDLE: Duration = Duration::from_secs(30);
const CONFIRM_WITHIN: Duration = Duration::from_secs(60);
const FILE_CHECK: Duration = Duration::from_secs(1);
const MAX_URI: usize = 512;
const MAX_URL: usize = 8_192;
const MAX_ADDRESS: usize = 255;
const MAX_PASSWORD: usize = 1_024;
const MAX_INPUT_JSON: usize = 16_384;
const MAX_KEY: usize = 64;
const MAX_NAME: usize = 512;
const MAX_TEXT: usize = 4_096;
const MAX_SCROLL: f32 = 100_000.0;
const MAX_PAGES: u32 = 100_000;
const MAX_LINKS: usize = 512;
const MAX_PAGE_PIXELS: f64 = 32.0 * 1024.0 * 1024.0;
const SCALE_RANGE: (f64, f64) = (0.05, 8.0);

type Stamp = (SystemTime, u64);
type Cache<T> = HashMap<SurfaceUri, (Weak<dyn Surface>, Arc<T>)>;

fn cached<T: ?Sized>(cache: &Cache<T>, opened: &Opened) -> Option<Arc<T>> {
    let (source, value) = cache.get(&opened.info.uri)?;
    source.ptr_eq(&Arc::downgrade(&opened.surface)).then(|| value.clone())
}

#[derive(Default)]
struct Workspace(OnceCell<Arc<Surfaces>>);

struct File {
    path: PathBuf,
    stamp: Option<Stamp>,
    version: u32,
    problem: Option<String>,
}

struct Surfaces {
    hub: Arc<SurfaceHub>,
    data_dir: PathBuf,
    endpoint: OnceCell<Option<McpEndpoint>>,
    docker_endpoint: OnceCell<McpEndpoint>,
    confirmations: Mutex<HashMap<SurfaceUri, Confirmation>>,
    peer_offers: Mutex<Vec<(SurfaceUri, String)>>,
    revision: watch::Sender<u64>,
    viewers: Mutex<Cache<Viewer>>,
    files: Mutex<HashMap<SurfaceUri, File>>,
    remote_pages: Mutex<Cache<dyn Paged>>,
    #[cfg(not(test))]
    snapshots: Mutex<HashMap<SurfaceUri, preview::SnapshotFile>>,
    #[cfg(not(test))]
    snapshot_open: tokio::sync::Mutex<()>,
    tasks: Mutex<[Option<AbortHandle>; 2]>,
    closed: AtomicBool,
}

struct Confirmation {
    ticket: String,
    deadline: Instant,
    opened: Opened,
    input: PendingInput,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    uri: SurfaceUri,
    name: String,
    server: String,
    mode: SurfaceMode,
    width: u32,
    height: u32,
    #[serde(flatten)]
    open: Option<OpenDetails>,
}

#[derive(Serialize)]
struct OpenDetails {
    shared: bool,
    version: u32,
    problem: Option<String>,
}

#[derive(Serialize)]
struct Browser {
    label: String,
    sandbox: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    revision: String,
    browser: Option<Browser>,
    capture: CaptureMode,
    virtual_display_unavailable: Option<String>,
    capture_pending: bool,
    open: Vec<Entry>,
    available: Vec<Entry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentView {
    version: u32,
    format: Format,
    pages: Vec<PageView>,
}

#[derive(Serialize)]
struct PageView {
    #[serde(flatten)]
    size: PageSize,
    links: Vec<LinkView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkView {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    page: Option<usize>,
    url: Option<String>,
}

fn session_arg(session: Option<&str>) -> Result<()> {
    session.map_or(Ok(()), validate_session_id)
}

fn session_uri(session: Option<&str>, uri: &str) -> Result<SurfaceUri> {
    session_arg(session)?;
    uri_arg(uri)
}

fn plain_text(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

fn uri_arg(uri: &str) -> Result<SurfaceUri> {
    invalid_if(uri.len() > MAX_URI || !plain_text(uri), "Invalid surface")?;
    uri.parse().map_err(|_| invalid("Invalid surface"))
}

fn web_url(url: &str) -> Result<String> {
    invalid_if(url.len() > MAX_URL || !plain_text(url), "Invalid page address")?;
    let url = normalize_url(url);
    if let Some((scheme, address)) = url.split_once("://")
        && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !address.trim().is_empty()
    {
        Ok(url)
    } else {
        Err(invalid("Only http and https pages open in a browser surface"))
    }
}

async fn poll<T: Clone>(counter: &watch::Sender<T>, wait_ms: Option<u32>, newer: impl Fn(&T) -> bool) -> Option<T> {
    let mut changes = counter.subscribe();
    if !newer(&changes.borrow_and_update()) {
        let wait = Duration::from_millis(u64::from(wait_ms.unwrap_or(0))).min(MAX_WAIT);
        if wait.is_zero() || tokio::time::timeout(wait, changes.wait_for(newer)).await.is_err() {
            return None;
        }
    }
    Some(counter.borrow().clone())
}

fn is_html(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ["html", "htm", "xhtml"].iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.to_string_lossy().replace('\\', "/").bytes() {
        match byte {
            b' ' | b'%' | b'#' | b'?' | b'"' | 0x00..=0x1F | 0x7F | 0x80.. => url.push_str(&format!("%{byte:02X}")),
            byte => url.push(byte as char),
        }
    }
    if !url[7..].starts_with('/') {
        url.insert(7, '/');
    }
    url
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn display_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect()
}

async fn surfaces(data_dir: String) -> Result<Arc<Surfaces>> {
    let lease = Lease::acquire(data_dir).await?;
    let surfaces = workspace_with(&lease).await?;
    drop(lease);
    surfaces.ensure_running()?;
    Ok(surfaces)
}

async fn workspace_with(lease: &Lease) -> Result<Arc<Surfaces>> {
    let workspace = lease.state().resource::<Workspace>();
    Ok(workspace.0.get_or_try_init(move || Surfaces::start(lease)).await?.clone())
}

pub fn shared_hub(lease: &Lease) -> impl Fn() -> Option<Arc<SurfaceHub>> + Send + Sync + 'static {
    let workspace = Arc::downgrade(&lease.state().resource::<Workspace>());
    move || Some(workspace.upgrade()?.0.get()?.hub.clone())
}

pub async fn contribute_config(
    capabilities: &Capabilities,
    lease: &Lease,
    harness: &str,
    session: &str,
    config: &mut SessionConfig,
) {
    if config.delegated_access.is_some()
        || !(capabilities.host_tools || capabilities.mcp_servers && harness != "opencode")
    {
        return;
    }
    let Ok(surfaces) = workspace_with(lease).await else { return };
    if capabilities.host_tools {
        config.host_tools.extend(surfaces.hub.tools());
    } else if !surfaces.closed.load(Ordering::Acquire) {
        config.mcp_servers.extend(surfaces.endpoint_specs(session).await);
    }
    if !config.sandbox_only && !config.app_plan && !surfaces.closed.load(Ordering::Acquire)
        && (capabilities.mcp_servers || capabilities.has(Feature::McpPluginDirs)) && harness != "opencode"
        && config.mcp_servers.iter().all(|server| server.name != docker::MCP_NAME)
        && let Some(endpoint) = surfaces.docker_endpoint(lease).await
    {
        config.mcp_servers.extend(endpoint.specs(Some(session)));
    }
}

pub async fn close_owned(lease: &Lease, session: &str) {
    let workspace = lease.state().resource::<Workspace>();
    let Some(surfaces) = workspace.0.get() else { return };
    surfaces.hub.retire_owner(session).await;
    for endpoint in surfaces.endpoint.get().and_then(Option::as_ref).into_iter().chain(surfaces.docker_endpoint.get()) {
        endpoint.forget(session);
    }
    for opened in surfaces.hub.open_surfaces().into_iter().filter(|o| o.owner.as_deref() == Some(session)) {
        let _ = surfaces.hub.close(&opened.info.uri).await;
    }
    surfaces.prune();
    surfaces.bump();
}

#[async_trait::async_trait]
impl omgui_napi::Resource for Workspace {
    fn order() -> omgui_napi::Shutdown { omgui_napi::Shutdown::Surfaces }

    async fn shutdown(&self) -> Result<()> {
        let Some(surfaces) = self.0.get() else { return Ok(()) };
        surfaces.closed.store(true, Ordering::Release);
        for task in surfaces.tasks.locked().iter().flatten() {
            task.abort();
        }
        surfaces.hub.close_admission().await;
        surfaces.viewers.locked().clear();
        surfaces.confirmations.locked().clear();
        for opened in surfaces.hub.open_surfaces() {
            let _ = surfaces.hub.close(&opened.info.uri).await;
        }
        Ok(())
    }
}

impl Surfaces {
    async fn start(lease: &Lease) -> Result<Arc<Self>> {
        let data_dir = lease.data_dir().to_owned();
        let dir = data_dir.clone();
        let config = blocking(move || {
            let mut config = HubConfig::discover(&dir.join("surfaces"));
            if (host().capture)(&dir) == CaptureMode::VirtualDisplay && config.virtual_display.is_ok() {
                config.capture = CaptureMode::VirtualDisplay;
            }
            Ok(config)
        }).await?;
        let surfaces = Self::new(SurfaceHub::new(config), data_dir);
        let mcp = (host().observe)(lease, surfaces.hub.clone(), surfaces.revision.clone()).await;
        let pump = tokio::spawn(pump(Arc::downgrade(&surfaces), surfaces.hub.events()));
        *surfaces.tasks.locked() = [Some(pump.abort_handle()), mcp];
        Ok(surfaces)
    }

    fn new(hub: Arc<SurfaceHub>, data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            hub,
            data_dir,
            endpoint: OnceCell::new(),
            docker_endpoint: OnceCell::new(),
            confirmations: Mutex::default(),
            peer_offers: Mutex::default(),
            revision: watch::Sender::default(),
            viewers: Mutex::default(),
            files: Mutex::default(),
            remote_pages: Mutex::default(),
            #[cfg(not(test))]
            snapshots: Mutex::default(),
            #[cfg(not(test))]
            snapshot_open: tokio::sync::Mutex::new(()),
            tasks: Mutex::default(),
            closed: AtomicBool::new(false),
        })
    }

    async fn endpoint_specs(&self, session: &str) -> Vec<McpServerSpec> {
        let endpoint = self.endpoint.get_or_init(|| async {
            (host().endpoint)(self.hub.clone()).await
                .inspect_err(|error| eprintln!("Could not start the surface MCP servers: {error}")).ok()
        }).await;
        endpoint.as_ref().map_or_else(Vec::new, |endpoint| endpoint.specs(Some(session)))
    }

    async fn docker_endpoint(&self, lease: &Lease) -> Option<&McpEndpoint> {
        self.docker_endpoint.get_or_try_init(|| async {
            (host().docker_endpoint)(lease, self.hub.clone()).await
                .inspect_err(|error| eprintln!("Could not start the Docker MCP server: {error}"))
                .ok().flatten().ok_or(())
        }).await.ok()
    }

    fn refresh_docker(&self, lease: &Lease) {
        let hub = self.hub.clone();
        tokio::spawn(async move { hub.refresh_docker().await });
        let next = (host().peer_docker_offers)(lease);
        let mut offers = self.peer_offers.locked();
        if *offers != next {
            *offers = next;
            self.bump();
        }
    }

    async fn show_agent_file(&self, path: PathBuf, owner: Option<String>) {
        if self.closed.load(Ordering::Acquire) || session_arg(owner.as_deref()).is_err() {
            return;
        }
        if let Err(error) = open_file_surface(self, owner.as_deref(), &path).await {
            eprintln!("Could not show {}: {error}", path.display());
        }
    }

    fn bump(&self) {
        self.revision.send_modify(|revision| *revision += 1);
    }

    fn ensure_running(&self) -> Result<()> {
        omgui_napi::fail_if(self.closed.load(Ordering::Acquire), "The desktop workspace has shut down")
    }

    fn prune(&self) {
        let open = self.hub.open_surfaces();
        let uris: std::collections::HashSet<_> = open.iter().map(|opened| &opened.info.uri).collect();
        let is_open = |uri: &SurfaceUri| uris.contains(uri);
        self.viewers.locked().retain(|uri, _| is_open(uri));
        self.files.locked().retain(|uri, _| is_open(uri));
        self.remote_pages.locked().retain(|uri, _| is_open(uri));
        self.confirmations.locked().retain(|uri, _| is_open(uri));
        #[cfg(not(test))]
        self.snapshots.locked().retain(|uri, _| is_open(uri));
    }
    fn visible(&self, uri: &SurfaceUri, session: Option<&str>) -> Result<Opened> {
        self.hub.opened(uri)
            .filter(|opened| visible_to(opened.owner.as_deref(), session))
            .ok_or_else(|| invalid(format!("No surface {uri} is open for this session")))
    }

    fn entry(&self, Listed { info, origin, open, owner }: Listed) -> Entry {
        let open = open.then(|| {
            let (version, problem) = self.files.locked().get(&info.uri)
                .map_or((0, None), |file| (file.version, file.problem.clone()));
            OpenDetails { shared: owner.is_none(), version, problem }
        });
        Entry {
            uri: info.uri,
            name: display_name(&info.name),
            server: origin.server().to_owned(),
            mode: info.mode,
            width: info.width,
            height: info.height,
            open,
        }
    }

    fn entry_json(&self, opened: &Opened) -> Result<String> {
        serde_json::to_string(&self.entry(opened.listed())).operation("Serialize surface")
    }

    fn opened_entry(&self, opened: &Opened, session: Option<&str>) -> Result<String> {
        omgui_napi::fail_if(!visible_to(opened.owner.as_deref(), session), "That surface is open for another session")?;
        self.entry_json(opened)
    }

    async fn snapshot(&self, revision: u64, session: Option<&str>) -> Result<String> {
        let hub = &self.hub;
        let capture_pending = hub.capture_pending().await;
        let (open, mut available): (Vec<_>, Vec<_>) = hub.visible(None, session).await
            .map(|item| self.entry(item))
            .partition(|entry| entry.open.is_some());
        available.extend(self.peer_offers.locked().iter().filter(|(uri, _)| hub.opened(uri).is_none()).map(|(uri, name)| Entry {
            uri: uri.clone(), name: display_name(name), server: docker::PEER_SERVER_NAME.to_owned(),
            mode: SurfaceMode::Pixel, width: 1, height: 1, open: None,
        }));
        let config = hub.config();
        serde_json::to_string(&Snapshot {
            revision: revision.to_string(),
            browser: config.browser.as_ref().map(|browser| Browser {
                label: omgui_surfaces::browser::browser_label(&browser.executable),
                sandbox: browser.sandbox,
            }),
            capture: hub.capture(),
            virtual_display_unavailable: config.virtual_display.as_ref().err().cloned(),
            capture_pending,
            open,
            available,
        }).operation("Serialize surfaces")
    }

    async fn check_files(&self) {
        let tracked: Vec<_> = self.files.locked().iter()
            .map(|(uri, file)| (uri.clone(), file.path.clone(), file.stamp))
            .collect();
        if tracked.is_empty() {
            return;
        }
        let Ok(stamps) = tokio::task::spawn_blocking(move || {
            tracked.into_iter().filter_map(|(uri, path, old)| {
                let now = stamp(&path)?;
                (old != Some(now)).then_some((uri, now))
            }).collect::<Vec<_>>()
        }).await else { return };
        for (uri, now) in stamps {
            let reloaded = self.hub.reload(&uri).await;
            if let Some(file) = self.files.locked().get_mut(&uri) {
                file.stamp = Some(now);
                match reloaded {
                    Ok(()) => (file.version, file.problem) = (file.version.wrapping_add(1), None),
                    Err(error) => file.problem = Some(format!("Reloading the changed file failed: {error}")),
                }
            }
            self.bump();
        }
    }

    fn expire_viewers(&self) {
        self.viewers.locked().retain(|_, (_, viewer)| viewer.polled.locked().elapsed() < VIEWER_IDLE);
    }

    fn viewer(&self, opened: &Opened) -> Result<Arc<Viewer>> {
        let uri = &opened.info.uri;
        let mut viewers = self.viewers.locked();
        if let Some(viewer) = cached(&viewers, opened) {
            viewer.touch();
            return Ok(viewer);
        }
        let frames = opened.surface.frames().operation("Follow the surface")?;
        let viewer = Arc::new(Viewer::new());
        let task = tokio::spawn(follow(Arc::downgrade(&viewer), Arc::clone(&opened.surface), frames));
        let _ = viewer.task.set(AbortOnDropHandle::new(task));
        viewers.insert(uri.clone(), (Arc::downgrade(&opened.surface), Arc::clone(&viewer)));
        Ok(viewer)
    }

    async fn paper(&self, opened: &Opened, expected: Option<u32>) -> Result<(u32, Arc<dyn Paged>)> {
        let uri = &opened.info.uri;
        let (version, pages) = match opened.origin {
            Origin::Document => {
                let (version, pages) = self.hub.document(uri).operation("Read the document")?.pages();
                (version, Some(pages))
            }
            _ => (0, cached(&self.remote_pages.locked(), opened)),
        };
        omgui_napi::fail_if(expected.is_some_and(|v| v != version), "The document changed on disk; it is reloading")?;
        if let Some(pages) = pages {
            return Ok((version, pages));
        }
        let document = opened.surface.document().await.operation("Read the document")?;
        let format = Format::from_mime(&document.mime)
            .ok_or_else(|| Error::from_reason(format!("{uri} is a {} document, which has no pages", document.mime)))?;
        let pages = blocking(move || shared_pages(format, &document.data).operation("Open the document")).await?;
        self.remote_pages.locked().insert(uri.clone(), (Arc::downgrade(&opened.surface), pages.clone()));
        Ok((version, pages))
    }
}

async fn resolve(data_dir: String, session: Option<String>, uri: &SurfaceUri, mode: SurfaceMode) -> Result<(Arc<Surfaces>, Opened)> {
    let surfaces = surfaces(data_dir).await?;
    let opened = surfaces.visible(uri, session.as_deref())?;
    match (opened.info.mode, mode) {
        (SurfaceMode::Document, SurfaceMode::Pixel) => Err(invalid(format!("{uri} is a document, it has no live picture"))),
        (SurfaceMode::Pixel, SurfaceMode::Document) => Err(invalid(format!("{uri} is a live surface, it has no pages"))),
        _ => Ok((surfaces, opened)),
    }
}

async fn pixel_viewer(data_dir: String, session: Option<String>, uri: &SurfaceUri) -> Result<(Opened, Arc<Viewer>)> {
    let (surfaces, opened) = resolve(data_dir, session, uri, SurfaceMode::Pixel).await?;
    let viewer = surfaces.viewer(&opened)?;
    Ok((opened, viewer))
}

async fn pump(surfaces: Weak<Surfaces>, mut events: broadcast::Receiver<HubEvent>) {
    let mut files = tokio::time::interval(FILE_CHECK);
    files.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(surfaces) = surfaces.upgrade() else { return };
                match event {
                    Ok(HubEvent::Closed { .. }) | Err(RecvError::Lagged(_)) => surfaces.prune(),
                    Ok(HubEvent::Show { path, owner }) => surfaces.show_agent_file(path, owner).await,
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                }
                surfaces.bump();
            }
            _ = files.tick() => {
                let Some(surfaces) = surfaces.upgrade() else { return };
                surfaces.confirmations.locked().retain(|_, pending| pending.deadline > Instant::now());
                surfaces.expire_viewers();
                surfaces.check_files().await;
            }
        }
    }
}

#[derive(Default)]
struct Picture {
    rgba: Option<Arc<RgbaImage>>,
    encoded: Option<Encoded>,
}

#[derive(Clone)]
struct Encoded {
    width: u32,
    height: u32,
    mime: &'static str,
    data: Bytes,
}

fn full_jpeg(frame: &Frame) -> bool {
    frame.encoding == Encoding::Jpeg
        && frame.region == (Rect { x: 0, y: 0, width: frame.width, height: frame.height })
}

impl Picture {
    fn apply(&mut self, frame: &Frame) -> omgui_util_api::error::Result<()> {
        use omgui_util_api::error::{Errc, fail};
        if !(1..=MAX_EDGE).contains(&frame.width) || !(1..=MAX_EDGE).contains(&frame.height) {
            return fail(Errc::InvalidArgument, format!("a {}x{} frame is too large to show", frame.width, frame.height));
        }
        if frame.encoding.is_video() {
            return fail(Errc::Unsupported, format!("the surface streams {:?} video, which this tile can't show", frame.encoding));
        }
        let (width, height) = (frame.width, frame.height);
        if full_jpeg(frame) {
            self.rgba = None;
            self.encoded = Some(Encoded { width, height, mime: "image/jpeg", data: frame.data.clone() });
            return Ok(());
        }
        if let Some(image) = &mut self.rgba && (image.width, image.height) == (width, height) {
            pixels::apply_still(&mut Arc::make_mut(image).data, width, height, frame)?;
        } else {
            let mut data = match &self.encoded {
                Some(previous) if previous.mime == "image/jpeg" && (previous.width, previous.height) == (width, height) =>
                    pixels::decode_jpeg(&previous.data)?.data,
                _ => Vec::new(),
            };
            let len = pixels::rgba_len(width, height).unwrap_or(usize::MAX);
            if data.len() != len { data = vec![0; len]; }
            pixels::apply_still(&mut data, width, height, frame)?;
            self.rgba = Some(Arc::new(RgbaImage { width, height, data }));
        }
        self.encoded = None;
        Ok(())
    }
}

static GENERATIONS: AtomicU64 = AtomicU64::new(0);

fn next_generation() -> u64 {
    GENERATIONS.fetch_add(1, Ordering::Relaxed) + 1
}

struct Viewer {
    task: OnceLock<AbortOnDropHandle<()>>,
    started: Instant,
    picture: Mutex<Picture>,
    generation: watch::Sender<(u64, Option<String>)>,
    polled: Mutex<Instant>,
    next_input: tokio::sync::Mutex<u64>,
}

impl Viewer {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            picture: Mutex::default(),
            generation: watch::Sender::new((next_generation(), None)),
            polled: Mutex::new(Instant::now()),
            next_input: tokio::sync::Mutex::new(1),
            task: OnceLock::new(),
        }
    }

    fn touch(&self) {
        *self.polled.locked() = Instant::now();
    }

    fn show(&self, frame: &Frame) {
        let problem = self.picture.locked().apply(frame).err().map(|error| error.to_string());
        self.generation.send_replace((next_generation(), problem));
    }

    fn encoded(&self) -> omgui_util_api::error::Result<Option<Encoded>> {
        let image = {
            let picture = self.picture.locked();
            if let Some(encoded) = &picture.encoded { return Ok(Some(encoded.clone())); }
            let Some(image) = &picture.rgba else { return Ok(None) };
            Arc::clone(image)
        };
        let (width, height) = (image.width, image.height);
        let encoded = Encoded { width, height, mime: "image/png", data: Bytes::from(image.frame_png()?) };
        let mut picture = self.picture.locked();
        if picture.rgba.as_ref().is_some_and(|current| Arc::ptr_eq(current, &image)) {
            picture.encoded = Some(encoded.clone());
        }
        Ok(Some(encoded))
    }
}

async fn follow(viewer: Weak<Viewer>, surface: Arc<dyn Surface>, mut frames: broadcast::Receiver<Arc<Frame>>) {
    let _ = surface.request_keyframe().await;
    loop {
        let received = frames.recv().await;
        let Some(viewer) = viewer.upgrade() else { return };
        match received {
            Ok(frame) => viewer.show(&frame),
            Err(RecvError::Lagged(_)) => {
                drop(viewer);
                let _ = surface.request_keyframe().await;
            }
            Err(RecvError::Closed) => {
                if surface.info().uri.server() == docker::PEER_SERVER_NAME {
                    *viewer.picture.locked() = Picture::default();
                }
                viewer.generation.send_replace((next_generation(), Some("The surface closed".into())));
                return;
            }
        }
    }
}

fn parse_input(json: &str) -> Result<Input> {
    let bad = || invalid("Invalid surface input");
    if json.len() > MAX_INPUT_JSON {
        return Err(bad());
    }
    let input: Input = serde_json::from_str(json).map_err(|_| bad())?;
    let coordinate = 0.0..=MAX_EDGE as f32;
    let key = |s: &str| s.len() <= MAX_KEY && plain_text(s);
    let valid = match &input {
        Input::MouseMove { x, y } | Input::MouseButton { x, y, .. } => coordinate.contains(x) && coordinate.contains(y),
        Input::Scroll { x, y, dx, dy, .. } => coordinate.contains(x) && coordinate.contains(y)
            && dx.abs() <= MAX_SCROLL && dy.abs() <= MAX_SCROLL,
        Input::Key { key: name, code, .. } => !name.is_empty() && key(name) && key(code),
        Input::Text { text } => !text.is_empty() && text.len() <= MAX_TEXT && plain_text(text),
        Input::Resize { width, height } => (1..=MAX_EDGE).contains(width) && (1..=MAX_EDGE).contains(height),
    };
    valid.then_some(input).ok_or_else(bad)
}

fn page_scale(width: f32, height: f32, scale: f64) -> Result<f32> {
    invalid_if(!scale.is_finite() || !(SCALE_RANGE.0..=SCALE_RANGE.1).contains(&scale),
        "Invalid page scale")?;
    let (width, height) = (f64::from(width.max(1.0)), f64::from(height.max(1.0)));
    let edge = f64::from(MAX_EDGE);
    let fit = (edge / width).min(edge / height).min((MAX_PAGE_PIXELS / (width * height)).sqrt());
    Ok(scale.min(fit) as f32)
}

#[napi]
pub(crate) async fn surfaces_snapshot(
    data_dir: String,
    session: Option<String>,
    known: Option<String>,
    wait_ms: Option<u32>,
) -> Result<Option<String>> {
    session_arg(session.as_deref())?;
    let lease = Lease::acquire(data_dir).await?;
    let surfaces = workspace_with(&lease).await?;
    surfaces.ensure_running()?;
    surfaces.refresh_docker(&lease);
    drop(lease);
    let newer = |n: &u64| known.as_deref() != Some(n.to_string().as_str());
    let Some(current) = poll(&surfaces.revision, wait_ms, newer).await else { return Ok(None) };
    surfaces.snapshot(current, session.as_deref()).await.map(Some)
}

#[napi]
pub(crate) async fn surfaces_open_url(data_dir: String, session: Option<String>, url: String) -> Result<String> {
    session_arg(session.as_deref())?;
    let url = web_url(&url)?;
    let surfaces = surfaces(data_dir).await?;
    let opened = surfaces.hub.open_browser(&url, session.clone()).await.operation("Open the page")?;
    surfaces.opened_entry(&opened, session.as_deref())
}

#[napi]
pub(crate) async fn surfaces_open_file(data_dir: String, session: Option<String>, path: String) -> Result<String> {
    session_arg(session.as_deref())?;
    let path = PathBuf::from(path);
    invalid_if(!path.is_absolute(), "Choose the file to open")?;
    let surfaces = surfaces(data_dir).await?;
    open_file_surface(&surfaces, session.as_deref(), &path).await
}

async fn open_file_surface(surfaces: &Surfaces, session: Option<&str>, path: &Path) -> Result<String> {
    if !path.is_absolute() || !path.is_file() {
        return Err(invalid(format!("{} isn't an absolute path to a file", path.display())));
    }
    let html = is_html(path);
    omgui_napi::fail_if(html && surfaces.hub.config().browser.is_none(),
        "HTML pages open in the browser, and no Chrome or Chromium is installed")?;
    if !html && Format::from_path(path).is_none() {
        return Err(invalid(format!("{} isn't a PDF, Office, image or HTML file", path.display())));
    }
    let showing = surfaces.files.locked().iter().find(|(_, file)| file.path == path).map(|(uri, _)| uri.clone());
    if let Some(opened) = showing.and_then(|uri| surfaces.visible(&uri, session).ok()) {
        return surfaces.entry_json(&opened);
    }
    let opened = if html {
        surfaces.hub.open_browser(&file_url(path), session.map(str::to_owned)).await
    } else {
        surfaces.hub.open_document(path, session.map(str::to_owned)).await
    }.operation("Open the file")?;
    let entry = surfaces.opened_entry(&opened, session)?;
    let path = path.to_owned();
    let file = blocking(move || Ok(File { stamp: stamp(&path), path, version: 0, problem: None })).await?;
    surfaces.files.locked().insert(opened.info.uri, file);
    surfaces.bump();
    Ok(entry)
}

#[napi]
pub(crate) async fn surfaces_connect(
    data_dir: String,
    session: Option<String>,
    address: String,
    password: Option<String>,
) -> Result<String> {
    session_arg(session.as_deref())?;
    let address = address.trim().to_owned();
    invalid_if(address.is_empty() || address.len() > MAX_ADDRESS || address.chars().any(|c| c.is_control() || c.is_whitespace()),
        "Enter the VNC server as host:port")?;
    invalid_if(password.as_ref().is_some_and(|password| password.len() > MAX_PASSWORD || password.contains('\0')),
        "Invalid VNC password")?;
    let password = password.filter(|password| !password.is_empty());
    let surfaces = surfaces(data_dir).await?;
    let opened = surfaces.hub.open_vm(&address, password, session.clone()).await
        .operation(&format!("Connect to {address}"))?;
    surfaces.opened_entry(&opened, session.as_deref())
}

#[napi]
pub(crate) async fn surfaces_open_available(data_dir: String, session: Option<String>, uri: String) -> Result<String> {
    let uri = session_uri(session.as_deref(), &uri)?;
    let lease = Lease::acquire(data_dir).await?;
    let surfaces = workspace_with(&lease).await?;
    surfaces.ensure_running()?;
    let peer = uri.server() == docker::PEER_SERVER_NAME;
    if surfaces.hub.opened(&uri).is_some() {
        let opened = surfaces.visible(&uri, session.as_deref())?;
        if !peer || opened.surface.frames().is_ok() {
            return surfaces.entry_json(&opened);
        }
        let _ = surfaces.hub.close(&uri).await;
        surfaces.prune();
    }
    let opened = if peer {
        let view = (host().open_peer_docker)(&lease, uri).await.operation("Open the shared Docker view")?;
        surfaces.hub.open_peer_docker(view, session.clone())
    } else {
        surfaces.hub.open(&uri, session.clone()).await
    }.operation("Open the surface")?;
    surfaces.opened_entry(&opened, session.as_deref())
}

#[napi]
pub(crate) async fn surfaces_close(data_dir: String, session: Option<String>, uri: String) -> Result<()> {
    let uri = session_uri(session.as_deref(), &uri)?;
    let surfaces = surfaces(data_dir).await?;
    surfaces.visible(&uri, session.as_deref())?;
    surfaces.hub.close(&uri).await.operation("Close the surface")?;
    surfaces.prune();
    Ok(())
}

#[napi]
pub(crate) async fn surfaces_set_capture(data_dir: String, capture: String) -> Result<()> {
    let mode: CaptureMode = serde_json::from_value(serde_json::Value::String(capture))
        .map_err(|_| invalid("Invalid browser capture"))?;
    let surfaces = surfaces(data_dir).await?;
    if surfaces.hub.capture() == mode {
        return Ok(());
    }
    surfaces.hub.set_capture(mode).operation("Change the browser capture")?;
    surfaces.bump();
    let dir = surfaces.data_dir.clone();
    blocking(move || (host().save_capture)(&dir, mode)).await
}

#[napi(object)]
pub struct SurfaceFrame {
    pub generation: i64,
    pub width: u32,
    pub height: u32,
    pub mime: String,
    pub data: Option<Buffer>,
    pub problem: Option<String>,
}

#[napi]
pub(crate) async fn surfaces_frame(
    data_dir: String,
    session: Option<String>,
    uri: String,
    known: Option<i64>,
    wait_ms: Option<u32>,
) -> Result<Option<SurfaceFrame>> {
    let uri = session_uri(session.as_deref(), &uri)?;
    let (_opened, viewer) = pixel_viewer(data_dir, session, &uri).await?;
    let generation = |n| i64::try_from(n).unwrap_or(i64::MAX);
    let Some((current, problem)) = poll(&viewer.generation, wait_ms, |(n, _)| known.is_none_or(|k| generation(*n) > k)).await else {
        return Ok(None);
    };
    let reader = Arc::clone(&viewer);
    let encoded = blocking(move || reader.encoded().operation("Show the surface")).await?;
    viewer.touch();
    let (width, height, mime, data) = match encoded {
        Some(frame) => (frame.width, frame.height, frame.mime, Some(Vec::from(frame.data).into())),
        None => (0, 0, "", None),
    };
    Ok(Some(SurfaceFrame { generation: generation(current), width, height, mime: mime.to_owned(), data, problem }))
}

#[napi]
pub(crate) async fn surfaces_release(data_dir: String, session: Option<String>, uri: String) -> Result<()> {
    let uri = session_uri(session.as_deref(), &uri)?;
    let surfaces = surfaces(data_dir).await?;
    surfaces.visible(&uri, session.as_deref())?;
    surfaces.viewers.locked().remove(&uri);
    Ok(())
}

#[napi(object)]
pub struct SurfaceConfirmation {
    pub ticket: String,
    pub title: String,
    pub detail: String,
}

#[napi]
pub(crate) async fn surfaces_input(data_dir: String, session: Option<String>, uri: String, input: String) -> Result<Option<SurfaceConfirmation>> {
    let uri = session_uri(session.as_deref(), &uri)?;
    let input = parse_input(&input)?;
    let (surfaces, opened) = resolve(data_dir, session, &uri, SurfaceMode::Pixel).await?;
    let viewer = surfaces.viewer(&opened)?;
    let mut next = viewer.next_input.lock().await;
    let sent_us = u64::try_from(viewer.started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let event = InputEvent { seq: *next, sent_us, input };
    *next += 1;
    let Some(input) = opened.prepare_input(event, false).await.operation("Send input to the surface")? else { return Ok(None) };
    let mut confirmations = surfaces.confirmations.locked();
    let now = Instant::now();
    invalid_if(confirmations.get(&uri).is_some_and(|pending| pending.deadline > now), "This Docker surface is already awaiting confirmation")?;
    let ticket = (host().ticket)();
    let shown = SurfaceConfirmation { ticket: ticket.clone(), title: input.title().to_owned(), detail: input.detail().to_owned() };
    confirmations.insert(uri, Confirmation { ticket, deadline: now + CONFIRM_WITHIN, opened, input });
    Ok(Some(shown))
}

#[napi]
pub(crate) async fn surfaces_finish_input(data_dir: String, ticket: String, allowed: bool) -> Result<()> {
    let surfaces = surfaces(data_dir).await?;
    let pending = {
        let mut confirmations = surfaces.confirmations.locked();
        let uri = confirmations.iter().find(|(_, pending)| pending.ticket == ticket).map(|(uri, _)| uri.clone());
        uri.and_then(|uri| confirmations.remove(&uri))
    };
    if !allowed { return Ok(()); }
    let pending = pending.ok_or_else(|| invalid("That Docker confirmation is no longer waiting"))?;
    invalid_if(pending.deadline <= Instant::now(), "That Docker confirmation expired")?;
    let current = surfaces.hub.opened(&pending.opened.info.uri);
    invalid_if(current.is_none_or(|opened| !Arc::ptr_eq(&opened.surface, &pending.opened.surface)), "That Docker surface was closed")?;
    pending.opened.apply_approved_input(pending.input).await.operation("Apply the Docker operation")
}

#[napi]
pub(crate) async fn surfaces_document(data_dir: String, session: Option<String>, uri: String) -> Result<String> {
    let uri = session_uri(session.as_deref(), &uri)?;
    let (surfaces, opened) = resolve(data_dir, session, &uri, SurfaceMode::Document).await?;
    let (version, document) = surfaces.paper(&opened, None).await?;
    let format = opened.surface.info().mime.as_deref().and_then(Format::from_mime);
    blocking(move || {
        let pages = (0..document.page_count()).map(|index| {
            let size = document.page_size(index).operation("Read the page size")?;
            let links = document.links(index).into_iter().take(MAX_LINKS).map(|link| {
                let (page, url) = match link.target {
                    LinkTarget::Page(page) => (Some(page), None),
                    LinkTarget::Url(url) if plain_text(&url) && url.len() <= MAX_URL => (None, Some(url)),
                    LinkTarget::Url(_) => (None, None),
                };
                LinkView { x: link.x, y: link.y, width: link.width, height: link.height, page, url }
            }).collect();
            Ok(PageView { size, links })
        }).collect::<Result<_>>()?;
        let format = format.ok_or_else(|| Error::from_reason("The document has no known format"))?;
        serde_json::to_string(&DocumentView { version, format, pages })
            .operation("Serialize document")
    }).await
}

#[napi]
pub(crate) async fn surfaces_page(
    data_dir: String,
    session: Option<String>,
    uri: String,
    version: u32,
    page: u32,
    scale: f64,
) -> Result<Buffer> {
    let uri = session_uri(session.as_deref(), &uri)?;
    invalid_if(page >= MAX_PAGES, "Invalid page")?;
    let (surfaces, opened) = resolve(data_dir, session, &uri, SurfaceMode::Document).await?;
    let (_, document) = surfaces.paper(&opened, Some(version)).await?;
    let fonts = surfaces.hub.config().fonts.clone();
    drop(surfaces);
    let png = blocking(move || {
        let index = page as usize;
        invalid_if(index >= document.page_count(), "Invalid page")?;
        let size = document.page_size(index).operation("Read the page size")?;
        let scale = page_scale(size.width, size.height, scale)?;
        let picture = document.render_page(index, scale, &fonts).operation("Render the page")?;
        picture.to_png().operation("Encode the page")
    }).await?;
    Ok(png.into())
}

#[napi]
pub(crate) async fn surfaces_link_url(
    data_dir: String,
    session: Option<String>,
    uri: String,
    version: u32,
    page: u32,
    link: u32,
) -> Result<Option<String>> {
    let uri = session_uri(session.as_deref(), &uri)?;
    let (surfaces, opened) = resolve(data_dir, session, &uri, SurfaceMode::Document).await?;
    let (_, document) = surfaces.paper(&opened, Some(version)).await?;
    blocking(move || {
        let index = page as usize;
        invalid_if(index >= document.page_count(), "Invalid page")?;
        Ok(document.links(index).into_iter().nth(link as usize).and_then(|link| match link.target {
            LinkTarget::Url(url) => Some(url),
            LinkTarget::Page(_) => None,
        }))
    }).await
}

#[cfg(test)]
mod tests;
