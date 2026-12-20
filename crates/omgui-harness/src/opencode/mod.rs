pub mod mapper;
mod native;
pub(crate) mod owned;

pub use mapper::HARNESS;
pub use native::OpenCodeNative;

use crate::kit::NativeCodec;
use crate::qualification::{Os, Profile, Qualification, qualify};
use async_trait::async_trait;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Adapter, Answer, Availability, AvailabilityStatus, Capabilities, ContextDelivery, DelegationSupport, DeliveryError, Feature, HarnessModel, HarnessSession, LevelStatus, ModelSelection, ModelSwitch, Prompt, SessionConfig, SessionState, refuse_sandbox_launch, unsupported};
use omgui_util::exec;
use omgui_contracts_account::{McpServerSpec, McpTransport};
use omgui_core::{Dom, DomWriter, PatchSink, SCHEMA_VERSION, SessionMode, attr};
use omgui_core_api::NodeId;
use omgui_core_api::DecisionKind;
use omgui_util::LockExt;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Error, Result};
use mapper::{Event, Mapper};
use reqwest::{Method, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Whether an OpenCode identity enforces the startup isolation the owned launcher relies on.
/// Malformed identities are left to qualification, which reports them.
pub(crate) fn isolation_available(version: &str) -> bool {
    let Some(parsed) = exec::parse_version(version).and_then(|parsed| semver::Version::parse(&parsed).ok()) else {
        return true;
    };
    parsed.pre.is_empty() && (parsed.major, parsed.minor, parsed.patch) >= owned::MIN_ISOLATION_VERSION
}

pub const DEFAULT_URL: &str = "http://127.0.0.1:4096";
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const RESTRICTION: &str = "OpenCode shares MCP registrations by directory, not by session.";
pub(crate) const CAVEAT: &str = "OpenCode's native permission config is not guaranteed to enforce the requested access.";
const EXTERNAL_UNSUPPORTED: &str = "requires an OMGUI-owned OpenCode server";
const AUTHORIZATION: &str = "authorization";

fn base64(text: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(text.len().div_ceil(3) * 4);
    for chunk in text.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TABLE[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[n as usize & 63] as char } else { '=' });
    }
    out
}

fn protocol(what: &str, error: impl std::fmt::Display) -> Error {
    omgui_util::error::err(Errc::Protocol, format!("{what}: {error}"))
}

#[derive(Clone)]
struct Client {
    http: reqwest::Client,
    base: String,
    directory: String,
    authorization: Option<String>,
    owned: bool,
}

impl Client {
    fn new(base: &str, directory: &str) -> Self {
        Client { http: reqwest::Client::new(), base: base.trim_end_matches('/').to_owned(), directory: directory.to_owned(), authorization: None, owned: false }
    }

    fn with_password(base: &str, directory: &str, password: &str) -> Self {
        let credentials = base64(format!("opencode:{password}").as_bytes());
        Client { authorization: Some(format!("Basic {credentials}")), owned: true, ..Client::new(base, directory) }
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let request = self.http.request(method, format!("{}{path}", self.base)).header("x-opencode-directory", &self.directory);
        match &self.authorization {
            Some(value) => match reqwest::header::HeaderValue::from_str(value) {
                Ok(mut value) => {
                    value.set_sensitive(true);
                    request.header(AUTHORIZATION, value)
                }
                Err(_) => request,
            },
            None => request,
        }
    }

    async fn endpoint(&self, method: Method, path: &str, body: Option<Json>) -> Result<Response> {
        let what = format!("{method} {path}");
        let request = self.request(method, path);
        let request = match body {
            Some(body) => request.json(&body),
            None => request,
        };
        let resp = request.send().await.map_err(|e| protocol(&what, e))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        if self.owned {
            return fail(Errc::Protocol, format!("{what}: HTTP {status}"));
        }
        let body = resp.text().await.unwrap_or_default();
        let body: String = body.lines().filter(|line| {
            let lower = line.to_ascii_lowercase();
            !["password", "authorization", "basic ", "bearer ", "opencode:"].iter().any(|needle| lower.contains(needle))
        }).collect::<Vec<_>>().join("\n");
        fail(Errc::Protocol, format!("{what}: HTTP {status}: {body}"))
    }

