use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use omgui_base_api::surface::SurfaceUri;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Context, Errc, Error, OrCode, Result, fail};
use omgui_exec::exec::{self, StderrTail};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation, JsonObject, ReadResourceRequestParams, Resource,
    ResourceContents, Tool,
};
use rmcp::service::{NotificationContext, RunningService};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{ClientHandler, Peer, RoleClient, ServiceExt};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::Filter;
use crate::spec::ServerSpec;
use omgui_account_api::McpTransport;

const STDERR_DRAIN: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
}

impl Backoff {
    fn delay(&self, attempt: u32) -> Duration {
        self.initial.saturating_mul(1 << attempt.min(16)).min(self.max)
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub backoff: Backoff,
    pub connect_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        let backoff = Backoff { initial: Duration::from_millis(500), max: Duration::from_secs(30) };
        Self { backoff, connect_timeout: Duration::from_secs(30) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    Running,
    Stopped,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Status { server: String, status: Status },
    ToolsChanged { server: String },
    ResourcesChanged { server: String },
    Removed { server: String },
}

#[derive(Clone, Debug)]
pub struct ServerView {
    pub spec: ServerSpec,
    pub status: Status,
    pub tools: Vec<ToolView>,
}

#[derive(Clone, Debug)]
pub struct ToolView {
    pub tool: Tool,
    pub allowed: bool,
}

pub fn surface_uri(resource: &Resource) -> Option<SurfaceUri> {
    resource.uri.parse().ok()
}

pub(crate) fn unknown(name: &str) -> Error {
    omgui_util_api::error::err(Errc::NotFound, format!("no server named `{name}`"))
}

pub(crate) fn taken(name: &str) -> Error {
    omgui_util_api::error::err(Errc::AlreadyExists, format!("a server named `{name}` already exists"))
}

fn service_failed(server: &str) -> impl FnOnce(rmcp::ServiceError) -> Error {
    move |e| omgui_util_api::error::err(Errc::Protocol, format!("server `{server}`: {e}"))
}

#[derive(Clone)]
pub struct Manager {
    inner: Arc<Inner>,
}

struct Inner {
    servers: Mutex<BTreeMap<String, Entry>>,
    events: broadcast::Sender<Event>,
    options: Options,
    http: reqwest::Client,
}

struct Entry {
    spec: Arc<ServerSpec>,
    shared: Arc<Shared>,
    run: Option<(DropGuard, JoinHandle<()>)>,
}

impl Entry {
    fn start(&mut self, owner: &Inner) {
        if !self.spec.enabled { Arc::make_mut(&mut self.spec).enabled = true; }
        if self.run.as_ref().is_some_and(|(_, task)| !task.is_finished()) { return; }
        let stop = CancellationToken::new();
        let run = self.shared.clone().supervise(self.spec.clone(), owner.http.clone(), owner.options.clone(), stop.clone());
        self.run = Some((stop.drop_guard(), tokio::spawn(run)));
    }

    fn cancel(&mut self) -> Option<JoinHandle<()>> {
        self.run.take().map(|(_, task)| task)
    }
}

struct Shared {
    name: String,
    status: watch::Sender<Status>,
    peer: Mutex<Option<Peer<RoleClient>>>,
    tools: Mutex<Arc<[Tool]>>,
    events: broadcast::Sender<Event>,
}

impl Shared {
    fn set_status(&self, status: Status) {
        self.status.send_replace(status.clone());
        let _ = self.events.send(Event::Status { server: self.name.clone(), status });
    }

    fn peer(&self) -> Result<Peer<RoleClient>> {
        self.peer.locked().clone().ok_or_else(|| omgui_util_api::error::err(Errc::Closed, format!("server `{}` isn't running", self.name)))
    }
}

impl ClientHandler for Shared {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(ClientCapabilities::default(), Implementation::new("omgui", env!("CARGO_PKG_VERSION")))
    }

    async fn on_tool_list_changed(&self, context: NotificationContext<RoleClient>) {
        match context.peer.list_all_tools().await {
            Ok(tools) => {
                *self.tools.locked() = tools.into();
                let _ = self.events.send(Event::ToolsChanged { server: self.name.clone() });
            }
            Err(e) => tracing::warn!(server = self.name, "relisting tools: {e}"),
        }
    }

    async fn on_resource_list_changed(&self, _context: NotificationContext<RoleClient>) {
        let _ = self.events.send(Event::ResourcesChanged { server: self.name.clone() });
    }
}

impl Manager {
    pub fn new(options: Options) -> Result<Self> {
        Ok(Self::with_http(options, http_client()?))
    }

