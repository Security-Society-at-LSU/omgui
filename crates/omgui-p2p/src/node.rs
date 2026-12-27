use crate::auth::{Clock, GrantInfo, GrantService};
use crate::discovery::{Availability, NearbyPeer};
use crate::peers_db::{PeerDirectory, PeerInfo};
use crate::protocols::extra::{AddedProtocol, ProtocolHandler};
use crate::protocols::folder::SharedFolder;
use crate::protocols::session::{RemoteSession, RemoteView};
use crate::protocols::{PROTOCOLS, ProtocolState, ResourceLimits, Router, control, extra, session};
use crate::sessions::{Library, Sessions};
use crate::transport::{Connection, Net, Stream, TransportKind, availability, parse_peer};
use crate::wire::{self, Control, GrantDelivery, GrantRevocation, Hello, ProtocolVersion};
use crate::{NetdSlot, NodeId};
use omgui_bus::SessionWriter;
use omgui_base_api::surface::SurfaceUri;
use omgui_id::PublicKey;
use omgui_settings_api::{DEFAULT_PORT, TailscaleMode, TailscaleSettings};
use omgui_bus_api::trust::{Action, Authority, GrantId, GrantSpec, IssuedRecord, KeySource, Resource, Scope};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Context, Errc, Error, Result, fail};
use omgui_exec::program::which;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

pub fn resource_label(resource: &Resource) -> String {
    match resource {
        Resource::FutureSessions { .. } => "Every future session".into(),
        Resource::Project { id } => format!("Project {id}"),
        Resource::Folder { path } => format!("Folder {path}"),
        Resource::Sandbox => "Sandbox on this node".into(),
        Resource::Ssh { host } => format!("SSH {host}"),
        Resource::Surface { uri } => format!("Surface {uri}"),
        Resource::Session { id } => format!("Session {id}"),
        Resource::Prompt { session, turn } => format!("Prompt {} of session {session}", turn.0),
    }
}

const CALL_TIMEOUT: Duration = Duration::from_secs(5);

pub fn local_protocols() -> Vec<String> { PROTOCOLS.iter().map(|(label, _)| String::from_utf8_lossy(label).into_owned()).collect() }

pub fn data_dir(app_data: &Path) -> PathBuf { app_data.join("node") }

#[derive(Clone, Debug)]
pub struct NodeConfig {
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    pub netd: NetdSlot,
    pub mdns: bool,
    pub tailscale: TailscaleSettings,
    pub tsnet_dir: PathBuf,
    pub name: String,
    pub app_version: String,
    pub presence_interval: Duration,
    pub renew_margin_ms: i64,
    pub limits: ResourceLimits,
}

impl NodeConfig {
    pub fn new(data_dir: impl Into<PathBuf>, name: impl Into<String>, app_version: impl Into<String>) -> Self {
        let data_dir = data_dir.into();
        Self {
            tsnet_dir: data_dir.join("tsnet"),
            data_dir,
            bind: SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_PORT)),
            netd: NetdSlot::default(),
            mdns: true,
            tailscale: omgui_settings_api::DEFAULT_TAILSCALE,
            name: name.into(),
            app_version: app_version.into(),
            presence_interval: Duration::from_secs(30),
            renew_margin_ms: 3 * 60_000,
            limits: ResourceLimits::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Stopped,
    Starting,
    Listening { udp: Vec<SocketAddr>, tcp: SocketAddr },
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "state")]
pub enum BuiltinTailscaleState {
    #[default]
    Stopped,
    Starting,
    NeedsLogin { auth_url: Option<String> },
    Running { ip4: Option<String>, ip6: Option<String>, dns_name: Option<String>, tailnet: Option<String> },
    Error { error: String },
}

#[derive(Clone, Debug)]
pub struct NodeStatus {
    pub key: NodeId,
    pub name: String,
    pub app_version: String,
    pub key_source: KeySource,
    pub endpoint: Endpoint,
    pub mdns: Availability,
    pub tailscale: Availability,
    pub builtin_tailscale: BuiltinTailscaleState,
}