    async fn json<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<Json>) -> Result<T> {
        self.endpoint(method, path, body).await?.json().await.map_err(|e| protocol(path, e))
    }

    async fn probe(&self, path: &str) -> reqwest::Result<(StatusCode, Json)> {
        let resp = self.request(Method::GET, path).timeout(PROBE_TIMEOUT).send().await?;
        Ok((resp.status(), resp.json().await.unwrap_or(Json::Null)))
    }
}

#[derive(Clone, Default)]
enum ProbeState {
    #[default]
    Unprobed,
    Probed { version: String, profile: Option<Profile> },
    Failed(String),
}

#[derive(Clone)]
pub struct OpenCodeAdapter {
    base: String,
    executable: Option<PathBuf>,
    probe: Arc<Mutex<ProbeState>>,
}

impl OpenCodeAdapter {
    /// An adapter for an already-running OpenCode server. Interop sessions stay restricted.
    pub fn new(base: impl Into<String>) -> Self {
        Self { base: base.into(), executable: None, probe: Arc::default() }
    }

    /// An adapter that can run a private owned server for interop sessions, using `executable` (default `opencode`).
    pub fn with_executable(executable: impl Into<PathBuf>) -> Self {
        Self { base: DEFAULT_URL.to_owned(), executable: Some(executable.into()), probe: Arc::default() }
    }

    pub fn with_base(mut self, base: impl Into<String>) -> Self {
        self.base = base.into();
        self
    }

