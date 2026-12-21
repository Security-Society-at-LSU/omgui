use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use omgui_harness_api::workspace::AppEvent;
use omgui_remote::host_prompts;
use omgui_remote::{Prompt, PromptView};
use napi::{Error, Result, Status as NapiStatus};
use napi_derive::napi;
use omgui_account_api::{McpServerSpec, McpTransport};
use omgui_tools_api::{CallCtx, ToolSpec};
use omgui_plugins::{self as harness, Action as PluginAction, ActionKind, Capability, ComponentKind, Details, Installed, Listing, Plugin, Preview};
use omgui_mcp::import::{self, Found, Outcome as ImportOutcome};
use omgui_mcp::{HttpHost, Manager, Options, Registry, ServerSpec, Status, ToolServer};
use omgui_sandbox::{Availability, ProviderStatus, SandboxKind};
use omgui_settings::app::{Config, ConfigStore};
use omgui_settings_api::ProjectTools;
use omgui_settings_api::RemoteHost;
use omgui_trust::{Action as Right, IssuedRecord, NodeIdentity, Resource, load_app_identity};
use omgui_util_api::LockExt;
use omgui_util_api::text::first_line;
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

use crate::runtime::Lease;
use omgui_napi::{blocking, operation_error};
use crate::tool_actions::Tools;

const ROW_CHARS: usize = 160;
const AUDIT_ROWS: usize = 200;
const SURFACE_TOOL: &str = "surface_";
const OMP: &str = "omp";
const AGY: &str = "antigravity";
const OPENCODE: &str = "opencode";
const PLUGIN_HARNESSES: [&str; 5] = ["codex", "claude", OMP, AGY, OPENCODE];
const MAX_REQUEST: usize = 64 * 1024;
const MAX_PATHS: usize = 64;
const RELIST_AFTER: Duration = Duration::from_secs(30);
const PREVIEW_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_PLANS: usize = 16;
const MAX_PLUGIN_LISTINGS: usize = 32;

#[derive(Default)]
enum OmpTools {
    #[default]
    Idle,
    Loading,
    Ready(Instant, std::result::Result<Vec<(String, String)>, String>),
}

type Listings = VecDeque<((&'static str, bool, PathBuf), Listing)>;

#[derive(Default)]
struct HostPublication {
    ticket: u64,
    published: u64,
    applied: Option<BTreeMap<String, RemoteHost>>,
    problems: Vec<String>,
}

struct SessionEndpoint {
    id: u64,
    _host: HttpHost,
    cleanup: tokio::task::AbortHandle,
}

impl Drop for SessionEndpoint {
    fn drop(&mut self) {
        self.cleanup.abort();
    }
}

pub struct SessionToolsLaunch {
    runtime: Arc<Runtime>,
    session: String,
    id: u64,
    committed: bool,
}

impl SessionToolsLaunch {
    pub fn commit(mut self) { self.committed = true; }
}

impl Drop for SessionToolsLaunch {
    fn drop(&mut self) {
        if !self.committed {
            self.runtime.remove_endpoint(&self.session, self.id);
        }
    }
}

#[derive(Default)]
pub struct Runtime {
    registry: OnceCell<std::result::Result<Arc<Registry>, String>>,
    remote: std::sync::OnceLock<std::result::Result<Arc<omgui_remote::RemoteService>, String>>,
    session_tools: Mutex<HashMap<String, SessionEndpoint>>,
    host_publication: Mutex<HostPublication>,
    remote_tools: std::sync::OnceLock<Vec<(String, String)>>,
    omp_tools: Mutex<OmpTools>,
    sandbox: Mutex<Option<(omgui_settings_api::SandboxSettings, Vec<ProviderStatus>)>>,
    imports: Mutex<Option<(u64, Vec<Found>)>>,
    listings: Mutex<Listings>,
    preview: Mutex<BTreeMap<u64, (Instant, String, Preview)>>,
    running: AtomicBool,
    stamp: AtomicU64,
}

impl Runtime {
    pub(crate) async fn mcp_registry(&self, data_dir: &Path) -> std::result::Result<Arc<Registry>, String> {
        self.registry.get_or_init(|| async {
            let store = ConfigStore::in_dir(data_dir);
            let manager = Manager::new(Options::default()).map_err(|e| format!("Can't set up the MCP client: {e}"))?;
            Registry::open(store, manager).await.map(Arc::new).map_err(|e| format!("Can't load the MCP servers: {e}"))
        }).await.clone()
    }

    pub async fn mcp_manager(&self, data_dir: &Path) -> std::result::Result<Manager, String> {
        self.mcp_registry(data_dir).await.map(|registry| registry.manager().clone())
    }

    pub fn remote_service(&self, data_dir: &Path, netd: &omgui_p2p::NetdSlot, app: &omgui_app::Application) -> std::result::Result<Arc<omgui_remote::RemoteService>, String> {
        self.remote.get_or_init(|| {
            let path = data_dir.join("remote-audit.db");
            let audit = omgui_remote::Audit::open(&path).unwrap_or_else(|error| {
                eprintln!("Can't open the remote audit log {} ({error}); this run logs in memory", path.display());
                omgui_remote::Audit::memory()
            });
            let identity = match load_app_identity(data_dir) {
                Ok((identity, _)) => identity,
                Err(_) => NodeIdentity::generate().map_err(|error| format!("Can't create a node key: {error}"))?,
            };
            let home = omgui_exec::paths::home().ok_or_else(|| "Can't find the home folder".to_owned())?;
            Ok(app.configure_ssh(audit, omgui_remote::RemoteServiceConfig::from_home(&home), Some((netd.clone(), Arc::new(identity)))))
        }).clone()
    }

    pub fn refresh_hosts(&self, data_dir: &Path, entries: &BTreeMap<String, RemoteHost>, force: bool) -> Vec<String> {
        let ticket = {
            let mut publication = self.host_publication.locked();
            if !force && publication.applied.as_ref() == Some(entries) {
                return publication.problems.clone();
            }
            publication.ticket += 1;
            publication.ticket
        };
        let (hosts, mut problems) = match ssh() {
            Ok(ssh) => {
                let (hosts, failed) = omgui_remote::load(entries, &ssh);
                (hosts, failed.into_iter().map(|(name, error)| format!("{name}: {error}")).collect())
            }
            Err(error) => (Vec::new(), vec![format!("ssh: {}", error.reason)]),
        };
        let mut publication = self.host_publication.locked();
        if ticket > publication.published {
            if let Some(Ok(service)) = self.remote.get() {
                publication.applied = match load_config(data_dir) {
                    Ok(current) if current.remote_hosts != *entries => return problems,
                    Ok(current) => {
                        service.hosts().replace_all(hosts);
                        Some(current.remote_hosts)
                    }
                    Err(error) => {
                        service.hosts().replace_all(Vec::new());
                        problems.push(format!("hosts: {}", error.reason));
                        None
                    }
                };
                publication.problems.clone_from(&problems);
            } else {
                publication.applied = None;
            }
            publication.published = ticket;
        }
        problems
    }

    pub(crate) fn clear_hosts(&self) {
        let mut publication = self.host_publication.locked();
        publication.ticket += 1;
        publication.published = publication.ticket;
        publication.applied = None;
        publication.problems.clear();
        if let Some(Ok(service)) = self.remote.get() {
            service.hosts().replace_all(Vec::new());
        }
    }

    pub(crate) async fn session_tools_spec(
        self: &Arc<Self>,
        mut events: tokio::sync::broadcast::Receiver<AppEvent>,
        session: &str,
        tools: Vec<ToolSpec>,
    ) -> std::result::Result<(McpServerSpec, SessionToolsLaunch), String> {
        if session.is_empty() {
            return Err("The session is not available for tools".to_owned());
        }
        let id = self.next();
        let weak = Arc::downgrade(self);
        let matches_endpoint = {
            let expected = session.to_owned();
            let weak = weak.clone();
            move |ctx: &CallCtx| {
                ctx.session_id == expected && weak.upgrade().is_some_and(|runtime| {
                    runtime.session_tools.locked().get(&expected).is_some_and(|endpoint| endpoint.id == id)
                })
            }
        };
        let server = ToolServer::new(tools, "workspace")
            .with_instructions("Tools this session may use. Calls follow the project's tool settings and the host's limits.")
            .with_tool_filter(move |_, ctx| ctx.is_some_and(&matches_endpoint));
        let host = HttpHost::start(vec![("mcp".to_owned(), server)]).await.map_err(|error| format!("Can't serve session tools: {error}"))?;
        let token = host.token(CallCtx { session_id: session.to_owned(), ..CallCtx::default() });
        let spec = host.spec("workspace", "mcp", &token);
        let mut endpoints = self.session_tools.locked();
        if endpoints.contains_key(session) {
            return Err("This session already has a workspace tool endpoint".to_owned());
        }
        let cleanup_session = session.to_owned();
        let cleanup = tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(AppEvent::Closed { session }) if session == cleanup_session => break,
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return,
                }
            }
            if let Some(runtime) = weak.upgrade() {
                runtime.remove_endpoint(&cleanup_session, id);
            }
        });
        endpoints.insert(session.to_owned(), SessionEndpoint { id, _host: host, cleanup: cleanup.abort_handle() });
        Ok((spec, SessionToolsLaunch { runtime: Arc::clone(self), session: session.to_owned(), id, committed: false }))
    }

    fn remove_endpoint(&self, session: &str, id: u64) {
        let mut endpoints = self.session_tools.locked();
        if endpoints.get(session).is_some_and(|endpoint| endpoint.id == id) {
            endpoints.remove(session);
        }
    }

    pub fn forget_session(&self, session: &str) {
        self.session_tools.locked().remove(session);
    }

    pub(crate) async fn close(&self) {
        self.session_tools.locked().clear();
        if let Some(Ok(registry)) = self.registry.get() {
            registry.manager().shutdown().await;
        }
    }

    fn next(&self) -> u64 { self.stamp.fetch_add(1, Ordering::Relaxed) + 1 }

    pub(crate) fn sandbox_statuses(&self, settings: &omgui_settings_api::SandboxSettings) -> Option<Vec<ProviderStatus>> {
        self.sandbox.locked().as_ref().filter(|(probed, _)| probed == settings).map(|(_, statuses)| statuses.clone())
    }

    pub(crate) fn set_sandbox_statuses(&self, settings: omgui_settings_api::SandboxSettings, statuses: Vec<ProviderStatus>) {
        *self.sandbox.locked() = Some((settings, statuses));
    }
}