#[derive(Clone, Debug)]
pub enum NodeEvent {
    Changed,
    TailscaleChanged,
    PromptRequested { peer: NodeId, session: String, origin: Weak<SessionWriter>, text: String },
    AnswerRequested { peer: NodeId, session: String, origin: Weak<SessionWriter>, decision: omgui_core_api::NodeId, values: Vec<String>, reason: Option<String> },
}

#[derive(Clone)]
pub struct Node(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    pub(crate) config: NodeConfig,
    key: NodeId,
    pub(crate) peers: Mutex<PeerDirectory>,
    pub(crate) grants: GrantService,
    pub(crate) protocols: Arc<ProtocolState>,
    pub(crate) sessions: Sessions,
    remote: Mutex<HashMap<NodeId, Vec<RemoteSession>>>,
    net: Mutex<Option<Arc<Net>>>,
    state: Mutex<State>,
    tailscale: tokio::sync::Mutex<TailscaleSettings>,
    events: broadcast::Sender<NodeEvent>,
    answer_guard: Mutex<Option<crate::protocols::extra::AnswerGuard>>,
}

struct State {
    status: NodeStatus,
    added: Vec<AddedProtocol>,
    presence: Option<JoinHandle<()>>,
}

fn timed_out(what: &str) -> Error { omgui_util_api::error::err(Errc::Timeout, format!("{what} timed out")) }

fn not_running() -> Error { omgui_util_api::error::err(Errc::Closed, "the peer endpoint is not running") }

fn system_tailscale(mode: TailscaleMode) -> Availability {
    match (mode, which("tailscale")) {
        (TailscaleMode::System, Some(path)) => Availability::Active(format!("{} found; scan to look for nodes", path.display())),
        (TailscaleMode::System, None) => Availability::Off("tailscale is not installed".into()),
        _ => Availability::Off("turned off".into()),
    }
}

fn web_mode(mode: TailscaleMode, builtin: &BuiltinTailscaleState, system_installed: bool) -> Result<&'static str> {
    match mode {
        TailscaleMode::Off => fail(Errc::Unsupported, "Tailscale is off; choose built-in or system Tailscale in Peers to serve the web app"),
        TailscaleMode::Builtin if matches!(builtin, BuiltinTailscaleState::Running { .. }) => Ok("builtin"),
        TailscaleMode::Builtin => fail(Errc::Unsupported, "Built-in Tailscale isn't connected; sign in from Peers to serve the web app"),
        TailscaleMode::System if system_installed => Ok("system"),
        TailscaleMode::System => fail(Errc::Unsupported, "tailscale is not installed; install it or choose built-in Tailscale in Peers"),
        _ => fail(Errc::Unsupported, "Unsupported Tailscale mode"),
    }
}

impl Node {
    pub fn open(config: NodeConfig, key_source: KeySource, library: Arc<Library>, grants: Arc<dyn Authority<PublicKey>>) -> Result<Self> {
        Self::open_with_clock(config, key_source, library, grants, Clock::system())
    }