    fn probe_state(&self) -> ProbeState {
        self.probe.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn store_probe(&self, state: ProbeState) {
        *self.probe.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = state;
    }

    fn support_for(version: &str) -> DelegationSupport {
        if !isolation_available(version) {
            let (major, minor, patch) = owned::MIN_ISOLATION_VERSION;
            return DelegationSupport::unsupported(&format!(
                "OpenCode {version} startup isolation not available; version {major}.{minor}.{patch} or newer is required"
            ));
        }
        crate::qualification::support(Os::current(), HARNESS, None, Some(version), |level: AccessLevel| Some((CAVEAT.to_owned(), level)))
    }

    fn owned_caller_qualified(&self) -> bool {
        matches!(self.probe_state(), ProbeState::Probed { version, profile: Some(profile) } if profile.caller && isolation_available(&version))
    }

    /// Probe the owned CLI independently of any external server. Always updates the cache, including failures.
    async fn probe_owned(&self, executable: &Path) -> Availability {
        let Some(exe) = exec::which(executable) else {
            let reason = format!("`{}` not found", executable.display());
            self.store_probe(ProbeState::Failed(reason.clone()));
            return Availability::unavailable(AvailabilityStatus::NotInstalled, reason);
        };
        match exec::probe_cli(&exe, &["--version"], Availability::PROBE_TIMEOUT).await {
            Ok(line) => {
                let profile = match qualify(HARNESS, None, &line) {
                    Qualification::Available(profile) => Some(profile),
                    Qualification::Unavailable(_) => None,
                };
                let version = line.trim_end_matches(['\r', '\n']).to_owned();
                self.store_probe(ProbeState::Probed { version, profile });
                Availability::ready(Some(exe), exec::parse_version(&line))
            }
            Err(error) => {
                let reason = format!("`{} --version` failed: {error}", exe.display());
                self.store_probe(ProbeState::Failed(reason.clone()));
                Availability { executable: Some(exe), ..Availability::unavailable(AvailabilityStatus::Failed, reason) }
            }
        }
    }

    async fn owned(&self, config: &SessionConfig) -> Result<owned::OwnedServer> {
        let Some(executable) = &self.executable else {
            return fail(Errc::Unsupported, "this OpenCode adapter is attached to an external server and cannot isolate an interop session");
        };
        let availability = self.probe_owned(executable).await;
        let Some(exe) = availability.executable.filter(|_| availability.status == AvailabilityStatus::Ready) else {
            let detail = availability.detail.unwrap_or_default();
            return fail(Errc::Unsupported, format!("OpenCode is not available for interop sessions: {detail}"));
        };
        match config.delegated_access {
            Some(grant) => {
                let admitted = self.delegation_support().admit(grant, config.allow_unverified)
                    .map_err(|reason| omgui_util::error::err(Errc::Unsupported, format!("target_access_unsupported: {reason}")))?;
                if admitted != config.delegated_caveat {
                    return fail(Errc::Unsupported, "target_access_unsupported: delegated access status changed");
                }
            }
            None => if !self.owned_caller_qualified() {
                return fail(Errc::Unsupported, RESTRICTION);
            },
        }
        owned::launch(config, &exe).await
    }

    async fn attach(&self, config: SessionConfig, sink: Arc<dyn PatchSink>, mapper: impl AsyncFnOnce(&Client, &DomWriter, &SessionConfig) -> Result<Mapper>) -> Result<Box<dyn HarnessSession>> {
        refuse_sandbox_launch(HARNESS, &config)?;
        if config.delegated_access.is_some() && self.executable.is_none() {
            return fail(Errc::Unsupported, "this OpenCode adapter is attached to an external server and cannot isolate an interop session");
        }
        let interop = self.executable.is_some() && (config.delegated_access.is_some() || !config.mcp_servers.is_empty());
        let owned = if interop { Some(self.owned(&config).await?) } else { None };
        self.attach_with(&config, sink, owned, mapper).await
    }

    async fn attach_with(&self, config: &SessionConfig, sink: Arc<dyn PatchSink>, mut server: Option<owned::OwnedServer>, mapper: impl AsyncFnOnce(&Client, &DomWriter, &SessionConfig) -> Result<Mapper>) -> Result<Box<dyn HarnessSession>> {
        let client = match &server {
            Some(server) => {
                client_health(&server.client).await.inspect_err(|_| server.kill_now())?;
                server.client.clone()
            }
            None => Client::new(&self.base, &config.cwd.to_string_lossy()),
        };
        let events = match client.endpoint(Method::GET, "/event", None).await {
            Ok(events) => events,
            Err(error) => { if let Some(server) = &server { server.kill_now(); } return Err(error); }
        };
        let mapper = match mapper(&client, &DomWriter::new(&*sink), config).await {
            Ok(mapper) => mapper,
            Err(error) => { if let Some(server) = &server { server.kill_now(); } return Err(error); }
        };
        if let Some(server) = &server {
            if let Err(error) = DomWriter::new(&*sink).set(mapper.root(), mapper::X_OWNED, "true") {
                server.kill_now();
                return Err(error);
            }
            if let Err(error) = register_mcp(&server.client, &config.mcp_servers).await {
                server.kill_now();
                return Err(error);
            }
            server.set_mcp(config.mcp_servers.iter().map(|s| s.name.clone()).collect());
        }
        let state = watch::Sender::new(mapper.state());
        let mode = Mutex::new(config.mode.unwrap_or(SessionMode::Normal));
        let owned = server.take().map(Arc::new);
        let inner = Arc::new(Inner { client, sink, mapper: Mutex::new(mapper), state, context: config.context.clone(), mode, failure: Mutex::default() });
        let worker = tokio::spawn(read_events(inner.clone(), events));
        Ok(Box::new(OpenCodeSession { inner, worker, owned }))
    }
}

async fn register_mcp(client: &Client, servers: &[McpServerSpec]) -> Result<()> {
    for server in servers {
        let config = match &server.transport {
            McpTransport::Http { url, headers } => json!({ "type": "remote", "url": url, "headers": headers }),
            McpTransport::Stdio { command, args, env } => {
                json!({ "type": "local", "command": std::iter::once(command).chain(args).collect::<Vec<_>>(), "environment": env })
            }
        };
        client.endpoint(Method::POST, "/mcp", Some(json!({ "name": server.name, "config": config }))).await?;
    }
    Ok(())
}

async fn client_health(client: &Client) -> Result<()> {
    client.endpoint(Method::GET, "/global/health", None).await.map(drop)
}

fn resumed(dom: &Dom) -> Result<Mapper> {
    let mapper = Mapper::from_dom(dom)?;
    if mapper.native_id().is_empty() {
        return fail(Errc::Parse, "the session has no OpenCode native_id");
    }
    Ok(mapper)
}

#[async_trait]
impl Adapter for OpenCodeAdapter {
    fn harness(&self) -> &'static str {
        HARNESS
    }