    pub(crate) fn with_http(options: Options, http: reqwest::Client) -> Self {
        Self { inner: Arc::new(Inner { servers: Mutex::default(), events: broadcast::Sender::new(256), options, http }) }
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    pub fn add(&self, spec: impl Into<Arc<ServerSpec>>) -> Result<()> {
        let spec = spec.into();
        spec.validate()?;
        self.insert(spec)
    }

    fn insert(&self, spec: Arc<ServerSpec>) -> Result<()> {
        let mut servers = self.inner.servers.locked();
        let std::collections::btree_map::Entry::Vacant(slot) = servers.entry(spec.name.clone()) else {
            return Err(taken(&spec.name));
        };
        let shared = Arc::new(Shared {
            name: spec.name.clone(),
            status: watch::Sender::new(Status::Stopped),
            peer: Mutex::default(),
            tools: Mutex::new(Arc::new([])),
            events: self.inner.events.clone(),
        });
        let mut entry = Entry { spec, shared, run: None };
        if entry.spec.enabled { entry.start(&self.inner); }
        slot.insert(entry);
        Ok(())
    }

    pub async fn remove(&self, name: &str) -> Result<ServerSpec> {
        self.remove_if_present(name).await.map(Arc::unwrap_or_clone).ok_or_else(|| unknown(name))
    }

    pub(crate) async fn remove_if_present(&self, name: &str) -> Option<Arc<ServerSpec>> {
        let mut entry = self.inner.servers.locked().remove(name)?;
        if let Some(task) = entry.cancel() { let _ = task.await; }
        let _ = self.inner.events.send(Event::Removed { server: name.to_owned() });
        Some(entry.spec)
    }

    pub async fn replace(&self, name: &str, spec: impl Into<Arc<ServerSpec>>) -> Result<()> {
        let spec = spec.into();
        spec.validate()?;
        if spec.name != name && self.inner.servers.locked().contains_key(&spec.name) {
            return Err(taken(&spec.name));
        }
        self.remove_if_present(name).await;
        self.insert(spec)
    }

    pub fn start(&self, name: &str) -> Result<()> {
        self.inner.servers.locked().get_mut(name).ok_or_else(|| unknown(name))?.start(&self.inner);
        Ok(())
    }

    pub async fn stop(&self, name: &str) -> Result<()> {
        let run = self.inner.servers.locked().get_mut(name).map(|entry| {
            if entry.spec.enabled { Arc::make_mut(&mut entry.spec).enabled = false; }
            entry.cancel()
        }).ok_or_else(|| unknown(name))?;
        if let Some(task) = run { let _ = task.await; }
        Ok(())
    }

    pub async fn restart(&self, name: &str) -> Result<()> {
        self.stop(name).await?;
        self.start(name)
    }

    pub async fn shutdown(&self) {
        let tasks: Vec<_> = self.inner.servers.locked().values_mut().filter_map(Entry::cancel).collect();
        for task in tasks {
            let _ = task.await;
        }
    }

    pub fn specs(&self) -> Vec<ServerSpec> {
        self.inner.servers.locked().values().map(|entry| (*entry.spec).clone()).collect()
    }

    pub fn status(&self, name: &str) -> Option<Status> {
        self.shared(name).ok().map(|shared| shared.status.borrow().clone())
    }

    pub fn watch(&self, name: &str) -> Option<watch::Receiver<Status>> {
        self.shared(name).ok().map(|shared| shared.status.subscribe())
    }

    pub(crate) fn running_names(&self) -> Vec<String> {
        self.inner.servers.locked().values()
            .filter(|entry| *entry.shared.status.borrow() == Status::Running)
            .map(|entry| entry.spec.name.clone())
            .collect()
    }

    pub fn catalog<R>(&self, project: impl Fn(&ServerSpec, Status, Arc<[Tool]>) -> R) -> Vec<R> {
        let snapshots: Vec<_> = self.inner.servers.locked().values().map(|entry| {
            let tools = entry.shared.tools.locked().clone();
            let status = entry.shared.status.borrow().clone();
            (entry.spec.clone(), status, tools)
        }).collect();
        snapshots.into_iter().map(|(spec, status, tools)| project(&spec, status, tools)).collect()
    }

    pub fn view(&self, filter: &Filter) -> Vec<ServerView> {
        self.catalog(|spec, status, tools| {
            let tools = tools.iter().map(|tool| ToolView { allowed: filter(&spec.name, &tool.name), tool: tool.clone() });
            ServerView { spec: spec.clone(), status, tools: tools.collect() }
        })
    }

    pub fn tools(&self, server: &str, filter: &Filter) -> Result<Vec<Tool>> {
        let tools = self.shared(server)?.tools.locked().clone();
        Ok(tools.iter().filter(|tool| filter(server, &tool.name)).cloned().collect())
    }

    pub async fn call_tool(&self, server: &str, tool: &str, arguments: Option<JsonObject>, filter: &Filter) -> Result<CallToolResult> {
        if !filter(server, tool) {
            return fail(Errc::PermissionDenied, format!("tool `{tool}` of server `{server}` isn't allowed here"));
        }
        let mut params = CallToolRequestParams::new(tool.to_owned());
        params.arguments = arguments;
        self.shared(server)?.peer()?.call_tool(params).await.map_err(service_failed(server))
    }

    pub async fn list_resources(&self, server: &str) -> Result<Vec<Resource>> {
        let peer = self.shared(server)?.peer()?;
        if peer.peer_info().is_some_and(|info| info.capabilities.resources.is_none()) {
            return Ok(Vec::new());
        }
        peer.list_all_resources().await.map_err(service_failed(server))
    }

    pub async fn read_resource(&self, server: &str, uri: &str) -> Result<Vec<ResourceContents>> {
        let read = self.shared(server)?.peer()?.read_resource(ReadResourceRequestParams::new(uri)).await;
        Ok(read.map_err(service_failed(server))?.contents)
    }

    pub async fn surfaces(&self, server: &str) -> Result<Vec<(SurfaceUri, Resource)>> {
        self.map_surfaces(server, |uri, resource| (uri, resource)).await
    }

    pub(crate) async fn map_surfaces<T>(&self, server: &str, map: impl Fn(SurfaceUri, Resource) -> T) -> Result<Vec<T>> {
        let resources = self.list_resources(server).await?;
        Ok(resources.into_iter().filter_map(|resource| Some(map(surface_uri(&resource)?, resource))).collect())
    }

    pub async fn probe(&self, spec: &ServerSpec) -> Result<Vec<Tool>> {
        spec.validate()?;
        let (mut service, _) = connect(spec, (), &self.inner.http, self.inner.options.connect_timeout).await?;
        let tools = service.list_all_tools().await;
        let _ = service.close().await;
        tools.map_err(service_failed(&spec.name))
    }

    fn shared(&self, server: &str) -> Result<Arc<Shared>> {
        self.inner.servers.locked().get(server).map(|entry| entry.shared.clone()).ok_or_else(|| unknown(server))
    }
}

impl Shared {
    async fn supervise(self: Arc<Self>, spec: Arc<ServerSpec>, http: reqwest::Client, options: Options, stop: CancellationToken) {
        let mut attempt = 0;
        loop {
            self.set_status(Status::Starting);
            let connecting = connect(&spec, self.clone(), &http, options.connect_timeout);
            let Some(connected) = stop.run_until_cancelled(connecting).await else { break };
            let failure = match connected {
                Ok(connection) => {
                    let started = Instant::now();
                    let Some(message) = self.run_service(connection, &stop).await else { break };
                    if started.elapsed() >= options.backoff.max {
                        attempt = 0;
                    }
                    message
                }
                Err(e) => e.message,
            };
            self.set_status(Status::Error(failure));
            let delay = options.backoff.delay(attempt);
            attempt = attempt.saturating_add(1);
            tracing::info!(server = spec.name, "restarting in {delay:?}");
            if stop.run_until_cancelled(tokio::time::sleep(delay)).await.is_none() { break; }
        }
        self.set_status(Status::Stopped);
    }