fn invalid(message: impl Into<String>) -> Error { Error::new(NapiStatus::InvalidArg, message.into()) }

fn encode<T: Serialize>(value: T) -> Result<String> {
    serde_json::to_string(&value).map_err(|e| operation_error("Serialize tools", e))
}

fn decode<T: for<'de> Deserialize<'de>>(json: &str) -> Result<T> {
    if json.len() > MAX_REQUEST { return Err(invalid("Tools request is too large")); }
    serde_json::from_str(json).map_err(|e| invalid(format!("Invalid tools request: {e}")))
}

fn text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

pub(super) fn word(value: &str, max: usize) -> bool {
    text(value, max) && !value.contains(char::is_whitespace) && !value.starts_with('-')
}

fn load_config(data_dir: &Path) -> Result<Config> {
    ConfigStore::in_dir(data_dir).load().map_err(|e| operation_error("Read app config", e))
}

fn registry_id(id: &str) -> &str {
    if id == "claude" { "claude-code" } else { id }
}

pub(crate) fn program(config: &Config, id: &str) -> PathBuf {
    let id = registry_id(id);
    config.harness.executable(id).map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(omgui_app::HARNESSES.find(id).map_or(id, |row| row.executable)))
}

fn harness_label(id: &str) -> &str { omgui_app::HARNESSES.find(registry_id(id)).map_or(id, |row| row.label) }

fn tool_project(lease: &Lease, config: &Config, project: String) -> Result<String> {
    if !project.is_empty() && !config.projects.contains_key(&project) {
        crate::configuration::notes::require_project(lease, &omgui_projects::FileSettingsStore::in_data_dir(lease.data_dir()), &project)?;
    }
    Ok(project)
}

fn project_folder(lease: &Lease, project: &str) -> Result<Option<PathBuf>> {
    let store = omgui_projects::FileSettingsStore::in_data_dir(lease.data_dir());
    crate::configuration::notes::require_project(lease, &store, project)?;
    let settings = store.load(project).map_err(|e| operation_error("Read project folder", e))?;
    Ok(settings.folder.filter(|folder| folder.is_absolute() && folder.is_dir()))
}