    async fn availability(&self) -> Availability {
        if let Some(executable) = &self.executable {
            return self.probe_owned(executable).await;
        }
        let directory = std::env::current_dir().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default();
        let client = Client::new(&self.base, &directory);
        let base = &client.base;
        let unreachable = |error: reqwest::Error| {
            let reason = match error.is_connect() || error.is_timeout() {
                true => format!("no OpenCode server at {base}; start `opencode serve`"),
                false => format!("no OpenCode server at {base} (start `opencode serve`): {error}"),
            };
            Availability::unavailable(AvailabilityStatus::Unreachable, reason)
        };
        let ready = |version: Option<String>| Availability { detail: Some(version.clone().unwrap_or_else(|| base.clone())), ..Availability::ready(None, version) };
        match client.probe("/global/health").await {
            Err(error) => unreachable(error),
            Ok((status, health)) if status.is_success() => ready(health.get("version").and_then(Json::as_str).map(str::to_owned)),
            Ok(_) => match client.probe("/config/providers").await {
                Err(error) => unreachable(error),
                Ok((status, _)) if status.is_success() => ready(None),
                Ok((status, _)) => Availability::unavailable(AvailabilityStatus::Incompatible, format!("the server at {base} answered HTTP {status}")),
            },
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::builder()
            .schema(SCHEMA_VERSION)
            .features(&[Feature::Fork, Feature::Rewind, Feature::Compaction, Feature::Subagents, Feature::PlanMode])
            .model_switch(ModelSwitch::PerTurn)
            .decisions(&[DecisionKind::Approval, DecisionKind::Question])
            .context(&[ContextDelivery::SystemPrompt])
            .mcp_servers()
            .import()
            .export()
            .build()
    }

    fn can_be_delegation_target(&self) -> bool {
        if self.executable.is_none() || Os::current() == Os::Other {
            return false;
        }
        match self.probe_state() {
            ProbeState::Unprobed => true,
            ProbeState::Failed(_) => false,
            ProbeState::Probed { .. } => !self.delegation_support().allowed(true).is_empty(),
        }
    }

    fn delegation_access(&self) -> &'static [AccessLevel] {
        if self.executable.is_none() {
            return &[];
        }
        match self.probe_state() {
            ProbeState::Probed { version, profile: Some(profile) } if isolation_available(&version) => profile.target,
            _ => &[],
        }
    }

    fn delegation_support(&self) -> DelegationSupport {
        if self.executable.is_none() {
            return DelegationSupport::unsupported(EXTERNAL_UNSUPPORTED);
        }
        match self.probe_state() {
            ProbeState::Unprobed => DelegationSupport::unsupported("not probed"),
            ProbeState::Failed(reason) => DelegationSupport::unsupported(&reason),
            ProbeState::Probed { version, .. } => Self::support_for(&version),
        }
    }

    fn delegation_reason(&self) -> Option<String> {
        if self.executable.is_none() {
            return Some(EXTERNAL_UNSUPPORTED.to_owned());
        }
        match self.probe_state() {
            ProbeState::Unprobed if Os::current() == Os::Other => qualify(HARNESS, None, "").unavailable().map(str::to_owned),
            ProbeState::Unprobed => None,
            ProbeState::Failed(reason) => Some(reason),
            ProbeState::Probed { version, .. } => {
                let support = Self::support_for(&version);
                let all_unsupported = support.0.iter().all(|status| matches!(status, LevelStatus::Unsupported { .. }));
                all_unsupported.then(|| {
                    support.0.into_iter().find_map(|status| match status {
                        LevelStatus::Unsupported { reason } => Some(reason),
                        _ => None,
                    })
                }).flatten()
            }
        }
    }