    async fn run_service(&self, (mut service, stderr): Connection<Arc<Self>>, stop: &CancellationToken) -> Option<String> {
        let listed = stop.run_until_cancelled(service.list_all_tools()).await;
        let Some(Ok(tools)) = listed else {
            let _ = service.close().await;
            return listed?.err().map(|error| format!("listing tools: {error}"));
        };
        *self.tools.locked() = tools.into();
        *self.peer.locked() = Some(service.peer().clone());
        self.set_status(Status::Running);

        let cancel = service.cancellation_token();
        let mut waiting = std::pin::pin!(service.waiting());
        let exited = stop.run_until_cancelled(&mut waiting).await.map(drop);
        if exited.is_none() {
            cancel.cancel();
            let _ = waiting.await;
        }
        *self.peer.locked() = None;
        *self.tools.locked() = Arc::new([]);
        exited?;
        Some(match last_line(stderr).await {
            Some(line) => format!("the server exited: {line}"),
            None => "the server closed the connection".to_owned(),
        })
    }
}

type Connection<H> = (RunningService<RoleClient, H>, Option<StderrTail>);

async fn last_line(stderr: Option<StderrTail>) -> Option<String> {
    let stderr = stderr?;
    let _ = tokio::time::timeout(STDERR_DRAIN, stderr.closed()).await;
    stderr.last_nonempty()
}

async fn connect<H: ClientHandler>(spec: &ServerSpec, handler: H, http: &reqwest::Client, timeout: Duration) -> Result<Connection<H>> {
    let failed = |message: String| omgui_util_api::error::err(Errc::Io, format!("couldn't connect to `{}`: {message}", spec.name));
    let (serving, stderr) = match &spec.transport {
        McpTransport::Stdio { command: program, args, env } => {
            let mut command = exec::command_with_env(std::path::Path::new(program), env.iter());
            command.args(args);
            let spawn_error = |e| failed(format!("can't run `{program}`: {e}"));
            let mut command = exec::track_job(command, format!("MCP: {}", spec.name)).map_err(spawn_error)?.wrapped();
            crate::platform::tree(&mut command);
            let (transport, stderr) = TokioChildProcess::builder(command).stderr(Stdio::piped()).spawn().map_err(spawn_error)?;
            let stderr = stderr.map(|s| {
                let server = spec.name.clone();
                StderrTail::spawn_filtered(s, 20, move |line| {
                    tracing::debug!(server, "stderr: {}", String::from_utf8_lossy(line).trim_end());
                    true
                })
            });
            (tokio::time::timeout(timeout, handler.serve(transport)).await, stderr)
        }
        McpTransport::Http { url, headers } => {
            let headers = headers.iter().map(|(key, value)| crate::spec::client_header(key, value)).collect::<Result<_>>()?;
            let config = StreamableHttpClientTransportConfig::with_uri(url.as_str()).custom_headers(headers);
            let transport = StreamableHttpClientTransport::with_client(http.clone(), config);
            (tokio::time::timeout(timeout, handler.serve(transport)).await, None)
        }
    };
    match serving {
        Ok(Ok(service)) => Ok((service, stderr)),
        Ok(Err(e)) => Err(failed(match last_line(stderr).await {
            Some(last) => format!("{e}: {last}"),
            None => e.to_string(),
        })),
        Err(_) => fail(Errc::Timeout, format!("couldn't connect to `{}`: no handshake within {timeout:?}", spec.name)),
    }
}

fn http_client() -> Result<reqwest::Client> {
    let mut tls = omgui_tls::client_config()?;
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let builder = reqwest::Client::builder().tls_backend_preconfigured(tls).pool_max_idle_per_host(0);
    builder.redirect(reqwest::redirect::Policy::none()).build().or_code(Errc::Internal).context("building the HTTP client")
}

#[cfg(test)]
mod tests;