    pub(crate) fn open_with_clock(config: NodeConfig, key_source: KeySource, library: Arc<Library>, grants: Arc<dyn Authority<PublicKey>>, clock: Clock) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir).with_context(|| config.data_dir.display())?;
        let key = PublicKey::from(grants.public_key());
        let tailscale = system_tailscale(config.tailscale.mode);
        let mdns = Availability::Off(if config.mdns { "starts with the endpoint" } else { "turned off" }.into());
        let status = NodeStatus { key, name: config.name.clone(), app_version: config.app_version.clone(), key_source, endpoint: Endpoint::Stopped, mdns, tailscale, builtin_tailscale: BuiltinTailscaleState::Stopped };
        Ok(Self(Arc::new(Inner {
            peers: Mutex::new(PeerDirectory::open(&config.data_dir.join("peers.sqlite"))?),
            grants: GrantService::with_limits(grants, config.renew_margin_ms, clock, config.limits.max_inactive_grant_peers),
            protocols: Arc::new(ProtocolState::new(config.limits.clone())),
            sessions: Sessions::new(library),
            remote: Mutex::default(),
            tailscale: tokio::sync::Mutex::new(config.tailscale.clone()),
            config,
            key,
            net: Mutex::new(None),
            state: Mutex::new(State { status, added: Vec::new(), presence: None }),
            events: broadcast::channel(256).0,
            answer_guard: Mutex::new(None),
        })))
    }

    pub(crate) fn now_ms(&self) -> i64 { self.0.grants.access.now_ms() }

    pub(crate) fn set_answer_guard(&self, guard: Option<crate::protocols::extra::AnswerGuard>) {
        *self.0.answer_guard.locked() = guard;
    }

    pub(crate) fn answer_refusal(&self, peer: NodeId, session: &str, decision: omgui_core_api::NodeId, values: &[String], reason: Option<&str>) -> Option<String> {
        let guard = self.0.answer_guard.locked().clone();
        guard.and_then(|guard| guard(peer, session, decision, values, reason))
    }

    pub fn key(&self) -> NodeId { self.0.key }
    pub fn config(&self) -> &NodeConfig { &self.0.config }
    pub fn status(&self) -> NodeStatus { self.0.state.locked().status.clone() }
    pub fn authorizer(&self) -> Arc<dyn omgui_bus::Authorize> { self.0.grants.access.clone() }
    pub fn issued_grants(&self) -> Result<Vec<IssuedRecord<PublicKey>>> { self.0.grants.store.issued() }
    pub fn events(&self) -> broadcast::Receiver<NodeEvent> { self.0.events.subscribe() }
    pub(crate) fn emit(&self, event: NodeEvent) { let _ = self.0.events.send(event); }
    pub(crate) fn changed(&self) { self.emit(NodeEvent::Changed) }
    pub(crate) fn network(&self) -> Result<Arc<Net>> { self.0.net.locked().clone().ok_or_else(not_running) }

    fn status_with(&self, change: impl FnOnce(&mut NodeStatus)) {
        change(&mut self.0.state.locked().status);
        self.changed();
    }

    pub(crate) fn discovered(&self, event: omgui_net::Event) {
        match event.name.as_str() {
            "p2p.nearby_peer" => {
                let Some(peer) = parse_peer(&event.data) else {
                    tracing::debug!(data = %event.data, "unparsable nearby peer");
                    return;
                };
                self.0.peers.locked().found(peer);
                self.changed();
            }
            "tsnet.state_changed" => {
                if let Ok(status) = serde_json::from_value(event.data) {
                    self.0.state.locked().status.builtin_tailscale = status;
                    self.emit(NodeEvent::TailscaleChanged);
                }
            }
            "tsnet.peers_changed" => self.emit(NodeEvent::TailscaleChanged),
            "p2p.mdns_status" => self.0.state.locked().status.mdns = availability(&event.data),
            _ => {}
        }
    }

    pub async fn start(&self) -> Result<()> {
        if self.0.net.locked().is_some() {
            return Ok(());
        }
        self.status_with(|s| s.endpoint = Endpoint::Starting);
        let weak = Arc::downgrade(&self.0);
        let router = Router::new(weak.clone(), self.0.state.locked().added.clone());
        let config = &self.0.config;
        let identity = &self.0.grants.store;
        let failed = |error: &Error| self.status_with(|status| status.endpoint = Endpoint::Failed(error.to_string()));
        let netd = config.netd.get_or_spawn(identity.clone()).await.inspect_err(failed)?;
        let (net, bound) = Net::bind(netd, identity.as_ref(), config, router).await.inspect_err(failed)?;
        *self.0.net.locked() = Some(Arc::new(net));
        self.0.state.locked().presence = Some(tokio::spawn(background(weak, config.presence_interval)));
        self.status_with(|s| (s.endpoint, s.mdns) = (Endpoint::Listening { udp: bound.udp, tcp: bound.tcp }, bound.mdns));
        let settings = self.0.tailscale.lock().await;
        if let Err(error) = self.apply_tailscale(&settings, None).await {
            self.status_with(|s| s.builtin_tailscale = BuiltinTailscaleState::Error { error: error.to_string() });
        }
        Ok(())
    }

    pub async fn stop(&self) {
        if let Some(presence) = self.0.state.locked().presence.take() {
            presence.abort();
        }
        let net = self.0.net.locked().take();
        if let Some(net) = net {
            net.close().await;
        }
        self.0.peers.locked().clear_transports();
        self.status_with(|s| {
            s.endpoint = Endpoint::Stopped;
            if matches!(s.mdns, Availability::Active(_)) {
                s.mdns = Availability::Off("stopped with the endpoint".into());
            }
        });
    }

    pub fn parse_key(text: &str) -> Result<NodeId> {
        let text = text.trim();
        PublicKey::from_str(text.strip_prefix("ed25519/").unwrap_or(text)).or_else(|_| fail(Errc::InvalidArgument, format!("not a node key: {text:?}")))
    }

    pub async fn add_peer(&self, key: &str, address: Option<&str>) -> Result<()> {
        let key = Self::parse_key(key)?;
        Errc::InvalidArgument.reject_if(key == self.0.key, "this is this node's own key")?;
        let addresses = match address.map(str::trim).filter(|a| !a.is_empty()) {
            Some(address) => resolve(address).await?,
            None => Vec::new(),
        };
        self.save_peer(key, Some(addresses)).await
    }

    pub async fn add_nearby(&self, key: &str) -> Result<()> {
        self.save_peer(Self::parse_key(key)?, None).await
    }

    async fn save_peer(&self, key: NodeId, addresses: Option<Vec<SocketAddr>>) -> Result<()> {
        self.0.peers.locked().save(&key, addresses)?;
        self.changed();
        self.probe(key).await;
        Ok(())
    }

    pub fn rename_peer(&self, key: &str, name: &str) -> Result<()> { self.known(key, |node, key| node.0.peers.locked().rename(key, name.trim())) }

    pub fn remove_peer(&self, key: &str) -> Result<()> {
        self.known(key, |node, key| {
            node.0.remote.locked().remove(key);
            node.0.peers.locked().remove(key)
        })
    }

    fn known(&self, key: &str, change: impl FnOnce(&Self, &NodeId) -> bool) -> Result<()> {
        let key = Self::parse_key(key)?;
        if !change(self, &key) {
            return fail(Errc::NotFound, format!("unknown peer {key}"));
        }
        self.changed();
        Ok(())
    }

    pub fn peers(&self) -> Vec<PeerInfo> { self.0.peers.locked().list() }
    pub fn nearby(&self) -> Vec<NearbyPeer> {
        let mut nearby = self.0.peers.locked().nearby();
        nearby.sort_unstable_by(|a, b| b.seen_ms.cmp(&a.seen_ms).then_with(|| a.key.cmp(&b.key)));
        nearby
    }
    pub fn peer_name(&self, key: &NodeId) -> String { self.0.peers.locked().name(key) }

    pub async fn refresh_presence(&self) {
        let mut probes = tokio::task::JoinSet::new();
        let peers = self.0.peers.locked().saved(|peer| Some(peer.key));
        for peer in peers {
            let node = self.clone();
            probes.spawn(async move { node.probe(peer).await });
        }
        while probes.join_next().await.is_some() {}
    }

    async fn probe(&self, peer: NodeId) {
        let presence = wire::Presence { online: true, last_seen_ms: Some(omgui_util_api::time::now_ms()) };
        if let Err(error) = self.control_call(peer, Control::Presence(presence)).await {
            tracing::debug!(%peer, %error, "peer unreachable");
            self.0.peers.locked().offline(&peer);
            return self.changed();
        }
        if self.0.grants.holds_from(&peer) {
            if let Err(error) = self.refresh_sessions(peer, |_| ()).await { tracing::debug!(%peer, %error, "listing shared sessions failed"); }
        } else if self.0.remote.locked().remove(&peer).is_some() {
            self.changed();
        }
    }

    pub(crate) fn observe(&self, peer: NodeId, hello: &Hello, kind: TransportKind, from: Option<SocketAddr>) {
        let dial_back = from.zip(u16::try_from(hello.port).ok().filter(|port| *port != 0)).map(|(addr, port)| SocketAddr::new(addr.ip().to_canonical(), port));
        let labels: Vec<String> = hello.protocols.iter().map(|p| format!("{}/{}", p.name, p.version)).collect();
        let shared = labels.iter().any(|label| label.as_bytes() == wire::SESSION);
        self.0.peers.locked().observe(peer, hello, kind, dial_back, (shared, labels));
        self.changed();
    }

    pub(crate) fn hello(&self) -> Hello {
        let protocols = PROTOCOLS.iter().filter_map(|(bytes, _)| {
            let label = std::str::from_utf8(bytes).ok()?;
            let (name, version) = label.rsplit_once('/')?;
            Some(ProtocolVersion { name: name.to_owned(), version: version.parse().ok()? })
        });
        let port = u32::from(self.listening_port().unwrap_or_default());
        Hello { app_version: self.0.config.app_version.clone(), protocols: protocols.collect(), name: self.0.config.name.clone(), port }
    }

    pub(crate) async fn dial(&self, peer: NodeId, label: &[u8]) -> Result<Arc<Connection>> {
        let (net, hints) = (self.network()?, self.0.peers.locked().hints(&peer));
        tokio::time::timeout(CALL_TIMEOUT, net.dial(peer, &hints, label)).await.map_err(|_| timed_out("dialing the peer"))?
    }

    async fn request(&self, conn: &Connection, request: Control) -> Result<Control> {
        tokio::time::timeout(CALL_TIMEOUT, control::call(self, conn, request)).await.map_err(|_| timed_out("the control request"))?
    }

    pub(crate) async fn control_call(&self, peer: NodeId, request: Control) -> Result<Control> {
        let conn = self.dial(peer, wire::CONTROL).await?;
        let answer = self.request(&conn, request).await;
        if answer.is_ok() {
            self.deliver_waiting(&conn).await;
        }
        conn.close(0, "done");
        answer
    }

    pub(crate) fn peer_connected(&self, peer: NodeId) {
        if !self.0.grants.undelivered.locked().values().any(|holder| *holder == peer) {
            return;
        }
        let node = self.clone();
        tokio::spawn(async move {
            match node.dial(peer, wire::CONTROL).await {
                Ok(conn) => {
                    node.deliver_waiting(&conn).await;
                    conn.close(0, "done");
                }
                Err(error) => tracing::debug!(%peer, %error, "waiting grants could not reach the holder"),
            }
        });
    }

    fn listening_port(&self) -> Option<u16> {
        match &self.0.state.locked().status.endpoint {
            Endpoint::Listening { tcp, .. } => Some(tcp.port()),
            _ => None,
        }
    }

    async fn apply_tailscale(&self, settings: &TailscaleSettings, auth_key: Option<String>) -> Result<()> {
        let port = self.listening_port().ok_or_else(not_running)?;
        let net = self.network()?;
        if settings.mode == TailscaleMode::Builtin {
            net.tsnet_start(&self.0.config.tsnet_dir, settings, auth_key, port).await?;
        } else {
            net.tsnet_stop().await?;
        }
        self.status_with(|s| s.tailscale = system_tailscale(settings.mode));
        Ok(())
    }

    pub async fn set_tailscale(&self, settings: TailscaleSettings, auth_key: Option<String>) -> Result<()> {
        let mut current = self.0.tailscale.lock().await;
        let net = self.0.net.locked().clone();
        if current.mode != settings.mode && let Some(net) = net {
            net.web_stop().await?;
        }
        if auth_key.is_some() || !matches!(self.0.state.locked().status.endpoint, Endpoint::Stopped | Endpoint::Starting) {
            self.apply_tailscale(&settings, auth_key).await?;
        }
        *current = settings;
        Ok(())
    }

    pub async fn tsnet_logout(&self) -> Result<()> {
        let _settings = self.0.tailscale.lock().await;
        self.network()?.tsnet_logout().await
    }

    pub async fn start_web(&self, port: u16, token: &str) -> Result<String> {
        let settings = self.0.tailscale.lock().await;
        let system_installed = settings.mode == TailscaleMode::System && which("tailscale").is_some();
        let mode = web_mode(settings.mode, &self.0.state.locked().status.builtin_tailscale, system_installed)?;
        self.network()?.web_start(mode, port, token).await
    }

    pub async fn stop_web(&self) -> Result<()> {
        let _settings = self.0.tailscale.lock().await;
        let net = self.0.net.locked().clone();
        match net {
            Some(net) => net.web_stop().await,
            None => Ok(()),
        }
    }

    pub async fn scan_tailscale(&self) -> Result<usize> {
        let mode = self.0.tailscale.lock().await.mode;
        let executable = match mode {
            TailscaleMode::System => Some(which("tailscale").ok_or_else(|| omgui_util_api::error::err(Errc::Unsupported, "tailscale is not installed"))?),
            TailscaleMode::Builtin => None,
            TailscaleMode::Off => return fail(Errc::Unsupported, "Tailscale discovery is off"),
            _ => return fail(Errc::Unsupported, "Unsupported Tailscale mode"),
        };
        let port = self.listening_port().ok_or_else(not_running)?;
        let found = self.network()?.scan_tailscale(executable.as_deref(), port).await.map(|found| {
            found.filter(|peer| peer.key != self.0.key).fold(0, |count, peer| {
                self.0.peers.locked().found(peer);
                count + 1
            })
        });
        self.status_with(|s| {
            s.tailscale = match &found {
                Ok(count) => Availability::Active(format!("last scan found {count} node{}", if *count == 1 { "" } else { "s" })),
                Err(error) => Availability::Failed(error.to_string()),
            }
        });
        found
    }

    pub async fn issue_grant(&self, holder: &str, scopes: Vec<Scope>, until_ms: Option<i64>, reshare: bool) -> Result<GrantId> {
        let (holder, now) = (Self::parse_key(holder)?, self.now_ms());
        let ttl_ms = until_ms.map_or(omgui_bus_api::trust::DEFAULT_TTL_MS, |until| (until - now).min(omgui_bus_api::trust::DEFAULT_TTL_MS));
        let grants = &self.0.grants;
        let issued = grants.store.issue(holder, GrantSpec { scopes, ttl_ms, reshare, until_ms }, now)?;
        self.changed();
        self.deliver(holder, &issued.id, issued.token).await;
        Ok(issued.id)
    }

    pub async fn renew_grant(&self, id: &GrantId, until_ms: Option<i64>) -> Result<()> {
        let issued = self.0.grants.store.extend(id, until_ms, self.now_ms())?;
        self.0.grants.undelivered.locked().remove(id);
        self.changed();
        self.deliver(issued.holder, id, issued.token).await;
        Ok(())
    }

    pub async fn revoke_grant(&self, id: &GrantId) -> Result<()> {
        let grants = &self.0.grants;
        grants.store.revoke(id, self.now_ms())?;
        grants.undelivered.locked().remove(id);
        self.changed();
        let holder = grants.store.issued()?.into_iter().find(|g| &g.id == id).map(|g| g.holder);
        if let Some(holder) = holder {
            let notice = Control::GrantRevocation(GrantRevocation { grant_id: id.as_str().as_bytes().to_vec() });
            if let Err(error) = self.control_call(holder, notice).await {
                tracing::debug!(%holder, %error, "revocation notice not delivered; the grant ends at its next renewal");
            }
        }
        Ok(())
    }

    async fn deliver(&self, holder: NodeId, id: &GrantId, token: Vec<u8>) {
        let delivery = Control::GrantDelivery(GrantDelivery { token, root: Vec::new() });
        if let Err(error) = self.control_call(holder, delivery).await {
            tracing::debug!(%holder, %error, "grant delivery deferred until the holder answers");
            self.0.grants.undelivered.locked().insert(id.clone(), holder);
        }
    }

    async fn deliver_waiting(&self, conn: &Connection) {
        let grants = &self.0.grants;
        let peer = conn.peer;
        let waiting: Vec<_> = grants.undelivered.locked().extract_if(|_, holder| *holder == peer).collect();
        for (id, holder) in waiting {
            let fresh = match grants.store.renew(&id, &holder, self.now_ms()) {
                Ok(fresh) => fresh,
                Err(error) => {
                    tracing::debug!(%id, %error, "waiting grant can no longer be delivered");
                    continue;
                }
            };
            let delivery = Control::GrantDelivery(GrantDelivery { token: fresh.token, root: Vec::new() });
            if let Err(error) = self.request(conn, delivery).await {
                tracing::debug!(%holder, %error, "grant delivery deferred until the holder answers");
                grants.undelivered.locked().insert(id, holder);
            }
        }
    }

    pub async fn renew_due(&self) -> Vec<(GrantId, Result<i64>)> {
        let grants = &self.0.grants;
        let renew = grants.store.renew_due(grants.renew_margin_ms, self.now_ms(), Box::new(|issuer, id| {
            Box::pin(control::renew(self.clone(), issuer, id))
        }));
        let outcomes = renew.await.unwrap_or_default();
        if !outcomes.is_empty() {
            self.changed();
        }
        outcomes
    }

    pub fn grants(&self) -> Vec<GrantInfo> { self.0.grants.infos() }

    pub fn allows_ssh(&self, peer: &NodeId, host: &str, action: Action) -> bool {
        self.0.grants.covers(*peer, &Resource::Ssh { host: host.to_owned() }, action)
    }

    pub fn resources(&self) -> Vec<(Resource, String)> {
        let sessions = self.0.sessions.list();
        let mut projects: Vec<&str> = sessions.iter().filter_map(|session| session.facts.project.as_deref()).collect();
        projects.sort_unstable();
        projects.dedup();
        let labelled = |resource: Resource| { let label = resource_label(&resource); (resource, label) };
        let mut out = vec![labelled(Resource::FutureSessions { after_ms: 0 })];
        out.extend(projects.into_iter().map(|id| labelled(Resource::Project { id: id.to_owned() })));
        for session in &sessions {
            let label = session.label();
            out.push((Resource::Session { id: session.facts.id.clone() }, label.clone()));
            out.extend(session.turns.iter().enumerate().map(|(i, turn)| {
                (Resource::Prompt { session: session.facts.id.clone(), turn: turn.id }, format!("{label} › prompt {}: {}", i + 1, turn.preview))
            }));
        }
        let state = self.0.state.locked();
        if state.added.iter().any(|protocol| matches!(protocol.handler, ProtocolHandler::Fixed { required: (Resource::Sandbox, _), .. })) {
            out.push(labelled(Resource::Sandbox));
        }
        let issued = self.0.grants.store.issued().unwrap_or_default().into_iter().filter(|record| record.revoked_ms.is_none());
        let mut folders: Vec<String> = issued.flat_map(|record| record.scopes.unwrap_or_default()).filter_map(|scope| match scope.resource {
            Resource::Folder { path } => Some(path),
            _ => None,
        }).collect();
        folders.sort_unstable();
        folders.dedup();
        out.extend(folders.into_iter().map(|path| labelled(Resource::Folder { path })));
        out
    }

    pub fn add_protocol(&self, protocol: AddedProtocol) {
        protocol.register(&mut self.0.state.locked().added);
    }

    pub async fn open_stream(&self, peer: NodeId, name: &'static str, version: u32) -> Result<Stream> {
        extra::open(self, peer, name, version, None).await
    }

    pub fn allows_surface_view(&self, peer: NodeId, uri: &SurfaceUri) -> bool {
        self.0.grants.covers(peer, &Resource::Surface { uri: uri.to_string() }, Action::View)
    }

    pub async fn open_surface_view(&self, peer: NodeId, name: &'static str, version: u32, uri: &SurfaceUri) -> Result<Stream> {
        extra::open(self, peer, name, version, Some(uri)).await
    }

    fn live_received(&self) -> impl Iterator<Item = (NodeId, Vec<Scope>)> {
        let now = self.now_ms();
        let grants = self.0.grants.store.received_all().unwrap_or_default();
        let store = &self.0.grants.store;
        grants.into_iter().filter(move |g| g.live(now) && !store.is_revoked(&g.id)).map(move |g| (g.root, store.scopes(&g).unwrap_or_default()))
    }

    pub fn shared_surfaces(&self) -> Vec<(NodeId, SurfaceUri)> {
        let mut views: Vec<_> = self.live_received().flat_map(|(peer, scopes)| scopes.into_iter().filter_map(move |scope| {
            let Resource::Surface { uri } = scope.resource else { return None };
            if !scope.actions.contains(&Action::View) { return None; }
            Some((peer, uri.parse::<SurfaceUri>().ok()?))
        })).collect();
        views.sort_unstable_by(|(a, uri_a), (b, uri_b)| a.0.cmp(&b.0).then_with(|| uri_a.as_str().cmp(uri_b.as_str())));
        views.dedup();
        views
    }

    pub fn granting_peers(&self, (resource, action): &(Resource, Action)) -> Vec<NodeId> {
        let granting: HashSet<NodeId> = self.live_received()
            .filter(|(_, scopes)| scopes.iter().any(|scope| scope.resource == *resource && scope.actions.contains(action)))
            .map(|(root, _)| root)
            .collect();
        self.0.peers.locked().saved(|peer| (peer.online && granting.contains(&peer.key)).then_some(peer.key))
    }

    pub fn shared_folders(&self) -> Vec<SharedFolder> {
        let mut folders = BTreeMap::new();
        for (peer, scope) in self.live_received().flat_map(|(root, scopes)| scopes.into_iter().map(move |scope| (root, scope))) {
            let Resource::Folder { path } = scope.resource else { continue };
            *folders.entry((peer, path)).or_default() |= scope.actions.contains(&Action::Write);
        }
        folders.into_iter().map(|((peer, path), can_write)| SharedFolder { peer, path, can_write }).collect()
    }

    pub async fn list_remote(&self, peer: &str) -> Result<Vec<RemoteSession>> {
        self.refresh_sessions(Self::parse_key(peer)?, <[RemoteSession]>::to_vec).await
    }

    async fn refresh_sessions<T>(&self, peer: NodeId, read: impl FnOnce(&[RemoteSession]) -> T) -> Result<T> {
        let sessions = session::list(self, peer).await?;
        let result = read(&sessions);
        self.0.remote.locked().insert(peer, sessions);
        self.changed();
        Ok(result)
    }

    pub fn remote_sessions(&self) -> Vec<RemoteSession> {
        let mut out: Vec<_> = self.0.remote.locked().values().flatten().cloned().collect();
        out.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then_with(|| a.id.cmp(&b.id)));
        out
    }

    pub async fn open_remote(&self, peer: &str, session: &str) -> Result<RemoteView> { session::open(self, Self::parse_key(peer)?, session).await }

    pub async fn fork_remote(&self, peer: &str, session: &str) -> Result<String> {
        let peer = Self::parse_key(peer)?;
        let (conn, _, seed) = session::subscribe(self, peer, session).await?;
        conn.close(0, "closed");
        let new_id = omgui_id::unique(&format!("{session}-fork"));
        seed.fork(self.0.sessions.library.store(), &new_id, peer, self.key())?;
        Ok(new_id)
    }
}