    fn interop_restriction(&self) -> Option<&'static str> {
        (self.executable.is_none() || matches!(self.probe_state(), ProbeState::Failed(_))).then_some(RESTRICTION)
    }

    fn caller_restriction(&self) -> Option<&'static str> {
        if !self.owned_caller_qualified() {
            return Some(RESTRICTION);
        }
        None
    }

    fn launch_review(&self, cwd: &Path) -> Result<Vec<omgui_contracts_harness::LaunchReviewFile>> {
        crate::launch_review::review(cwd, owned::STARTUP_FILES)
    }

    async fn ensure_capabilities(&self) {
        if let Some(executable) = &self.executable {
            let _ = self.probe_owned(executable).await;
        }
    }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        if !config.host_tools.is_empty() || !config.disabled_tools.is_empty() {
            return Err(unsupported(HARNESS, "host tools or disabled tools"));
        }
        // Owned servers register MCP again after health in `attach_with`; external servers register here.
        let external = self.executable.is_none();
        self.attach(config, sink, async move |client: &Client, w: &DomWriter, start: &SessionConfig| {
            let native = client.json(Method::POST, "/session", Some(json!({}))).await?;
            if external {
                register_mcp(client, &start.mcp_servers).await?;
            }
            Mapper::start(w, start, native)
        })
        .await
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let mut mapper = resumed(dom)?;
        self.attach(config, sink, async move |client: &Client, w: &DomWriter, config: &SessionConfig| {
            client.endpoint(Method::GET, &format!("/session/{}", mapper.native_id()), None).await?;
            mapper.cancel_turn(w)?;
            if let Some(model) = config.model.as_deref() { mapper.set_model(w, model)?; }
            Ok(mapper)
        })
        .await
    }

    fn prepare_fork(&self, dom: &Dom) -> Result<Vec<omgui_core::Draft>> {
        if dom.root().is_some_and(|root| root.attr(mapper::X_OWNED).is_some()) {
            return fail(Errc::Unsupported, "forking an owned OpenCode session is not supported");
        }
        Ok(Vec::new())
    }

    async fn fork(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        if dom.root().is_some_and(|root| root.attr(mapper::X_OWNED).is_some()) {
            return fail(Errc::Unsupported, "forking an owned OpenCode session is not supported");
        }
        let mut mapper = resumed(dom)?;
        self.attach(config, sink, async move |client: &Client, w: &DomWriter, _: &SessionConfig| {
            let native: Json = client.json(Method::POST, &format!("/session/{}/fork", mapper.native_id()), Some(json!({}))).await?;
            let Some(id) = native.get("id").and_then(Json::as_str) else { return fail(Errc::Protocol, "the fork response has no id") };
            mapper.set_native_id(w, id)?;
            mapper.cancel_turn(w)?;
            Ok(mapper)
        })
        .await
    }

    fn import(&self, path: &Path, sink: &dyn PatchSink) -> Result<()> {
        OpenCodeNative::import(path, sink)
    }

    fn export(&self, dom: &Dom, path: &Path) -> Result<()> {
        OpenCodeNative::export(dom, path)
    }
}

struct Inner {
    client: Client,
    sink: Arc<dyn PatchSink>,
    mapper: Mutex<Mapper>,
    state: watch::Sender<SessionState>,
    context: Option<String>,
    mode: Mutex<SessionMode>,
    failure: Mutex<Option<String>>,
}

impl Inner {
    fn path(&self, endpoint: &str) -> String {
        format!("/session/{}/{endpoint}", self.mapper.locked().native_id())
    }