fn plugin_cwd(lease: &Lease, project: &str) -> Result<PathBuf> {
    if project.is_empty() {
        return omgui_exec::paths::home().ok_or_else(|| Error::from_reason("Can't find the home folder"));
    }
    project_folder(lease, project)?.ok_or_else(|| Error::from_reason("Choose a project with an existing local folder."))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProviderRow { kind: SandboxKind, label: &'static str, availability: Availability, detail: String }

pub(super) fn provider_row(status: &ProviderStatus) -> ProviderRow {
    ProviderRow { kind: status.kind, label: kind_label(status.kind), availability: status.availability, detail: status.detail.clone() }
}

pub(super) fn kind_label(kind: SandboxKind) -> &'static str {
    match kind {
        SandboxKind::Local => "Local",
        SandboxKind::Docker => "Docker",
        SandboxKind::Firecracker => "Firecracker",
        SandboxKind::Vm => "QEMU",
        SandboxKind::Ssh => "SSH host",
        SandboxKind::Peer => "Peer",
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolRow { name: String, description: String, enabled: bool, details: Vec<ProviderRow> }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Group { key: &'static str, title: String, tools: Vec<ToolRow>, note: Option<String> }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerRow {
    name: String,
    transport: String,
    status: &'static str,
    error: Option<String>,
    hosted: bool,
    surface: bool,
    note: Option<&'static str>,
    tools: Vec<ToolRow>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HostRow<'a> {
    alias: &'a str,
    host: &'a str,
    user: Option<&'a str>,
    port: Option<u16>,
    proxy_jump: Option<&'a str>,
    allowed_paths: &'a [String],
    read_only: bool,
    commands: bool,
    auto_approve: bool,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct PeerRow { key: String, name: String, builtin: bool, tools: Vec<(String, String)> }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot<'a> {
    project: String,
    projects: BTreeSet<String>,
    groups: Vec<Group>,
    servers: Vec<ServerRow>,
    servers_error: Option<String>,
    hosts: Vec<HostRow<'a>>,
    peers: Vec<PeerRow>,
    peers_error: Option<String>,
}

fn transport_label(transport: &McpTransport) -> String {
    match transport {
        McpTransport::Stdio { command, .. } => Path::new(command).file_name().and_then(|name| name.to_str()).unwrap_or(command).to_owned(),
        McpTransport::Http { url, .. } => {
            let url = url.split(['?', '#']).next().unwrap_or_default();
            match url.split_once("://") {
                Some((scheme, rest)) => {
                    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(authority, path)| (authority, path));
                    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
                    if path.is_empty() { format!("{scheme}://{host}") } else { format!("{scheme}://{host}/{path}") }
                }
                None => url.to_owned(),
            }
        }
    }
}

fn status(status: &Status) -> (&'static str, Option<String>) {
    match status {
        Status::Running => ("running", None),
        Status::Starting => ("starting", None),
        Status::Stopped => ("stopped", None),
        Status::Error(error) => ("error", Some(error.clone())),
    }
}

fn tool_row(settings: &ProjectTools, server: &str, name: String, description: String) -> ToolRow {
    let enabled = if server.is_empty() { !settings.disabled_tools.contains(&name) } else { settings.mcp_tool_enabled(server, &name) };
    ToolRow { name, description, enabled, details: Vec::new() }
}

fn remote_tools() -> Vec<(String, String)> {
    let home = omgui_exec::paths::home().unwrap_or_default();
    let service = omgui_remote::RemoteService::new(omgui_remote::Audit::memory(), Arc::new(omgui_remote::PromptQueue::new()),
        omgui_remote::RemoteServiceConfig::from_home(&home), || NodeIdentity::generate().map(|id| Arc::new(id) as _));
    omgui_remote::tools(Arc::new(service)).into_iter().map(|spec| (spec.name, first_line(&spec.description, ROW_CHARS))).collect()
}

fn peers(issued: &[IssuedRecord], servers: &[ServerRow], hosts: &BTreeMap<String, RemoteHost>, now_ms: i64) -> Vec<PeerRow> {
    let mut scopes: BTreeMap<String, (String, Vec<&omgui_trust::Scope>)> = BTreeMap::new();
    for record in issued {
        let live = record.revoked_ms.is_none() && record.until_ms.is_none_or(|until| until > now_ms);
        if let (true, Some(granted)) = (live, &record.scopes) {
            scopes.entry(record.holder.to_string()).or_insert_with(|| (record.holder.fmt_short(), Vec::new())).1.extend(granted);
        }
    }
    scopes.into_iter().map(|(key, (name, scopes))| {
        let may = |action: Right, resource: &dyn Fn(&Resource) -> bool| scopes.iter().any(|scope| scope.actions.contains(&action) && resource(&scope.resource));
        let may_ssh = |action: Right, host: &str| scopes.iter().any(|scope| scope.actions.contains(&action)
            && matches!(&scope.resource, Resource::Ssh { host: granted } if granted.as_str() == host));
        let builtin = may(Right::Drive, &|resource| matches!(resource, Resource::Session { .. } | Resource::Prompt { .. } | Resource::Project { .. } | Resource::FutureSessions { .. }));
        let tools = servers.iter().filter(|_| builtin).flat_map(|server| server.tools.iter().map(move |tool| (server, tool))).filter(|(server, tool)| {
            if server.name == omgui_remote::SERVER_NAME {
                hosts.iter().any(|(host, policy)| {
                    let paths = !policy.allowed_paths.is_empty();
                    if tool.name == omgui_remote::REMOTE_BASH {
                        policy.commands && !policy.read_only && may_ssh(Right::Exec, host)
                    } else if tool.name == omgui_remote::REMOTE_FILE {
                        paths && (may_ssh(Right::Read, host) || (!policy.read_only && may_ssh(Right::Write, host)))
                    } else {
                        false
                    }
                })
            } else if tool.name.starts_with(SURFACE_TOOL) {
                let action = if tool.name == "surface_screenshot" { Right::View } else { Right::Drive };
                let prefix = format!("surface://{}/", server.name);
                may(action, &|resource| matches!(resource, Resource::Surface { uri } if uri.starts_with(&prefix)))
            } else { true }
        });
        let tools = tools.map(|(server, tool)| (server.name.clone(), tool.name.clone())).collect();
        PeerRow { key, name, builtin, tools }
    }).collect()
}

fn sandbox_tool(settings: &ProjectTools, statuses: Option<&[ProviderStatus]>) -> ToolRow {
    let description = "Runs a worker agent whose commands use the selected sandbox. Model calls stay on this machine. Changes use an isolated Git checkout by default and return a patch without editing the original checkout; direct workspace writes require isolation: false. Checkout isolation is separate from OS containment.".to_owned();
    let mut row = tool_row(settings, "", omgui_sandbox::TOOL.to_owned(), description);
    row.details = statuses.unwrap_or_default().iter().map(provider_row).collect();
    row
}

fn load_omp_tools(runtime: &Arc<Runtime>, config: &Config, data_dir: &Path) {
    let mut state = runtime.omp_tools.locked();
    match &*state {
        OmpTools::Loading | OmpTools::Ready(_, Ok(_)) => return,
        OmpTools::Ready(at, Err(_)) if at.elapsed() < RELIST_AFTER => return,
        _ => {}
    }
    *state = OmpTools::Loading;
    drop(state);
    let cwd = omgui_exec::paths::home().unwrap_or_else(|| data_dir.to_path_buf());
    let mut bridge = omgui_mcp::bridge::OmpBridgeConfig::new(cwd, data_dir.join("omp-bridge").join("tools"));
    bridge.program = program(config, OMP);
    let runtime = Arc::clone(runtime);
    tokio::spawn(async move {
        let listed = omgui_app::bridge::list_omp_tools(&bridge).await
            .map(|tools| tools.into_iter().map(|(name, about)| (name, first_line(&about, ROW_CHARS))).collect())
            .map_err(|e| e.to_string());
        *runtime.omp_tools.locked() = OmpTools::Ready(Instant::now(), listed);
    });
}

fn harness_group(runtime: &Runtime, settings: &ProjectTools, harness: Option<&str>) -> Group {
    let title = harness.map_or_else(|| "Harness tools".to_owned(), |id| format!("Harness tools · {}", harness_label(id)));
    let (tools, note) = match harness {
        None => (Vec::new(), Some("No harness is available".to_owned())),
        Some(OMP) => match &*runtime.omp_tools.locked() {
            OmpTools::Ready(_, Ok(tools)) => (tools.iter().map(|(name, about)| tool_row(settings, "", name.clone(), about.clone())).collect(), None),
            OmpTools::Ready(_, Err(error)) => (Vec::new(), Some(format!("Can't read omp's tools: {error}"))),
            _ => (Vec::new(), Some("Reading omp's tools…".to_owned())),
        },
        Some(id) => (Vec::new(), Some(format!("{} doesn't report its built in tools to the app", harness_label(id)))),
    };
    Group { key: "harness", title, tools, note }
}

fn hosted_servers(runtime: &Runtime, settings: &ProjectTools) -> Vec<ServerRow> {
    const BRIDGE_NOTE: Option<&str> = Some("Desktop sessions don't use this bridge.");
    let remote = runtime.remote_tools.get_or_init(remote_tools).iter()
        .map(|(name, about)| tool_row(settings, omgui_remote::SERVER_NAME, name.clone(), about.clone())).collect();
    let (status, error) = match runtime.remote.get() {
        Some(Ok(_)) => ("running", None),
        Some(Err(error)) => ("error", Some(error.clone())),
        None => ("stopped", None),
    };
    let state = runtime.omp_tools.locked();
    let (omp_status, omp_error, described) = match &*state {
        OmpTools::Ready(_, Ok(tools)) => ("running", None, tools.as_slice()),
        OmpTools::Ready(_, Err(error)) => ("error", Some(error.clone()), Default::default()),
        _ => ("stopped", None, Default::default()),
    };
    let bridge = omgui_mcp::bridge::SERVER_NAME;
    let omp_tools = omgui_mcp::bridge::DEFAULT_TOOLS.iter().map(|name| {
        let about = described.iter().find(|(tool, _)| tool == name).map_or_else(|| format!("omp's `{name}` tool"), |(_, about)| about.clone());
        tool_row(settings, bridge, (*name).to_owned(), about)
    }).collect();
    drop(state);
    vec![
        ServerRow {
            name: omgui_remote::SERVER_NAME.to_owned(), transport: String::new(), status, error, hosted: true, surface: false,
            note: Some("Served to sessions that can take remote tools; every call still follows the host's limits and asks you."),
            tools: remote,
        },
        ServerRow { name: bridge.to_owned(), transport: "omgui-bridge omp-bridge".to_owned(), status: omp_status, error: omp_error, hosted: true, surface: false, note: BRIDGE_NOTE, tools: omp_tools },
    ]
}

fn issued_grants(data_dir: &Path) -> std::result::Result<Vec<IssuedRecord>, String> {
    let path = data_dir.join("grants.db");
    if !path.try_exists().map_err(|e| e.to_string())? { return Ok(Vec::new()); }
    omgui_trust::GrantStore::open_read_only(&path).and_then(|store| store.issued()).map_err(|e| e.to_string())
}

#[napi]
pub(crate) async fn tools_snapshot(data_dir: String, project: String, harness: Option<String>) -> Result<String> {
    if let Some(id) = &harness && omgui_app::HARNESSES.find(registry_id(id)).is_none() { return Err(invalid("Unknown harness")); }
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let registry = runtime.mcp_registry(lease.data_dir()).await;
    if harness.as_deref() == Some(OMP) {
        let config = load_config(lease.data_dir())?;
        load_omp_tools(&runtime, &config, lease.data_dir());
    }
    blocking(move || {
        let config = load_config(lease.data_dir())?;
        let project = tool_project(&lease, &config, project)?;
        let settings = config.project_tools(&project);
        let mut projects: BTreeSet<String> = config.projects.keys().cloned().collect();
        let store = omgui_projects::FileSettingsStore::in_data_dir(lease.data_dir());
        projects.extend(store.note_projects().map_err(|error| operation_error("List projects", error))?
            .into_iter().filter(|name| crate::configuration::notes::valid_project(name)));
        projects.insert(project.clone());
        projects.remove("");
        let statuses = runtime.sandbox_statuses(&config.sandbox);
        let groups = vec![
            harness_group(&runtime, &settings, harness.as_deref()),
            Group { key: "app", title: "App tools".to_owned(), tools: vec![sandbox_tool(&settings, statuses.as_deref())], note: None },
        ];
        let mut servers = hosted_servers(&runtime, &settings);
        let servers_error = match &registry {
            Ok(registry) => {
                servers.extend(registry.manager().view(&omgui_mcp::allow_all).into_iter().map(|view| {
                    let (status, error) = status(&view.status);
                    let name = view.spec.name;
                    ServerRow {
                        surface: view.tools.iter().any(|tool| tool.tool.name.starts_with(SURFACE_TOOL)),
                        tools: view.tools.iter().map(|tool| tool_row(&settings, &name, tool.tool.name.to_string(),
                            first_line(tool.tool.description.as_deref().unwrap_or_default(), ROW_CHARS))).collect(),
                        transport: transport_label(&view.spec.transport), status, error, hosted: false, note: None, name,
                    }
                }));
                None
            }
            Err(error) => Some(error.clone()),
        };
        let (peers, peers_error) = match issued_grants(lease.data_dir()) {
            Ok(issued) => (peers(&issued, &servers, &config.remote_hosts, omgui_util_api::time::now_ms()), None),
            Err(error) => (Vec::new(), Some(format!("Can't read the grants: {error}"))),
        };
        let hosts = config.remote_hosts.iter().map(|(alias, host)| HostRow {
            alias, host: &host.host, user: host.user.as_deref(), port: host.port, proxy_jump: host.proxy_jump.as_deref(),
            allowed_paths: &host.allowed_paths, read_only: host.read_only, commands: host.commands, auto_approve: host.auto_approve,
        }).collect();
        encode(Snapshot { project, projects, groups, servers, servers_error, hosts, peers, peers_error })
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolId { server: String, tool: String }

fn set_tools(config: &mut Config, project: String, tools: Vec<ToolId>, enabled: bool) {
    let settings = config.projects.entry(project).or_default();
    for ToolId { server, tool } in tools {
        let off = if server.is_empty() { &mut settings.disabled_tools } else { settings.disabled_mcp_tools.entry(server).or_default() };
        if enabled { off.remove(&tool); } else { off.insert(tool); }
    }
    settings.disabled_mcp_tools.retain(|_, off| !off.is_empty());
}

#[napi]
pub(crate) async fn tools_set_enabled(data_dir: String, project: String, tools: String, enabled: bool) -> Result<()> {
    let tools: Vec<ToolId> = decode(&tools)?;
    if tools.is_empty() || tools.len() > 1024 { return Err(invalid("Choose between 1 and 1024 tools")); }
    if tools.iter().any(|id| !(id.server.is_empty() || text(&id.server, 255)) || !text(&id.tool, 255)) { return Err(invalid("Invalid tool name")); }
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let project = tool_project(&lease, &load_config(lease.data_dir())?, project)?;
        crate::configuration::preferences::edit_app_config(lease.data_dir(), |config| set_tools(config, project, tools, enabled))
    }).await
}

#[napi]
pub(crate) async fn tools_server_action(data_dir: String, name: String, action: String) -> Result<()> {
    omgui_mcp::validate_name(&name).map_err(|e| invalid(e.message))?;
    let lease = Lease::acquire(data_dir).await?;
    let registry = lease.tools().mcp_registry(lease.data_dir()).await.map_err(Error::from_reason)?;
    drop(lease);
    let result = match action.as_str() {
        "start" => registry.set_enabled(&name, true).await,
        "stop" => registry.set_enabled(&name, false).await,
        "restart" => registry.manager().restart(&name).await,
        "remove" => registry.remove(&name).await,
        _ => return Err(invalid("Invalid server action")),
    };
    result.map_err(|e| Error::from_reason(format!("{name}: {e}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerForm { name: String, http: bool, command: String, url: String }

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct FormResult {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    errors: BTreeMap<&'static str, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

fn server_spec(form: &ServerForm, existing: &[ServerSpec]) -> std::result::Result<ServerSpec, BTreeMap<&'static str, String>> {
    let name = form.name.trim();
    let reserved = name == omgui_remote::SERVER_NAME || name == omgui_mcp::bridge::SERVER_NAME;
    let name_error = if reserved || existing.iter().any(|other| other.name == name) { Some("a server with this name already exists".to_owned()) }
        else { omgui_mcp::validate_name(name).err().map(|e| e.message) };
    let transport = if form.http { omgui_mcp::http(form.url.trim(), []).map_err(|e| ("url", e.message)) }
        else { omgui_mcp::parse_command(form.command.trim()).map_err(|e| ("command", e.message)) };
    match (name_error, transport) {
        (None, Ok(transport)) => Ok(ServerSpec { name: name.into(), enabled: true, transport }),
        (name, transport) => Err(name.map(|e| ("name", e)).into_iter().chain(transport.err()).collect()),
    }
}

#[napi]
pub(crate) async fn tools_add_server(data_dir: String, form: String, apply: bool) -> Result<String> {
    let form: ServerForm = decode(&form)?;
    if form.name.len() > 255 || form.command.len() > 16 * 1024 || form.url.len() > 4096 { return Err(invalid("Server fields are too long")); }
    let lease = Lease::acquire(data_dir).await?;
    let registry = lease.tools().mcp_registry(lease.data_dir()).await.map_err(Error::from_reason)?;
    drop(lease);
    let spec = match server_spec(&form, &registry.specs().await) {
        Ok(spec) => spec,
        Err(errors) => return encode(FormResult { errors, ..FormResult::default() }),
    };
    if !apply { return encode(FormResult::default()); }
    let name = spec.name.clone();
    let notice = match registry.add(spec).await {
        Ok(tools) => format!("Added {name} with {} tools", tools.len()),
        Err(error) => return Err(Error::from_reason(format!("Can't add {name}: {error}"))),
    };
    encode(FormResult { notice: Some(notice), ..FormResult::default() })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportRow { index: usize, app: &'static str, file: String, name: String, exists: bool }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Scanned { scan: u64, entries: Vec<ImportRow>, errors: Vec<String> }

fn app_label(app: import::App) -> &'static str {
    match app { import::App::Claude => ".claude", import::App::Cursor => ".cursor", import::App::Codex => ".codex" }
}

#[napi]
pub(crate) async fn tools_import_scan(data_dir: String, project: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let registry = runtime.mcp_registry(lease.data_dir()).await.map_err(Error::from_reason)?;
    let names: BTreeSet<String> = registry.specs().await.into_iter().map(|spec| spec.name).collect();
    let (found, errors) = blocking(move || {
        let home = omgui_exec::paths::home().ok_or_else(|| Error::from_reason("Can't find the home folder"))?;
        let project = if project.is_empty() { None } else { project_folder(&lease, &project)?.filter(|folder| folder != &home) };
        let (found, errors) = import::scan(&import::defaults(&home, project.as_deref()));
        let mut notes: Vec<String> = errors.iter().map(|error| format!("{}: {}", error.file.display(), error.message)).collect();
        notes.extend(found.iter().filter_map(|entry| entry.spec.as_ref().err().map(|reason| format!("{} in {}: {reason}", entry.name, entry.file.display()))));
        Ok((found.into_iter().filter(|entry| entry.spec.is_ok()).collect::<Vec<_>>(), notes))
    }).await?;
    let scan = runtime.next();
    let entries = found.iter().enumerate().map(|(index, entry)| ImportRow {
        index, app: app_label(entry.app), file: entry.file.display().to_string(), name: entry.name.clone(), exists: names.contains(&entry.name),
    }).collect();
    *runtime.imports.locked() = Some((scan, found));
    encode(Scanned { scan, entries, errors })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportResult { index: usize, outcome: &'static str, detail: String }

#[napi]
pub(crate) async fn tools_import_submit(data_dir: String, scan: u32, indices: Vec<u32>) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let registry = runtime.mcp_registry(lease.data_dir()).await.map_err(Error::from_reason)?;
    drop(lease);
    let (picked, disabled) = {
        let imports = runtime.imports.locked();
        let Some((_, found)) = imports.as_ref().filter(|(current, _)| *current == u64::from(scan)) else {
            return Err(Error::from_reason("Scan for servers again"));
        };
        let wanted: BTreeSet<usize> = indices.into_iter().map(|index| index as usize).collect();
        if wanted.is_empty() || wanted.iter().any(|index| *index >= found.len()) { return Err(invalid("Invalid import selection")); }
        let mut picked = HashMap::with_capacity(wanted.len());
        let disabled = wanted.into_iter().map(|index| {
            let mut entry = found[index].clone();
            if let Ok(spec) = &mut entry.spec { spec.enabled = false; }
            // A file can declare the same name globally and in a project. Keep the first selected index.
            picked.entry((entry.app, entry.file.clone(), entry.name.clone())).or_insert(index);
            entry
        }).collect();
        (picked, disabled)
    };
    let report = registry.import_found(disabled).await
        .map_err(|e| Error::from_reason(format!("Can't import the servers: {e}")))?;
    let rows: Vec<ImportResult> = report.entries.into_iter().filter_map(|entry| {
        let &index = picked.get(&(entry.app, entry.file, entry.name))?;
        let (outcome, detail) = match entry.outcome {
            ImportOutcome::Imported(_) => ("imported", "imported, disabled".to_owned()),
            ImportOutcome::Duplicate { existing } => ("duplicate", existing),
            ImportOutcome::Unsupported { reason } => ("unsupported", reason),
        };
        Some(ImportResult { index, outcome, detail })
    }).collect();
    encode(rows)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostForm { alias: String, hostname: String, user: String, port: String }

const EMPTY: &str = "required";
const WHITESPACE: &str = "must not contain spaces";
const BAD_PORT: &str = "port must be a number from 1 to 65535";

fn host_entry(form: &HostForm, existing: &BTreeMap<String, RemoteHost>) -> std::result::Result<(String, RemoteHost), BTreeMap<&'static str, String>> {
    let [alias, hostname, user, port] = [&form.alias, &form.hostname, &form.user, &form.port].map(|value| value.trim());
    let check = |value: &str| if value.is_empty() { Some(EMPTY) } else if value.contains(char::is_whitespace) { Some(WHITESPACE) }
        else if !word(value, 255) { Some("must be a plain name") } else { None };
    let port = (!port.is_empty()).then(|| port.parse::<u16>().ok().filter(|&port| port != 0).ok_or(BAD_PORT)).transpose();
    let alias_error = check(alias).or_else(|| existing.contains_key(alias).then_some("a host with this alias already exists"));
    let errors: BTreeMap<&'static str, String> = [("alias", alias_error), ("hostname", check(hostname)), ("user", check(user).filter(|_| !user.is_empty())), ("port", port.err())]
        .into_iter().filter_map(|(key, error)| Some((key, error?.to_owned()))).collect();
    if !errors.is_empty() { return Err(errors); }
    let mut host = omgui_remote::remote_host(hostname.into());
    host.user = (!user.is_empty()).then(|| user.to_owned());
    host.port = port.ok().flatten();
    Ok((alias.to_owned(), host))
}

pub(crate) fn ssh() -> Result<omgui_remote::OpenSshCli> {
    let home = omgui_exec::paths::home().ok_or_else(|| Error::from_reason("Can't find the home folder"))?;
    Ok(omgui_remote::OpenSshCli::new(home.join(".ssh").join("config")))
}

fn edit_hosts(runtime: &Runtime, data_dir: &Path, change: impl FnOnce(&mut BTreeMap<String, RemoteHost>) -> std::result::Result<Option<String>, String>) -> Result<Option<String>> {
    let notice = crate::configuration::preferences::edit_app_config(data_dir, |config| change(&mut config.remote_hosts))?.map_err(Error::from_reason)?;
    let entries = match load_config(data_dir) {
        Ok(config) => config.remote_hosts,
        Err(error) => {
            runtime.clear_hosts();
            return Err(error);
        }
    };
    let failed = runtime.refresh_hosts(data_dir, &entries, true);
    let failed = (!failed.is_empty()).then(|| format!("Some Remote hosts can't be reached as configured: {}", failed.join("; ")));
    Ok(match (notice, failed) {
        (Some(notice), Some(failed)) => Some(format!("{notice}. {failed}")),
        (notice, failed) => notice.or(failed),
    })
}

#[napi]
pub(crate) async fn tools_add_host(data_dir: String, form: String) -> Result<String> {
    let form: HostForm = decode(&form)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    blocking(move || {
        if let Err(errors) = host_entry(&form, &load_config(lease.data_dir())?.remote_hosts) {
            return encode(FormResult { errors, ..FormResult::default() });
        }
        let notice = edit_hosts(&runtime, lease.data_dir(), |hosts| {
            let (alias, host) = host_entry(&form, hosts).map_err(|errors| errors.into_values().collect::<Vec<_>>().join("; "))?;
            hosts.insert(alias, host);
            Ok(None)
        })?;
        encode(FormResult { notice, ..FormResult::default() })
    }).await
}

#[napi]
pub(crate) async fn tools_import_ssh_hosts(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    blocking(move || {
        let ssh = ssh()?;
        let notice = edit_hosts(&runtime, lease.data_dir(), |hosts| Ok(Some(match omgui_remote::import_aliases(hosts, &ssh).len() {
            0 => "No new hosts in ~/.ssh/config".to_owned(),
            n => format!("Imported {n} hosts from ~/.ssh/config, read only until you open their limits"),
        })))?;
        encode(notice)
    }).await
}

fn valid_alias(alias: &str) -> Result<()> { if word(alias, 255) { Ok(()) } else { Err(invalid("Invalid host alias")) } }

#[napi]
pub(crate) async fn tools_remove_host(data_dir: String, alias: String) -> Result<()> {
    valid_alias(&alias)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    blocking(move || {
        crate::configuration::preferences::edit_app_config(lease.data_dir(), |config| config.remote_hosts.remove(&alias))?
            .map(drop).ok_or_else(|| Error::from_reason(format!("{alias} isn't a Remote host")))?;
        match load_config(lease.data_dir()) {
            Ok(config) => {
                for warning in runtime.refresh_hosts(lease.data_dir(), &config.remote_hosts, true) {
                    eprintln!("A Remote host is unavailable: {warning}");
                }
            }
            Err(error) => {
                runtime.clear_hosts();
                eprintln!("Could not re-read Remote hosts after removal: {}", error.reason);
            }
        }
        Ok(())
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Limits { read_only: bool, commands: bool, auto_approve: bool, allowed_paths: Vec<String> }

fn check_paths(paths: &[String]) -> std::result::Result<(), &'static str> {
    if paths.len() > MAX_PATHS { return Err("Too many allowed paths"); }
    let mut seen = BTreeSet::new();
    for path in paths {
        if !text(path, 1024) || path.trim() != path { return Err("Invalid allowed path"); }
        if !seen.insert(path) { return Err("path is already allowed"); }
    }
    Ok(())
}

#[napi]
pub(crate) async fn tools_save_limits(data_dir: String, alias: String, limits: String) -> Result<Option<String>> {
    valid_alias(&alias)?;
    let limits: Limits = decode(&limits)?;
    check_paths(&limits.allowed_paths).map_err(invalid)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    blocking(move || edit_hosts(&runtime, lease.data_dir(), |hosts| {
        let entry = hosts.get_mut(&alias).ok_or_else(|| format!("{alias} isn't a Remote host"))?;
        (entry.allowed_paths, entry.read_only, entry.commands, entry.auto_approve) = (limits.allowed_paths, limits.read_only, limits.commands, limits.auto_approve);
        Ok(None)
    })).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditRow { id: i64, at_ms: i64, session_id: String, action: &'static str, target: String, outcome: &'static str, detail: String }

#[napi]
pub(crate) async fn tools_audit(data_dir: String, alias: String) -> Result<String> {
    valid_alias(&alias)?;
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let audit = omgui_remote::Audit::open(&lease.data_dir().join("remote-audit.db")).map_err(|e| operation_error("Open the audit log", e))?;
        let rows = audit.query(Some(&alias), AUDIT_ROWS).map_err(|e| operation_error(&format!("Read the audit log of {alias}"), e))?;
        encode(rows.into_iter().map(|row| AuditRow {
            id: row.id, at_ms: row.at_ms, session_id: row.session_id, action: row.action.as_str(), target: row.target,
            outcome: row.outcome.as_str(), detail: row.detail,
        }).collect::<Vec<_>>())
    }).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PromptCard { id: u64, title: String, body: String, options: &'static [&'static str] }

fn host_prompt_cards(prompts: Vec<PromptView>) -> Vec<PromptCard> {
    prompts.into_iter().filter(|entry| matches!(&entry.prompt, Prompt::HostKey(_))).map(|entry| PromptCard {
        id: entry.id,
        title: prompt_text(host_prompts::title(&entry.prompt)),
        body: prompt_text(host_prompts::body(&entry.prompt)),
        options: host_prompts::options(&entry.prompt),
    }).collect()
}

fn prompt_text(value: String) -> String {
    value.chars().filter(|c| *c == '\n'
        || !(c.is_control() || matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{2028}' | '\u{2029}')))
        .collect()
}

#[napi]
pub(crate) async fn tools_host_prompts(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    encode(lease.application().map_or_else(Vec::new, |app| host_prompt_cards(app.pending_host_prompts())))
}

#[napi]
pub(crate) async fn tools_answer_host_prompt(data_dir: String, id: String, value: String) -> Result<()> {
    let id: u64 = id.parse().ok().filter(|id| *id > 0).ok_or_else(|| invalid("Invalid host question"))?;
    if value != host_prompts::TRUST && value != host_prompts::REJECT { return Err(invalid("Invalid host question answer")); }
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.application().ok_or_else(|| Error::from_reason("This host question is no longer waiting"))?;
    if !app.pending_host_prompts().iter().any(|entry| entry.id == id && matches!(&entry.prompt, Prompt::HostKey(_))) {
        return Err(Error::from_reason("This host question is no longer waiting"));
    }
    app.answer_host_prompt(id, &value).await.map_err(|error| operation_error("Answer host question", error))
}

fn plugin_harness(id: &str) -> Result<&'static str> {
    PLUGIN_HARNESSES.into_iter().find(|harness| *harness == id).ok_or_else(|| invalid("Unknown plugin harness"))
}

#[derive(Serialize)]
struct CapabilityView { kind: ActionKind, label: &'static str, mode: &'static str, text: Option<String> }

fn capabilities(id: &str, plugin: Option<&Plugin>) -> Vec<CapabilityView> {
    harness::capabilities(id, plugin).into_iter().map(|capability| match capability {
        Capability::Native(kind) => CapabilityView { kind, label: kind.label(), mode: "native", text: None },
        Capability::Handoff(kind, text) => CapabilityView { kind, label: kind.label(), mode: "handoff", text: Some(text) },
        Capability::Unavailable(kind, text) => CapabilityView { kind, label: kind.label(), mode: "unavailable", text: Some(text) },
    }).collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ComponentView<'a> { kind: ComponentKind, label: &'static str, name: &'a str }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DetailsView<'a> {
    components: Option<Vec<ComponentView<'a>>>,
    components_error: Option<&'a str>,
    facts: &'a [(&'static str, String)],
    warnings: &'a [String],
}

fn details_view(details: &Details) -> DetailsView<'_> {
    let components = details.components.as_ref().ok().map(|items| items.iter().map(|c| ComponentView {
        kind: c.kind, label: c.kind.label(), name: &c.name,
    }).collect());
    let components_error = details.components.as_ref().err().map(String::as_str);
    DetailsView { components, components_error, facts: &details.facts, warnings: &details.warnings }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginView<'a> {
    id: &'a str,
    name: &'a str,
    catalog: Option<&'a str>,
    version: Option<&'a str>,
    scope: Option<&'a str>,
    description: Option<&'a str>,
    publisher: Option<&'a str>,
    homepage: Option<&'a str>,
    source: Option<String>,
    installed: &'static str,
    details: Option<DetailsView<'a>>,
    capabilities: Vec<CapabilityView>,
}

fn plugin_view<'a>(id: &str, plugin: &'a Plugin) -> PluginView<'a> {
    PluginView {
        id: &plugin.id, name: &plugin.name, catalog: plugin.catalog.as_deref(), version: plugin.version.as_deref(), scope: plugin.scope.as_deref(),
        description: plugin.description.as_deref(), publisher: plugin.publisher.as_deref(), homepage: plugin.homepage.as_deref(),
        source: plugin.source.as_ref().map(ToString::to_string),
        installed: match plugin.installed {
            Installed::No => "no",
            Installed::Configured => "configured",
            Installed::Yes { enabled: Some(true) } => "enabled",
            Installed::Yes { enabled: Some(false) } => "disabled",
            Installed::Yes { enabled: None } => "installed",
        },
        details: plugin.native_details.as_ref().map(details_view),
        capabilities: capabilities(id, Some(plugin)),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListingView<'a> { harness: &'static str, label: &'static str, cwd: String, rows: Vec<PluginView<'a>>, notices: &'a [String], capabilities: Vec<CapabilityView> }

#[napi]
pub(crate) async fn tools_plugins(data_dir: String, harness: String, project: String, available: bool) -> Result<String> {
    let id = plugin_harness(&harness)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let (cwd, program) = blocking(move || {
        let cwd = plugin_cwd(&lease, &project)?;
        Ok((cwd, program(&load_config(lease.data_dir())?, id)))
    }).await?;
    let listing = if available { harness::available(id, &program, &cwd).await } else { harness::installed(id, &program, &cwd).await };
    let view = encode(ListingView {
        harness: id, label: harness_label(id), cwd: cwd.display().to_string(),
        rows: listing.rows.iter().map(|plugin| plugin_view(id, plugin)).collect(), notices: &listing.notices,
        capabilities: capabilities(id, None),
    });
    let mut listings = runtime.listings.locked();
    let key = (id, available, cwd);
    listings.retain(|(cached, _)| cached != &key);
    listings.push_back((key, listing));
    if listings.len() > MAX_PLUGIN_LISTINGS { listings.pop_front(); }
    view
}

fn find_plugin(listings: &Listings, id: &'static str, cwd: &Path, plugin: &str, scope: Option<&str>) -> Option<Plugin> {
    [false, true].into_iter()
        .filter_map(|want| listings.iter().find(|((cached, available, at), _)| *cached == id && *available == want && at == cwd))
        .flat_map(|(_, listing)| listing.rows.iter())
        .find(|row| row.id == plugin && row.scope.as_deref() == scope).cloned()
}

fn plugin_text(value: &str) -> Result<()> { if text(value, 1024) { Ok(()) } else { Err(invalid("Invalid plugin name")) } }

#[napi]
pub(crate) async fn tools_plugin_details(data_dir: String, harness: String, project: String, plugin: String, scope: Option<String>) -> Result<String> {
    let id = plugin_harness(&harness)?;
    plugin_text(&plugin)?;
    if let Some(scope) = &scope { plugin_text(scope)?; }
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let cwd = blocking(move || plugin_cwd(&lease, &project)).await?;
    let row = find_plugin(&runtime.listings.locked(), id, &cwd, &plugin, scope.as_deref()).ok_or_else(|| Error::from_reason("Refresh the plugins and try again"))?;
    encode(details_view(&harness::details(id, &row).await))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionRequest { harness: String, kind: String, target: String, scope: Option<String>, previous: Option<String> }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewView<'a> {
    id: u64, harness: &'a str, label: &'a str, kind: ActionKind, title: &'static str, operation: &'static str,
    command: String, cwd: String, effects: &'a [String], warnings: &'a [String], reload: Option<&'a str>,
}

fn plugin_action(request: ActionRequest) -> Result<(PluginAction, Option<String>)> {
    let harness = plugin_harness(&request.harness)?;
    let kind = serde_json::from_value::<ActionKind>(serde_json::Value::String(request.kind))
        .map_err(|_| invalid("Invalid plugin action"))?;
    let target = request.target.trim().to_owned();
    plugin_text(&target)?;
    if let Some(scope) = &request.scope { plugin_text(scope)?; }
    match (harness, kind, request.previous.as_deref()) {
        (OPENCODE, ActionKind::Update, Some(previous)) => plugin_text(previous)?,
        (OPENCODE, ActionKind::Update, None) => return Err(invalid("Select the existing OpenCode package to update.")),
        (_, _, Some(_)) => return Err(invalid("A previous package is only valid for an OpenCode update.")),
        (_, _, None) => {}
    }
    Ok((PluginAction { harness: harness.to_owned(), kind, target, scope: request.scope }, request.previous))
}

#[napi]
pub(crate) async fn tools_plugin_preview(data_dir: String, project: String, action: String) -> Result<String> {
    let (action, previous) = plugin_action(decode(&action)?)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    if runtime.running.load(Ordering::Acquire) { return Err(Error::from_reason("Another plugin action is running")); }
    if project.is_empty() && matches!(action.scope.as_deref(), Some("project" | "local")) {
        return Err(invalid("Choose a project before planning a project-scoped action."));
    }
    let runtime_for_preview = runtime.clone();
    let (project, preview) = blocking(move || {
        let cwd = plugin_cwd(&lease, &project)?;
        let program = program(&load_config(lease.data_dir())?, &action.harness);
        let row_identity = match (action.harness.as_str(), action.kind) {
            (AGY, kind) if kind != ActionKind::Install => Some((AGY, action.target.as_str())),
            (OPENCODE, ActionKind::Remove) => Some((OPENCODE, action.target.as_str())),
            (OPENCODE, ActionKind::Update) => previous.as_deref().map(|previous| (OPENCODE, previous)),
            _ => None,
        };
        let row = row_identity.and_then(|(id, target)| {
            find_plugin(&runtime_for_preview.listings.locked(), id, &cwd, target, action.scope.as_deref())
        });
        let preview = harness::preview_with_row(action, &program, &cwd, row).map_err(Error::from_reason)?;
        Ok((project, preview))
    }).await?;
    let id = runtime.next();
    let planned = preview.action();
    let view = encode(PreviewView {
        id, harness: &planned.harness, label: harness_label(&planned.harness), kind: planned.kind, title: planned.kind.label(),
        operation: if planned.harness == OPENCODE { "config" } else { "command" },
        command: preview.command(), cwd: preview.cwd().display().to_string(), effects: preview.effects(), warnings: preview.warnings(),
        reload: preview.reload(),
    });
    let mut plans = runtime.preview.locked();
    let now = Instant::now();
    plans.retain(|_, (at, _, _)| now.duration_since(*at) < PREVIEW_TTL);
    plans.insert(id, (now, project, preview));
    if plans.len() > MAX_PLANS { plans.pop_first(); }
    view
}

#[napi]
pub(crate) async fn tools_plugin_cancel(data_dir: String, id: u32) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    lease.tools().preview.locked().remove(&u64::from(id));
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OutcomeView { harness: String, ok: bool, summary: String, code: Option<i32>, stderr: String, reload: Option<String> }

struct Running<'a>(&'a AtomicBool);
impl Drop for Running<'_> { fn drop(&mut self) { self.0.store(false, Ordering::Release); } }

#[napi]
pub(crate) async fn tools_plugin_run(data_dir: String, id: u32) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    if runtime.running.load(Ordering::Acquire) { return Err(Error::from_reason("Another plugin action is running")); }
    let (_, project, preview) = runtime.preview.locked().remove(&u64::from(id))
        .filter(|(at, _, _)| at.elapsed() < PREVIEW_TTL)
        .ok_or_else(|| Error::from_reason("Plan the plugin action again"))?;
    if runtime.running.swap(true, Ordering::AcqRel) { return Err(Error::from_reason("Another plugin action is running")); }
    let _running = Running(&runtime.running);
    let cwd = plugin_cwd(&lease, &project)?;
    if cwd != preview.cwd() {
        return Err(Error::from_reason("The project folder changed. Plan the action again."));
    }
    let config = (preview.action().harness == AGY).then(|| load_config(lease.data_dir())).transpose()?;
    drop(lease);
    if let Some(config) = config
        && harness::agy_executable(&program(&config, AGY)).as_deref() != Ok(preview.program()) {
            return Err(Error::from_reason("The Antigravity executable changed. Plan the action again."));
        }
    let outcome = harness::run(preview).await;
    let project_only = matches!(outcome.action.scope.as_deref(), Some("project" | "local"));
    runtime.listings.locked().retain(|((harness, _, folder), _)| *harness != outcome.action.harness || project_only && folder != &cwd);
    encode(OutcomeView { harness: outcome.action.harness, ok: outcome.ok, summary: outcome.summary, code: outcome.code, stderr: outcome.stderr, reload: outcome.reload })
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