async fn background(weak: Weak<Inner>, every: Duration) {
    let mut tick = tokio::time::interval(every);
    loop {
        tick.tick().await;
        let Some(node) = weak.upgrade().map(Node) else { break };
        node.refresh_presence().await;
        node.renew_due().await;
    }
}

async fn resolve(address: &str) -> Result<Vec<SocketAddr>> {
    if let Ok(addr) = address.parse::<SocketAddr>() {
        return Ok(vec![addr]);
    }
    let has_port = address.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    let target = if has_port { address.to_owned() } else { format!("{address}:{DEFAULT_PORT}") };
    let invalid = |reason: String| omgui_util_api::error::err(Errc::InvalidArgument, format!("invalid address {address:?}: {reason}"));
    let found: Vec<SocketAddr> = tokio::net::lookup_host(&target).await.map_err(|e| invalid(e.to_string()))?.collect();
    if found.is_empty() { Err(invalid("no addresses".into())) } else { Ok(found) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_mode_needs_a_ready_tailscale() {
        let running = BuiltinTailscaleState::Running { ip4: None, ip6: None, dns_name: None, tailnet: None };
        let login = BuiltinTailscaleState::NeedsLogin { auth_url: None };
        assert!(web_mode(TailscaleMode::Off, &running, true).is_err());
        assert!(web_mode(TailscaleMode::Builtin, &login, true).is_err());
        assert_eq!(web_mode(TailscaleMode::Builtin, &running, false).ok(), Some("builtin"));
        assert!(web_mode(TailscaleMode::System, &running, false).is_err());
        assert_eq!(web_mode(TailscaleMode::System, &BuiltinTailscaleState::Stopped, true).ok(), Some("system"));
    }
}