    fn write<T>(&self, f: impl FnOnce(&mut Mapper, &DomWriter) -> Result<T>) -> Result<T> {
        let mut mapper = self.mapper.locked();
        let result = f(&mut mapper, &DomWriter::new(&*self.sink));
        crate::kit::engine::publish(&self.state, mapper.state());
        result
    }

    fn model(model: &str) -> Result<Json> {
        let Some((provider, model)) = omgui_settings::models::selector::ModelRef::split(model) else { return fail(Errc::InvalidArgument, "the model must be provider/model") };
        Ok(json!({ "providerID": provider, "modelID": model }))
    }

    fn event(&self, data: &str) {
        match serde_json::from_str::<Event>(data) {
            Ok(event) => {
                if let Err(error) = self.write(|mapper, w| mapper.apply_event(w, event)) {
                    tracing::error!(%error, "OpenCode event mapping failed");
                }
            }
            Err(error) => tracing::warn!("undecodable OpenCode event: {error}: {data}"),
        }
    }
}

async fn read_events(inner: Arc<Inner>, mut events: Response) {
    let (mut buf, mut data) = (Vec::new(), None::<String>);
    let reason = loop {
        let chunk = match events.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break "the OpenCode event stream ended".to_owned(),
            Err(error) => break format!("the OpenCode event stream failed: {}", error.without_url()),
        };
        buf.extend_from_slice(&chunk);
        let mut start = 0;
        while let Some(end) = buf[start..].iter().position(|b| *b == b'\n') {
            let line = &buf[start..start + end];
            start += end + 1;
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() {
                if let Some(data) = data.take() {
                    inner.event(&data);
                }
            } else if let Some(value) = if line == b"data" { Some(&b""[..]) } else { line.strip_prefix(b"data:") } {
                let value = String::from_utf8_lossy(value.strip_prefix(b" ").unwrap_or(value));
                match &mut data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(&value);
                    }
                    None => data = Some(value.into_owned()),
                }
            }
        }
        buf.drain(..start);
    };
    *inner.failure.locked() = Some(reason);
    crate::kit::engine::publish(&inner.state, SessionState::Closed);
    if let Err(error) = inner.write(Mapper::cancel_turn) {
        tracing::warn!(%error, "could not settle the OpenCode journal after losing its event stream");
    }
}

struct OpenCodeSession {
    inner: Arc<Inner>,
    worker: JoinHandle<()>,
    owned: Option<Arc<owned::OwnedServer>>,
}

impl Drop for OpenCodeSession {
    fn drop(&mut self) {
        self.worker.abort();
        if let Some(owned) = &self.owned {
            owned.kill_now();
        }
    }
}

impl OpenCodeSession {
    fn open(&self) -> Result<&Inner> {
        if self.state() == SessionState::Closed { fail(Errc::Closed, "the session is closed") } else { Ok(&self.inner) }
    }

    fn idle(&self) -> Result<()> {
        if self.state() == SessionState::Idle { Ok(()) } else { fail(Errc::Busy, "a turn is running") }
    }
}

