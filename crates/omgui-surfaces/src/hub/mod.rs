mod browser_backend;
pub mod dom;
mod endpoint;
mod mcp_surface;
mod tools;
#[cfg(test)]
mod tests;

pub use endpoint::{McpEndpoint, SERVER_PREFIX};

use mcp_surface::McpSurface;
use crate::browser::{BrowserConfig, BrowserServer};
use crate::docs::{DocSurface, DocsServer, Fonts};
use crate::not_found;
use crate::vnc::RfbServer;
use crate::stream::Surface;
use omgui_base_api::surface::{SurfaceInfo, SurfaceUri};
use omgui_tools_api::ToolSpec;
use omgui_tools_api::mcp::McpClient;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};

#[derive(Clone, Debug)]
pub struct HubConfig {
    pub browser: Option<BrowserConfig>,
    pub fonts: Fonts,
    pub screenshot_dir: PathBuf,
    pub capture: CaptureMode,
    pub virtual_display: Result<VirtualDisplaySetup, String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureMode {
    #[default]
    Screencast,
    VirtualDisplay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDisplaySetup {
    pub xvfb: PathBuf,
    pub chrome: PathBuf,
}

impl VirtualDisplaySetup {
    pub fn find(path_var: Option<&std::ffi::OsStr>, home: Option<&Path>) -> Result<Self, String> {
        if !crate::browser::platform::VIRTUAL_DISPLAY_SUPPORTED {
            return Err(crate::browser::VIRTUAL_DISPLAY_UNAVAILABLE.to_owned());
        }
        let xvfb = crate::browser::find_xvfb(path_var).ok_or("Xvfb isn't installed (install the xvfb package)")?;
        let chrome = crate::browser::find_chrome(path_var, home, true)
            .ok_or("no Chrome or Chromium that runs headed (the headless shell can't)")?;
        Ok(Self { xvfb, chrome })
    }
}

impl HubConfig {
    pub fn discover(state_dir: &Path) -> Self {
        let browser = BrowserConfig::discover().map(|mut config| {
            config.profile_root = Some(state_dir.join("browser"));
            config.sandbox = crate::browser::platform::user_namespaces();
            config
        });
        let path = std::env::var_os("PATH");
        Self {
            browser,
            fonts: Fonts::system(),
            screenshot_dir: state_dir.join("screenshots"),
            capture: CaptureMode::Screencast,
            virtual_display: VirtualDisplaySetup::find(path.as_deref(), omgui_exec::paths::home().as_deref()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    Browser,
    Document,
    Vm,
    Mcp(String),
}

impl Origin {
    pub fn server(&self) -> &str {
        match self {
            Origin::Browser => crate::browser::SERVER_NAME,
            Origin::Document => crate::docs::SERVER_NAME,
            Origin::Vm => crate::vnc::SERVER_NAME,
            Origin::Mcp(server) => server,
        }
    }
}

#[derive(Clone)]
pub struct Opened {
    pub info: SurfaceInfo,
    pub origin: Origin,
    pub surface: Arc<dyn Surface>,
    pub owner: Option<String>,
}

impl Opened {
    pub fn new(surface: Arc<dyn Surface>, origin: Origin, owner: Option<String>) -> Self {
        Self { info: surface.info(), origin, surface, owner }
    }

    fn check_owner(&self, owner: Option<&str>) -> Result<()> {
        if !visible_to(self.owner.as_deref(), owner) {
            return Err(omgui_util_api::error::err(Errc::Rejected, format!("{} belongs to another session", self.info.uri)));
        }
        Ok(())
    }
}

pub fn visible_to(owner: Option<&str>, session: Option<&str>) -> bool {
    owner.is_none() || owner == session
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opened")
            .field("info", &self.info)
            .field("origin", &self.origin)
            .field("owner", &self.owner)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub info: SurfaceInfo,
    pub origin: Origin,
    pub open: bool,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubEvent {
    Opened { info: SurfaceInfo, origin: Origin, owner: Option<String> },
    Closed { uri: SurfaceUri },
    Declared,
    Show { path: PathBuf, owner: Option<String> },
}

#[derive(Default)]
struct Admission {
    closed: bool,
    retired: HashSet<String>,
    pending: HashMap<Option<String>, usize>,
}

struct Admit<'a> {
    hub: &'a SurfaceHub,
    owner: Option<String>,
}

impl Drop for Admit<'_> {
    fn drop(&mut self) {
        let mut admission = self.hub.admission.locked();
        let count = admission.pending.get_mut(&self.owner).expect("admitted open");
        *count -= 1;
        if *count == 0 { admission.pending.remove(&self.owner); }
        drop(admission);
        self.hub.admission_changed.notify_waiters();
    }
}

pub struct SurfaceHub {
    config: HubConfig,
    tool_input_seq: AtomicU64,
    capture: Mutex<CaptureMode>,
    browser: AsyncMutex<Option<Arc<BrowserServer>>>,
    docs: DocsServer,
    vnc: RfbServer,
    mcp: Mutex<Option<Arc<dyn McpClient>>>,
    declared: Mutex<BTreeMap<String, Vec<SurfaceInfo>>>,
    open: Mutex<Vec<Opened>>,
    admission: Mutex<Admission>,
    admission_changed: Notify,
    vm_slots: Mutex<HashMap<String, Weak<AsyncMutex<()>>>>,
    events: broadcast::Sender<HubEvent>,
}

impl SurfaceHub {
    pub fn new(config: HubConfig) -> Arc<Self> {
        Arc::new(Self {
            tool_input_seq: AtomicU64::new(0),
            capture: Mutex::new(config.capture),
            browser: AsyncMutex::default(),
            docs: DocsServer::new(config.fonts.clone()),
            vnc: RfbServer::default(),
            mcp: Mutex::default(),
            declared: Mutex::default(),
            open: Mutex::new(Vec::new()),
            admission: Mutex::default(),
            admission_changed: Notify::new(),
            vm_slots: Mutex::default(),
            events: broadcast::channel(64).0,
            config,
        })
    }

    pub fn config(&self) -> &HubConfig {
        &self.config
    }

    pub fn events(&self) -> broadcast::Receiver<HubEvent> {
        self.events.subscribe()
    }

    fn emit(&self, event: HubEvent) {
        let _ = self.events.send(event);
    }

    fn admit(&self, owner: Option<&str>) -> Result<Admit<'_>> {
        let mut admission = self.admission.locked();
        Errc::Closed.reject_if(admission.closed, "the surface hub is closed")?;
        if let Some(owner) = owner
            && admission.retired.contains(owner)
        {
            return Err(omgui_util_api::error::err(Errc::Rejected, format!("session {owner} has no surfaces to open")));
        }
        *admission.pending.entry(owner.map(str::to_owned)).or_default() += 1;
        Ok(Admit { hub: self, owner: owner.map(str::to_owned) })
    }

    async fn wait_until(&self, done: impl Fn(&Admission) -> bool) {
        loop {
            let changed = self.admission_changed.notified();
            if done(&self.admission.locked()) { return; }
            changed.await;
        }
    }

    pub async fn retire_owner(&self, owner: &str) {
        self.admission.locked().retired.insert(owner.to_owned());
        self.admission_changed.notify_waiters();
        let owner = Some(owner.to_owned());
        self.wait_until(|admission| !admission.pending.contains_key(&owner)).await;
    }

    pub async fn close_admission(&self) {
        self.admission.locked().closed = true;
        self.admission_changed.notify_waiters();
        self.wait_until(|admission| admission.pending.is_empty()).await;
    }

    fn vm_slot(&self, address: &str) -> Arc<AsyncMutex<()>> {
        let mut slots = self.vm_slots.locked();
        slots.retain(|_, slot| slot.strong_count() > 0);
        if let Some(slot) = slots.get(address).and_then(Weak::upgrade) {
            return slot;
        }
        let slot = Arc::new(AsyncMutex::new(()));
        slots.insert(address.to_owned(), Arc::downgrade(&slot));
        slot
    }

    pub fn tools(self: &Arc<Self>) -> Vec<ToolSpec> {
        tools::scoped(self, None)
    }

    pub async fn open_browser(&self, url: &str, owner: Option<String>) -> Result<Opened> {
        let _admitted = self.admit(owner.as_deref())?;
        let tab = self.browser().await?.open_tab(&normalize_url(url)).await?;
        Ok(self.register(Opened::new(tab, Origin::Browser, owner)))
    }

    pub async fn open_document(&self, path: &Path, owner: Option<String>) -> Result<Opened> {
        let _admitted = self.admit(owner.as_deref())?;
        let document = self.docs.open_file(path).await?;
        Ok(self.register(Opened::new(Arc::new(document), Origin::Document, owner)))
    }

    pub async fn open_document_bytes(&self, name: &str, bytes: Vec<u8>, owner: Option<String>) -> Result<Opened> {
        let _admitted = self.admit(owner.as_deref())?;
        let document = self.docs.open_bytes(name, bytes).await?;
        Ok(self.register(Opened::new(Arc::new(document), Origin::Document, owner)))
    }

    pub async fn reload(&self, uri: &SurfaceUri) -> Result<()> {
        let origin = self.open.locked().iter().find(|o| &o.info.uri == uri).map(|o| o.origin.clone());
        match origin {
            Some(Origin::Browser) => self.tab(uri).await?.reload().await,
            Some(Origin::Document) => self.document(uri)?.reload().await,
            None if matches!(uri.server(), crate::browser::SERVER_NAME | crate::docs::SERVER_NAME) => Err(not_found(uri)),
            _ => Ok(()),
        }
    }

    pub fn vm_uri(&self, address: &str) -> Result<SurfaceUri> {
        self.vnc.uri(address)
    }

    pub async fn open_vm(&self, address: &str, password: Option<String>, owner: Option<String>) -> Result<Opened> {
        let uri = self.vnc.uri(address)?;
        let slot = self.vm_slot(uri.name());
        let _handshake = slot.lock_owned().await;
        let _admitted = self.admit(owner.as_deref())?;
        if let Some(existing) = self.opened(&uri) {
            existing.check_owner(owner.as_deref())?;
            return Ok(existing);
        }
        let uri = self.vnc.add(address, password)?;
        self.open(&uri, owner).await
    }

    pub async fn open(&self, uri: &SurfaceUri, owner: Option<String>) -> Result<Opened> {
        let _admitted = self.admit(owner.as_deref())?;
        if let Some(opened) = self.opened(uri) { return Ok(opened); }
        if let Some(vm) = self.vnc.open_registered(uri).await? {
            return Ok(self.register(Opened::new(vm, Origin::Vm, owner)));
        }
        let (server, info) = self.declared.locked().iter().find_map(|(server, infos)| {
            infos.iter().find(|info| &info.uri == uri).map(|info| (server.clone(), info.clone()))
        }).ok_or_else(|| not_found(uri))?;
        let manager = self.mcp.locked().clone().ok_or_else(|| omgui_util_api::error::err(Errc::Closed, "the MCP servers aren't connected"))?;
        let surface = Arc::new(McpSurface::new(manager, server.clone(), info));
        Ok(self.register(Opened::new(surface, Origin::Mcp(server), owner)))
    }

    pub async fn page_source(&self, uri: &SurfaceUri) -> Result<String> {
        let opened = self.opened(uri).ok_or_else(|| not_found(uri))?;
        if opened.origin != Origin::Browser {
            return Err(omgui_util_api::error::err(Errc::Unsupported, format!("{uri} is not a browser surface, it has no page source")));
        }
        self.tab(uri).await?.page_source().await
    }

    pub fn document(&self, uri: &SurfaceUri) -> Result<DocSurface> {
        self.docs.surface(uri)
    }

    fn register(&self, opened: Opened) -> Opened {
        {
            let mut open = self.open.locked();
            if let Some(existing) = open.iter().find(|o| o.info.uri == opened.info.uri) {
                return existing.clone();
            }
            open.push(opened.clone());
        }
        self.emit(HubEvent::Opened { info: opened.info.clone(), origin: opened.origin.clone(), owner: opened.owner.clone() });
        opened
    }

    pub fn opened(&self, uri: &SurfaceUri) -> Option<Opened> {
        self.open.locked().iter().find(|o| &o.info.uri == uri).cloned()
    }

    pub fn open_surfaces(&self) -> Vec<Opened> {
        self.open.locked().clone()
    }

    pub async fn close(&self, uri: &SurfaceUri) -> Result<()> {
        let opened = {
            let mut open = self.open.locked();
            let index = open.iter().position(|o| &o.info.uri == uri).ok_or_else(|| not_found(uri))?;
            open.remove(index)
        };
        match opened.origin {
            Origin::Browser => {
                let server = self.browser.lock().await.clone();
                if let Some(server) = server { server.close_tab(uri).await?; }
            }
            Origin::Document => self.docs.close(uri),
            Origin::Vm | Origin::Mcp(_) => {}
        }
        self.emit(HubEvent::Closed { uri: uri.clone() });
        Ok(())
    }

    pub async fn list(&self) -> Vec<Listed> {
        let open = self.open_surfaces();
        let mut listed: Vec<Listed> = open
            .iter()
            .map(|o| Listed { info: o.surface.info(), origin: o.origin.clone(), open: true, owner: o.owner.clone() })
            .collect();
        listed.extend(self.vnc.list().into_iter().map(|info| Listed { info, origin: Origin::Vm, open: false, owner: None }));
        for (server, infos) in self.declared.locked().iter() {
            listed.extend(infos.iter().map(|info| Listed {
                info: info.clone(), origin: Origin::Mcp(server.clone()), open: false, owner: None,
            }));
        }
        if listed.len() > open.len() {
            let registered: HashSet<_> = open.iter().map(|o| &o.info.uri).collect();
            listed.retain(|item| item.open || !registered.contains(&item.info.uri));
        }
        listed
    }

    pub async fn refresh_declared(&self, manager: &(impl McpClient + Clone + 'static)) -> Vec<(String, String)> {
        let manager: Arc<dyn McpClient> = Arc::new(manager.clone());
        *self.mcp.locked() = Some(manager.clone());
        let mut declared = BTreeMap::new();
        let mut failed = Vec::new();
        for name in manager.running_servers() {
            match manager.declared(&name).await {
                Ok(infos) if !infos.is_empty() => { declared.insert(name, infos); }
                Ok(_) => {}
                Err(error) => failed.push((name, error.to_string())),
            }
        }
        *self.declared.locked() = declared;
        self.emit(HubEvent::Declared);
        failed
    }
}

pub fn normalize_url(url: &str) -> String {
    let url = url.trim();
    let has_scheme = url.contains("://") || ["about:", "data:", "file:", "chrome:"].iter().any(|s| url.starts_with(s));
    if has_scheme || url.is_empty() {
        url.to_owned()
    } else if url.starts_with("localhost") || url.starts_with("127.") {
        format!("http://{url}")
    } else {
        format!("https://{url}")
    }
}