#[async_trait]
impl HarnessSession for OpenCodeSession {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        self.send_with_delivery(prompt).await.map_err(DeliveryError::into_error)
    }

    async fn send_with_delivery(&self, prompt: Prompt) -> Result<(), DeliveryError> {
        use DeliveryError::{Rejected, Uncertain};
        let inner = self.open().map_err(Rejected)?;
        let id = native::ascending("msg", omgui_util::time::now_ms());
        let mut parts = vec![json!({ "type": "text", "text": prompt.model_text() })];
        for attachment in &prompt.attachments {
            let Ok(url) = reqwest::Url::from_file_path(&attachment.path) else {
                return Err(Rejected(omgui_util::error::err(Errc::InvalidArgument, "an attachment needs an absolute file path")));
            };
            let filename = attachment.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            parts.push(json!({ "type": "file", "url": url.as_str(), "filename": filename, "mime": attachment.mime.as_deref().unwrap_or("application/octet-stream") }));
        }
        let mut body = json!({ "messageID": id });
        body["parts"] = Json::Array(parts);
        if let Some(context) = &inner.context {
            body["system"] = json!(context);
        }
        if *inner.mode.locked() == SessionMode::Plan {
            body["agent"] = json!("plan");
        }
        let turn = inner.write(|mapper, w| {
            if let Some(model) = mapper.model() {
                body["model"] = Inner::model(model)?;
            }
            mapper.begin_turn(w, &id, &prompt)
        }).map_err(Rejected)?;
        if let Err(error) = inner.client.endpoint(Method::POST, &inner.path("prompt_async"), Some(body)).await {
            inner.write(|mapper, w| mapper.fail_turn(w, turn, &error.message)).map_err(Uncertain)?;
            return Err(Uncertain(error));
        }
        Ok(())
    }

    async fn interrupt(&self) -> Result<()> {
        let inner = self.open()?;
        if self.state() == SessionState::Idle {
            return Ok(());
        }
        inner.client.endpoint(Method::POST, &inner.path("abort"), None).await?;
        inner.write(|mapper, w| mapper.cancel_turn(w))
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        let inner = self.open()?;
        let reply = inner.mapper.locked().plan_reply(decision, &answer)?;
        if let Some(reply) = reply {
            inner.client.endpoint(Method::POST, &reply.path, reply.body).await?;
        }
        inner.write(|mapper, w| mapper.record_answer(w, decision, &answer))
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        if selection.role.is_some() {
            return Err(unsupported(HARNESS, "model roles"));
        }
        if !selection.model.contains('/') {
            return fail(Errc::InvalidArgument, "the model must be provider/model");
        }
        self.idle()?;
        self.inner.write(|mapper, w| mapper.set_model(w, &selection.model))
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        let providers: Json = self.inner.client.json(Method::GET, "/config/providers", None).await?;
        let providers = providers.get("providers").and_then(Json::as_array).into_iter().flatten();
        let providers = providers.filter_map(|provider| Some((provider.get("id")?.as_str()?, provider.get("models")?.as_object()?)));
        let models = providers.flat_map(|(provider, models)| {
            models.iter().map(move |(key, model)| {
                let id = model.get("id").and_then(Json::as_str).unwrap_or(key);
                let name = model.get("name").and_then(Json::as_str).unwrap_or(id).to_owned();
                HarnessModel { id: format!("{provider}/{id}"), name, provider: provider.to_owned(), efforts: Vec::new() }
            })
        });
        Ok(models.collect())
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        self.idle()?;
        *self.inner.mode.locked() = mode;
        self.inner.write(|mapper, w| w.set(mapper.root(), attr::MODE, mode))
    }

    async fn compact(&self, instructions: Option<String>) -> Result<()> {
        if instructions.is_some() {
            return Err(unsupported(HARNESS, "custom compaction instructions"));
        }
        let Some(body) = self.inner.mapper.locked().model().map(Inner::model).transpose()? else {
            return fail(Errc::InvalidArgument, "no provider/model is selected");
        };
        self.inner.client.endpoint(Method::POST, &self.inner.path("summarize"), Some(body)).await.map(drop)
    }

    fn harness(&self) -> &'static str {
        HARNESS
    }

    fn state(&self) -> SessionState {
        *self.inner.state.borrow()
    }

    fn disconnect_reason(&self) -> Option<String> { self.inner.failure.locked().clone() }

    async fn wait_closed(&self) {
        let _ = self.inner.state.subscribe().wait_for(|state| *state == SessionState::Closed).await;
    }

    async fn wait_idle(&self) -> Result<()> {
        let mut state = self.inner.state.subscribe();
        if state.wait_for(|s| matches!(s, SessionState::Idle | SessionState::Closed)).await.is_ok_and(|s| *s == SessionState::Idle) {
            Ok(())
        } else {
            fail(Errc::Closed, "the session is closed")
        }
    }

    async fn shutdown(&self) -> Result<()> {
        crate::kit::engine::publish(&self.inner.state, SessionState::Closed);
        self.worker.abort();
        if let Some(owned) = &self.owned {
            owned.shutdown().await;
        }
        Ok(())
    }
}
