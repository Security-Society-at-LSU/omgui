use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};
use std::sync::Arc;

use napi::{Error, Result};
use napi_derive::napi;
use omgui_p2p::binding::{Peers, RemoteBinding};
use omgui_harness_api::{Answer, Prompt};
use omgui_core_api::Dom;
use omgui_p2p::{
    Availability, BuiltinTailscaleState, DiscoverySource, Endpoint, FolderEntry, GrantDirection, GrantInfo,
    NearbySource, Node, NodeConfig, NodeId, RemoteSession, TransportKind, data_dir as p2p_data_dir, resource_label,
};
use omgui_settings_api::{TailscaleMode, TailscaleSettings};
use omgui_bus_api::trust::{Action, GrantId, KeySource, Resource, Scope};
use omgui_util_api::error::{Context as _, fail};
use omgui_util_api::error::{Errc, Result as UtilResult};
use omgui_util_api::time::ago;
use omgui_util_api::time::now_ms;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use omgui_napi::Lease;
use crate::host;
use omgui_napi::{Operation, blocking, invalid, invalid_if, fail_if, validate_owner};

const OWNER_CLOSED: &str = "This Peers client is closed";
const SCREEN_CLOSED: &str = "This Peers screen is no longer open";

const MAX_HOURS: u64 = 24 * 365 * 10;
const MAX_PREVIEW_BYTES: usize = 16 * 1024 * 1024;
const MAX_NAME: usize = 128;
const INVALID_KEY: &str = "Invalid public key";
const OWN_KEY: &str = "This is this node's own key";
const RELAY_NOTICE: &str = "Self-hosted relays are no longer used; peers connect directly (QUIC, TCP fallback)";
const CHOSEN_FOLDER: &str = "folder";

#[async_trait::async_trait]
impl omgui_napi::Resource for Slot {
    fn order() -> omgui_napi::Shutdown { omgui_napi::Shutdown::Peers }

    async fn shutdown(&self) -> napi::Result<()> {
        self.stop().await;
        Ok(())
    }
}

#[derive(Default)]
struct Slot {
    inner: AsyncMutex<Inner>,
}

#[derive(Default)]
struct Inner {
    next_screen_id: u64,
    peers: Option<Arc<dyn Peers>>,
    start_error: Option<String>,
    tailscale: TailscaleSettings,
    tailscale_applying: bool,
    tailscale_notice: Option<String>,
    system_tailscale: bool,
    screens: HashMap<String, (u64, Screen)>,
    released: HashSet<String>,
}

#[derive(Default)]
enum Screen {
    #[default]
    Panel,
    Folder(Folder),
    Remote { peer_name: String, binding: RemoteBinding },
}

#[derive(Default)]
struct Share {
    peer: String,
    name: String,
    path: String,
    can_write: bool,
}

#[derive(Default)]
struct Folder {
    share: Arc<Share>,
    path: String,
    entries: Vec<FolderEntry>,
    file: Option<OpenFile>,
}

struct OpenFile {
    path: String,
    size: usize,
    text: Option<String>,
}

impl Inner {
    fn ensure_active(&self, owner: &str) -> Result<()> {
        fail_if(self.released.contains(owner), OWNER_CLOSED)
    }

    fn open_screen(&mut self, owner: String, screen: Screen) -> Result<u64> {
        self.ensure_active(&owner)?;
        self.close_screen(&owner);
        self.next_screen_id += 1;
        let id = self.next_screen_id;
        self.screens.insert(owner, (id, screen));
        Ok(id)
    }

    fn close_screen(&mut self, owner: &str) {
        if let Some((_, Screen::Remote { binding, .. })) = self.screens.remove(owner)
            && let Some(app) = &self.peers
        {
            app.close_remote_session(&binding);
        }
    }

    fn close_all_screens(&mut self) {
        let screens = std::mem::take(&mut self.screens);
        if let Some(app) = &self.peers {
            for (_, screen) in screens.into_values() {
                if let Screen::Remote { binding, .. } = screen {
                    app.close_remote_session(&binding);
                }
            }
        }
    }

    fn release_owner(&mut self, owner: String) {
        self.close_screen(&owner);
        self.released.insert(owner);
    }

    fn require_screen(&mut self, owner: &str, screen: &str) -> Result<&mut Screen> {
        self.ensure_active(owner)?;
        invalid_if(screen.is_empty() || screen.len() > 20 || screen.bytes().any(|byte| !byte.is_ascii_digit()),
            "Invalid Peers screen")?;
        let parsed = screen.parse::<u64>().ok().filter(|_| !(screen.len() > 1 && screen.starts_with('0')));
        let Some((id, current)) = self.screens.get_mut(owner) else {
            return Err(Error::from_reason(SCREEN_CLOSED));
        };
        if parsed != Some(*id) {
            return Err(Error::from_reason(SCREEN_CLOSED));
        }
        Ok(current)
    }

    fn folder(&mut self, owner: &str, screen: &str) -> Result<&mut Folder> {
        match self.require_screen(owner, screen)? {
            Screen::Folder(folder) => Ok(folder),
            _ => Err(Error::from_reason("No shared folder is open")),
        }
    }
}

impl Slot {
    async fn stop(&self) {
        let mut inner = self.inner.lock().await;
        inner.close_all_screens();
        if let Some(app) = inner.peers.take() {
            app.stop_peer_node().await;
        }
    }
}

fn hostname() -> String {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .chain(["HOSTNAME", "COMPUTERNAME"].into_iter().filter_map(|key| std::env::var(key).ok()))
        .map(|name| name.trim().to_owned())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "this device".to_owned())
}

#[derive(Deserialize)]
#[serde(remote = "Action", rename_all = "lowercase")]
enum Permission {
    View,
    Suggest,
    Drive,
    Fork,
}

type PermissionChoice = (Action, &'static [Action]);

fn choices(resource: &Resource) -> (Action, &'static [PermissionChoice]) {
    use Action::*;
    match resource {
        Resource::Sandbox => (Drive, &[(Drive, &[Exec])]),
        Resource::Folder { .. } => (View, &[(View, &[Read]), (Drive, &[Read, Write])]),
        Resource::Ssh { .. } => (View, &[(View, &[Read]), (Drive, &[Read, Write, Exec])]),
        Resource::Surface { .. } => (View, &[(View, &[View])]),
        Resource::Session { .. } | Resource::Prompt { .. } | Resource::Project { .. } | Resource::FutureSessions { .. } =>
            (Fork, &[(View, &[View]), (Suggest, &[Suggest]), (Drive, &[Drive]), (Fork, &[Fork])]),
    }
}

fn actions(resource: &Resource, permission: Action) -> Option<&'static [Action]> {
    choices(resource).1.iter().find_map(|&(choice, actions)| (choice == permission).then_some(actions))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GrantInput {
    peer: String,
    resource: String,
    #[serde(with = "Permission")]
    permission: Action,
    ttl_hours: u64,
    reshare: bool,
    future_sessions: bool,
    ssh_confirmed: bool,
}

fn scopes(mut resource: Resource, permission: Action, future: bool, now: i64) -> UtilResult<Vec<Scope>> {
    match &mut resource {
        Resource::FutureSessions { after_ms } => *after_ms = now,
        Resource::Folder { path } => {
            if !Path::new(&*path).is_absolute() {
                return fail(Errc::InvalidArgument, format!("Can't share {path:?}: give the folder's full path"));
            }
            let real = omgui_exec::paths::canonicalize(&*path).with_context(|| format!("Can't share {path}"))?;
            if !real.is_dir() {
                return fail(Errc::InvalidArgument, format!("Can't share {path}: not a folder"));
            }
            *path = real.into_os_string().into_string()
                .map_err(|_| omgui_util_api::error::err(Errc::InvalidArgument, format!("Can't share {path}: not a UTF-8 path")))?;
        }
        _ => {}
    }
    let actions = actions(&resource, permission)
        .ok_or_else(|| omgui_util_api::error::err(Errc::InvalidArgument, format!("{permission} does not apply to this resource")))?;
    let add_future = future && matches!(resource, Resource::Prompt { .. });
    let mut out = vec![Scope::new(resource, actions.iter().copied())?];
    if add_future {
        out.push(Scope::new(Resource::FutureSessions { after_ms: now }, actions.iter().copied())?);
    }
    Ok(out)
}

fn key_problem(input: &str, own: NodeId) -> Option<&'static str> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    match Node::parse_key(input) {
        Ok(key) if key == own => Some(OWN_KEY),
        Ok(_) => None,
        Err(_) => Some(INVALID_KEY),
    }
}

fn parse_peer(key: &str) -> Result<NodeId> {
    Node::parse_key(key.trim()).map_err(|_| invalid(INVALID_KEY))
}

fn parse_grant_id(text: String) -> Result<GrantId> {
    invalid_if(text.is_empty() || text.len() > 128 || text.chars().any(|c| c.is_control() || c.is_whitespace()),
        "Invalid grant id")?;
    Ok(GrantId(text))
}

fn parse_session(session: &str) -> Result<&str> {
    invalid_if(session.is_empty() || session.len() > 256 || session.chars().any(char::is_control), "Invalid remote session id")?;
    Ok(session)
}

fn relative_path(raw: &str, file: bool) -> Result<String> {
    let outside = "The path must stay inside the shared folder";
    invalid_if(raw.len() > 1024 || raw.contains(['\0', '\\']) || raw.starts_with('/'), outside)?;
    let mut path = String::with_capacity(raw.len());
    for component in Path::new(raw).components() {
        let Component::Normal(part) = component else { return Err(invalid(outside)) };
        if !path.is_empty() { path.push('/'); }
        path.push_str(part.to_str().ok_or_else(|| invalid("The path must be UTF-8"))?);
    }
    invalid_if(file && path.is_empty(), "Choose a file in the shared folder")?;
    Ok(path)
}

fn remaining(ms: i64) -> String {
    let n = u64::try_from(ms / 1000).unwrap_or(0);
    let (unit, name) = match n { 0..60 => (1, "s"), 60..3600 => (60, "m"), 3600..86400 => (3600, "h"), _ => (86400, "d") };
    format!("{}{name}", n.div_ceil(unit))
}

fn line(text: impl AsRef<str>, tone: &str) -> Value {
    json!({ "text": text.as_ref(), "tone": tone })
}

fn endpoint_line(endpoint: &Endpoint) -> Value {
    match endpoint {
        Endpoint::Stopped => line("not started", "faint"),
        Endpoint::Starting => line("starting", "danger"),
        Endpoint::Listening { udp, tcp } => {
            line(format!("UDP {}, TCP {tcp}", udp.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")), "ok")
        }
        Endpoint::Failed(error) => line(format!("failed: {error}"), "danger"),
    }
}

fn availability_line(availability: &Availability) -> Value {
    match availability {
        Availability::Off(message) => line(format!("off: {message}"), "faint"),
        Availability::Active(message) => line(message, "ok"),
        Availability::Failed(message) => line(format!("failed: {message}"), "faint"),
    }
}

fn builtin_state(state: Option<&BuiltinTailscaleState>, applying: bool) -> Value {
    use BuiltinTailscaleState as State;
    let (kind, text, tone) = match state {
        Some(State::Starting) => ("starting", "Starting…".into(), "warn"),
        Some(State::NeedsLogin { .. }) => ("needs_login", "Sign in required".into(), "warn"),
        Some(State::Running { ip4, ip6, dns_name, .. }) => {
            let status = ["Connected"].into_iter().chain(ip4.as_deref().or(ip6.as_deref())).chain(dns_name.as_deref());
            ("running", status.collect::<Vec<_>>().join(", "), "ok")
        }
        Some(State::Error { error }) => ("error", format!("Error: {error}"), "danger"),
        None | Some(State::Stopped) if applying => ("stopped", "Applying…".into(), "warn"),
        None | Some(State::Stopped) => ("stopped", "Stopped".into(), "faint"),
    };
    let has_auth_url = matches!(state, Some(State::NeedsLogin { auth_url: Some(url) }) if !url.is_empty());
    json!({ "state": kind, "text": text, "tone": tone, "hasAuthUrl": has_auth_url })
}

fn transport_label(transport: Option<TransportKind>) -> &'static str {
    match transport {
        Some(TransportKind::Quic) => "direct (QUIC)",
        Some(TransportKind::Tcp) => "TCP fallback",
        Some(TransportKind::TailscaleDirect) => "Tailscale direct",
        Some(TransportKind::TailscaleRelay) => "Tailscale relay (DERP)",
        None => "disconnected",
    }
}

fn session_title(session: &RemoteSession) -> String {
    if session.title.is_empty() { format!("Session {}", session.id) } else { session.title.clone() }
}

fn summarize_grant(grant: &GrantInfo, resources: &[(Resource, String)], remote: &[RemoteSession], now: i64) -> String {
    let future = |scope: &Scope| matches!(scope.resource, Resource::FutureSessions { .. });
    let Some(scope) = grant.scopes.iter().find(|scope| !future(scope)).or_else(|| grant.scopes.first()) else {
        return String::new();
    };
    let mut name = match resources.iter().find(|(resource, _)| resource == &scope.resource) {
        Some((_, label)) => label.clone(),
        None => match &scope.resource {
            Resource::Session { id } => remote.iter().find(|session| session.id == *id).map_or_else(|| format!("Session {id}"), session_title),
            resource => resource_label(resource),
        },
    };
    if matches!(scope.resource, Resource::Prompt { .. }) && grant.scopes.iter().any(future) {
        name.push_str(" and every session from now on");
    }
    let actions = &scope.actions;
    let permission = if [Action::Drive, Action::Exec, Action::Write].iter().any(|action| actions.contains(action)) { "drive" }
        else if actions.contains(&Action::Suggest) { "suggest" }
        else if actions.contains(&Action::Fork) { "fork" }
        else { "view" };
    let end = if grant.ended {
        if grant.direction == GrantDirection::Given { "revoked" } else { "revoked by its issuer" }.to_owned()
    } else {
        let mut end = match grant.until_ms.or(grant.expires_ms) {
            None => "no end date".to_owned(),
            Some(at) if at <= now => "expired".to_owned(),
            Some(at) => format!("expires in {}", remaining(at - now)),
        };
        match grant.renews_at_ms {
            Some(at) if at > now => end.push_str(&format!("; renews in {}", remaining(at - now))),
            Some(_) => end.push_str("; renewal due"),
            None => {}
        }
        end
    };
    format!("{name}, {permission}, {end}")
}

fn resource_key(resource: &Resource) -> String {
    serde_json::to_string(resource).unwrap_or_default()
}

fn resources(lease: &Lease, node: &Node, hosts: Vec<String>) -> Vec<(Resource, String)> {
    let mut out = node.resources();
    for host in hosts {
        let resource = Resource::Ssh { host };
        if !out.iter().any(|(existing, _)| existing == &resource) {
            let label = resource_label(&resource);
            out.push((resource, label));
        }
    }
    out.extend((host().surfaces)(lease));
    out
}

async fn load_config(lease: &Lease) -> Result<(Vec<String>, bool)> {
    let data = lease.data_dir().to_path_buf();
    blocking(move || Ok((host().sharing)(&data))).await
}

fn screen_json(inner: &Inner, owner: &str) -> Value {
    match inner.screens.get(owner) {
        None | Some((_, Screen::Panel)) => json!({ "kind": "panel" }),
        Some((id, Screen::Folder(folder))) => json!({
            "kind": "folder",
            "id": id.to_string(),
            "peer": folder.share.peer,
            "peerName": folder.share.name,
            "folder": folder.share.path,
            "canWrite": folder.share.can_write,
            "path": folder.path,
            "entries": folder.entries,
            "file": folder.file.as_ref().map(|file| json!({ "path": file.path, "size": file.size, "binary": file.text.is_none() })),
        }),
        Some((id, Screen::Remote { binding, peer_name })) => {
            let title = binding.journal().ok().and_then(|writer| writer.with_dom(omgui_core_api::session::title)).filter(|title| !title.is_empty());
            let ended = binding.ended();
            let can_drive = binding.can(Action::Drive);
            json!({
                "kind": "remote",
                "id": id.to_string(),
                "peer": binding.peer().to_string(),
                "peerName": peer_name,
                "session": binding.session(),
                "title": title.unwrap_or_else(|| format!("Session {}", binding.session())),
                "canDrive": can_drive,
                "canFork": binding.with_actions(|actions| actions.contains(&Action::Fork)),
                "notice": match ended {
                    Some(reason) => Some(format!("No longer following {peer_name}: {reason}")),
                    None if !can_drive => Some(format!("View only: {peer_name}'s grant doesn't let this node prompt or answer")),
                    None => None,
                },
            })
        }
    }
}

async fn snapshot(Request { lease, app, slot }: &Request, owner: &str) -> Result<Value> {
    let (hosts, legacy_relay) = load_config(lease).await?;
    let inner = slot.inner.lock().await;
    inner.ensure_active(owner)?;
    let now = now_ms();
    let applying = inner.tailscale_applying;
    let node = app.peer_slot().get();
    let mut view = json!({
        "now": now,
        "node": { "running": node.is_some(), "startError": inner.start_error, "notice": legacy_relay.then_some(RELAY_NOTICE) },
        "tailscale": {
            "mode": inner.tailscale.mode,
            "hostname": inner.tailscale.hostname,
            "sshRouting": inner.tailscale.ssh_routing,
            "applying": applying,
            "notice": inner.tailscale_notice,
            "systemDetected": inner.system_tailscale,
            "ready": false,
        },
        "peers": [], "nearby": [], "remoteSessions": [], "sharedFolders": [], "grants": [], "resources": [],
    });
    view["screen"] = screen_json(&inner, owner);
    let tailscale = &mut view["tailscale"];
    let Some(node) = node else {
        tailscale["builtin"] = builtin_state(None, applying);
        tailscale["system"] = line("off: the peer node isn't running", "faint");
        return Ok(view);
    };
    let status = node.status();
    let listening = matches!(status.endpoint, Endpoint::Listening { .. });
    tailscale["ready"] = Value::Bool(listening && !applying);
    tailscale["builtin"] = builtin_state(Some(&status.builtin_tailscale), applying);
    tailscale["system"] = availability_line(&status.tailscale);
    tailscale["systemOff"] = Value::Bool(matches!(status.tailscale, Availability::Off(_)));

    let remote = app.cached_remote_sessions();
    let peers = node.peers();
    let nearby = node.nearby();
    let names: HashMap<_, _> = nearby.iter().filter_map(|peer| Some((peer.key, peer.name.as_ref()?))).collect();
    let known: HashMap<_, _> = peers.iter().map(|peer| (peer.key, peer)).collect();
    let online = |key: NodeId| known.get(&key).is_some_and(|peer| peer.online);
    let name = |key: &NodeId| known.get(key).and_then(|peer| peer.name.as_ref()).filter(|name| !name.is_empty())
        .or_else(|| names.get(key).copied()).cloned().unwrap_or_else(|| key.fmt_short());
    let resources = resources(lease, &node, hosts);
    let key_source = match &status.key_source {
        KeySource::Keychain => "OS keychain".to_owned(),
        KeySource::File { path, keychain_error } => format!("{} (keychain unavailable: {keychain_error})", path.display()),
        KeySource::Memory { reason } => format!("in memory only ({reason})"),
    };
    view["peers"] = peers.iter().map(|peer| json!({
        "key": peer.key.to_string(),
        "name": name(&peer.key),
        "source": match peer.source {
            DiscoverySource::Mdns => "LAN (mDNS)",
            DiscoverySource::Tailscale => "Tailscale",
            DiscoverySource::Manual => "Added by key",
        },
        "online": peer.online,
        "lastSeenMs": peer.last_seen_ms,
        "lastSeen": if peer.online { "now".to_owned() } else { peer.last_seen_ms.map_or_else(|| "never".to_owned(), |at| ago(now, at)) },
        "appVersion": peer.app_version.as_deref().unwrap_or_default(),
        "relation": (host().relation)(&status.app_version, peer.app_version.as_deref()),
        "transport": transport_label(peer.transport),
        "protocol": match peer.shared_protocol { Some(true) => "Shared protocol available", Some(false) => "No shared protocol", None => "Not contacted yet" },
        "hasAddress": !peer.addresses.is_empty(),
    })).collect();
    view["nearby"] = nearby.iter().filter(|nearby| !known.contains_key(&nearby.key)).map(|nearby| json!({
        "key": nearby.key.to_string(),
        "name": name(&nearby.key),
        "source": match nearby.source {
            NearbySource::Mdns => "LAN (mDNS)",
            NearbySource::Tailscale => "Tailscale",
            NearbySource::Incoming => "Connected to this node",
        },
        "seenMs": nearby.seen_ms,
        "lastSeen": "now",
        "appVersion": nearby.app_version.as_deref().unwrap_or_default(),
        "relation": (host().relation)(&status.app_version, nearby.app_version.as_deref()),
    })).collect();
    view["remoteSessions"] = remote.iter().map(|session| json!({
        "peer": session.peer.to_string(),
        "peerName": name(&session.peer),
        "id": session.id,
        "title": session_title(session),
        "harness": session.harness,
        "access": if session.actions.is_empty() { "some prompts".to_owned() } else { session.actions.iter().map(|action| action.as_str()).collect::<Vec<_>>().join(", ") },
        "canDrive": session.actions.contains(&Action::Drive),
        "canFork": session.actions.contains(&Action::Fork),
        "online": online(session.peer),
    })).collect();
    view["sharedFolders"] = node.shared_folders().iter().map(|folder| json!({
        "peer": folder.peer.to_string(),
        "peerName": name(&folder.peer),
        "path": folder.path,
        "canWrite": folder.can_write,
        "online": online(folder.peer),
    })).collect();
    view["grants"] = node.grants().iter().filter(|grant| !grant.scopes.is_empty()).map(|grant| json!({
        "id": grant.id.0,
        "peer": grant.peer.to_string(),
        "peerName": name(&grant.peer),
        "direction": if grant.direction == GrantDirection::Given { "given" } else { "received" },
        "summary": summarize_grant(grant, &resources, &remote, now),
        "reshare": grant.reshare,
        "ended": grant.ended,
    })).collect();
    view["resources"] = resources.iter().map(|(resource, label)| {
        let (initial, choices) = choices(resource);
        json!({
            "key": resource_key(resource),
            "label": label,
            "permissions": choices.iter().map(|(permission, _)| permission).collect::<Vec<_>>(),
            "initial": initial,
            "prompt": matches!(resource, Resource::Prompt { .. }),
            "ssh": matches!(resource, Resource::Ssh { .. }),
        })
    }).collect();
    let details = &mut view["node"];
    details["key"] = status.key.to_string().into();
    details["name"] = status.name.into();
    details["appVersion"] = status.app_version.into();
    details["keySource"] = key_source.into();
    details["endpoint"] = endpoint_line(&status.endpoint);
    details["lan"] = availability_line(&status.mdns);
    details["listening"] = listening.into();
    Ok(view)
}

fn to_string(value: &Value) -> Result<String> {
    serde_json::to_string(value).operation("Serialize peers")
}

struct Request {
    lease: Lease,
    app: Arc<dyn Peers>,
    slot: Arc<Slot>,
}

fn check_owner(inner: &Inner, owner: Option<&str>) -> Result<()> {
    match owner {
        Some(owner) => inner.ensure_active(owner),
        None => Ok(()),
    }
}

impl Request {
    async fn load(data_dir: String, owner: Option<&str>, restart: bool) -> Result<Self> {
        if let Some(owner) = owner { validate_owner(owner)?; }
        let lease = Lease::acquire(data_dir).await?;
        let slot = lease.state().resource::<Slot>();
        check_owner(&*slot.inner.lock().await, owner)?;
        let app = (host().load)(&lease).await?;
        check_owner(&*slot.inner.lock().await, owner)?;
        if restart { slot.stop().await; }
        let mut inner = slot.inner.lock().await;
        check_owner(&inner, owner)?;
        if inner.peers.is_none() {
            let data = lease.data_dir().to_path_buf();
            let mut node = NodeConfig::new(p2p_data_dir(&data), hostname(), env!("CARGO_PKG_VERSION"));
            node.netd = (host().netd)(lease.state());
            let (node, system_tailscale) = blocking(move || {
                (host().configure)(&data, &mut node);
                Ok((node, omgui_exec::program::which("tailscale").is_some()))
            }).await?;
            check_owner(&inner, owner)?;
            inner.tailscale = node.tailscale.clone();
            inner.tailscale_notice = None;
            inner.system_tailscale = system_tailscale;
            inner.peers = Some(app.clone());
            (host().register)(&lease, app.peer_slot());
            inner.start_error = app.start_peer_node(node).await.err().map(|error| error.to_string());
        }
        check_owner(&inner, owner)?;
        drop(inner);
        Ok(Self { lease, app, slot })
    }

    async fn reply(&self, owner: &str) -> Result<String> {
        to_string(&snapshot(self, owner).await?)
    }

    async fn reply_with(&self, owner: &str, mut result: Value) -> Result<String> {
        result["snapshot"] = snapshot(self, owner).await?;
        to_string(&result)
    }
}

async fn with_node(data_dir: String, owner: Option<&str>) -> Result<(Request, Node)> {
    let request = Request::load(data_dir, owner, false).await?;
    let node = request.app.peer_slot().get().ok_or_else(|| Error::from_reason("The peer node isn't running; see the notice from startup"))?;
    Ok((request, node))
}

async fn edit_node(data_dir: String, owner: &str, operation: &str, change: impl AsyncFnOnce(&Node) -> UtilResult<()>) -> Result<String> {
    let (request, node) = with_node(data_dir, Some(owner)).await?;
    change(&node).await.operation(operation)?;
    request.reply(owner).await
}

#[napi]
async fn peers_snapshot(data_dir: String, owner: String) -> Result<String> {
    Request::load(data_dir, Some(&owner), false).await?.reply(&owner).await
}

#[napi]
async fn peers_check_presence(data_dir: String, owner: String) -> Result<String> {
    let (request, node) = with_node(data_dir, Some(&owner)).await?;
    node.refresh_presence().await;
    request.reply(&owner).await
}

#[napi]
async fn peers_restart_node(data_dir: String, owner: String) -> Result<String> {
    Request::load(data_dir, Some(&owner), true).await?.reply(&owner).await
}

#[napi]
async fn peers_add_peer(data_dir: String, owner: String, key: String, address: String) -> Result<String> {
    validate_owner(&owner)?;
    let address = address.trim();
    invalid_if(address.len() > 512 || address.chars().any(char::is_control),
        "Invalid address")?;
    let (request, node) = with_node(data_dir, Some(&owner)).await?;
    let key = key.trim();
    invalid_if(key.is_empty(), "Enter a peer's public key")?;
    if let Some(problem) = key_problem(key, node.key()) {
        return Err(invalid(problem));
    }
    node.add_peer(key, Some(address).filter(|address| !address.is_empty())).await.operation("Add peer")?;
    request.reply(&owner).await
}

#[napi]
async fn peers_add_nearby(data_dir: String, owner: String, key: String) -> Result<String> {
    validate_owner(&owner)?;
    let key = parse_peer(&key)?.to_string();
    edit_node(data_dir, &owner, "Add peer", async |node| node.add_nearby(&key).await).await
}

#[napi]
async fn peers_rename_peer(data_dir: String, owner: String, key: String, name: String) -> Result<String> {
    validate_owner(&owner)?;
    let key = parse_peer(&key)?.to_string();
    let name = name.trim();
    invalid_if(name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control),
        "Enter a peer name of at most 128 characters")?;
    edit_node(data_dir, &owner, "Rename peer", async |node| node.rename_peer(&key, name)).await
}

#[napi]
async fn peers_remove_peer(data_dir: String, owner: String, key: String) -> Result<String> {
    validate_owner(&owner)?;
    let peer = parse_peer(&key)?;
    edit_node(data_dir, &owner, "Remove peer", async |node| node.remove_peer(&peer.to_string())).await
}

#[napi]
async fn peers_issue_grant(data_dir: String, owner: String, input: String, chosen_folder: Option<String>) -> Result<String> {
    validate_owner(&owner)?;
    invalid_if(input.len() > 16 * 1024, "The grant is too large")?;
    let input: GrantInput = serde_json::from_str(&input).map_err(|error| invalid(format!("Invalid grant: {error}")))?;
    invalid_if(input.ttl_hours == 0 || input.ttl_hours > MAX_HOURS,
        "A grant lasts between 1 and 87600 hours")?;
    let peer = parse_peer(&input.peer)?;
    let (request, node) = with_node(data_dir, Some(&owner)).await?;
    fail_if(!node.peers().iter().any(|known| known.key == peer), "Add this peer before granting it access")?;
    let resource = if input.resource == CHOSEN_FOLDER {
        Resource::Folder { path: chosen_folder.ok_or_else(|| invalid("Choose a folder to share first"))? }
    } else {
        let (hosts, _) = load_config(&request.lease).await?;
        resources(&request.lease, &node, hosts).into_iter().map(|(resource, _)| resource).find(|resource| resource_key(resource) == input.resource)
            .ok_or_else(|| Error::from_reason("This resource is no longer available"))?
    };
    invalid_if(matches!(resource, Resource::Ssh { .. }) && !input.ssh_confirmed, "Confirm SSH access before granting it")?;
    let now = now_ms();
    let ttl = i64::try_from(input.ttl_hours * 3_600_000).unwrap_or(i64::MAX);
    let scopes = blocking(move || scopes(resource, input.permission, input.future_sessions, now).operation("Create grant")).await?;
    node.issue_grant(&peer.to_string(), scopes, Some(now.saturating_add(ttl)), input.reshare).await.operation("Create grant")?;
    request.reply(&owner).await
}

#[napi]
async fn peers_renew_grant(data_dir: String, owner: String, grant: String) -> Result<String> {
    validate_owner(&owner)?;
    let id = parse_grant_id(grant)?;
    let (request, node) = with_node(data_dir, Some(&owner)).await?;
    let record = node.issued_grants().operation("Renew grant")?.into_iter().find(|record| record.id == id)
        .ok_or_else(|| Error::from_reason("Renew grant: unknown grant"))?;
    let until = record.until_ms.map(|until| now_ms().saturating_add((until - record.created_ms).max(60_000)));
    node.renew_grant(&id, until).await.operation("Renew grant")?;
    request.reply(&owner).await
}

#[napi]
async fn peers_revoke_grant(data_dir: String, owner: String, grant: String) -> Result<String> {
    validate_owner(&owner)?;
    let id = parse_grant_id(grant)?;
    edit_node(data_dir, &owner, "Revoke grant", async |node| node.revoke_grant(&id).await).await
}

#[napi]
async fn peers_scan_tailnet(data_dir: String, owner: String) -> Result<String> {
    let (request, node) = with_node(data_dir, Some(&owner)).await?;
    let found = node.scan_tailscale().await.operation("Scan the tailnet")?;
    request.reply_with(&owner, json!({ "found": found })).await
}

async fn apply_tailscale(data_dir: String, owner: &str, change: impl FnOnce(&mut TailscaleSettings) + Send + 'static, auth_key: Option<String>, logout: bool) -> Result<String> {
    let (request, node) = with_node(data_dir, Some(owner)).await?;
    let settings = {
        let mut inner = request.slot.inner.lock().await;
        inner.ensure_active(owner)?;
        fail_if(inner.tailscale_applying, "A Tailscale change is still being applied")?;
        fail_if((auth_key.is_some() || logout) && inner.tailscale.mode != TailscaleMode::Builtin,
            "Built-in Tailscale is not selected")?;
        inner.tailscale_applying = true;
        inner.tailscale_notice = None;
        inner.tailscale.clone()
    };
    let applied = async {
        let settings = if auth_key.is_some() || logout {
            settings
        } else {
            let data = request.lease.data_dir().to_path_buf();
            blocking(move || (host().save_tailscale)(&data, Box::new(change))).await.map_err(|error| error.to_string())??
        };
        request.slot.inner.lock().await.tailscale = settings.clone();
        let result = if logout { node.tsnet_logout().await } else { node.set_tailscale(settings, auth_key).await };
        result.map_err(|error| error.to_string())
    }.await;
    {
        let mut inner = request.slot.inner.lock().await;
        inner.tailscale_applying = false;
        inner.tailscale_notice = applied.err();
    }
    request.reply(owner).await
}

#[napi]
async fn peers_set_tailscale_mode(data_dir: String, owner: String, mode: String) -> Result<String> {
    validate_owner(&owner)?;
    let mode = TailscaleMode::deserialize(Value::String(mode)).map_err(|_| invalid("Invalid Tailscale mode"))?;
    apply_tailscale(data_dir, &owner, move |settings| settings.mode = mode, None, false).await
}

#[napi]
async fn peers_save_tailscale_settings(data_dir: String, owner: String, hostname: String, ssh_routing: bool) -> Result<String> {
    validate_owner(&owner)?;
    let hostname = hostname.trim().to_owned();
    invalid_if(hostname.len() > 63 || hostname.chars().any(char::is_control),
        "The Tailscale hostname must be at most 63 characters")?;
    apply_tailscale(data_dir, &owner, move |settings| {
        settings.hostname = hostname;
        settings.ssh_routing = ssh_routing;
    }, None, false).await
}

#[napi]
async fn peers_submit_tailscale_auth_key(data_dir: String, owner: String, auth_key: String) -> Result<String> {
    validate_owner(&owner)?;
    let auth_key = auth_key.trim().to_owned();
    invalid_if(auth_key.is_empty() || auth_key.len() > 512 || auth_key.chars().any(char::is_control),
        "Enter a Tailscale auth key")?;
    apply_tailscale(data_dir, &owner, |_| {}, Some(auth_key), false).await
}

#[napi]
async fn peers_tailscale_logout(data_dir: String, owner: String) -> Result<String> {
    validate_owner(&owner)?;
    apply_tailscale(data_dir, &owner, |_| {}, None, true).await
}

#[napi]
async fn peers_tailscale_auth_url(data_dir: String) -> Result<Option<String>> {
    let (_request, node) = with_node(data_dir, None).await?;
    Ok(match node.status().builtin_tailscale {
        BuiltinTailscaleState::NeedsLogin { auth_url } => auth_url.filter(|url| !url.is_empty()),
        _ => None,
    })
}

#[cfg(not(test))]
#[napi]
async fn web_start(data_dir: String, port: u32, token: String) -> Result<String> {
    let port = u16::try_from(port).ok().filter(|port| *port != 0).ok_or_else(|| invalid("Invalid web app port"))?;
    invalid_if(!omgui_napi::valid_hex_token(&token, 64), "Invalid web app token")?;
    let (_request, node) = with_node(data_dir, None).await?;
    node.start_web(port, &token).await.operation("Start the web app")
}

#[cfg(not(test))]
#[napi]
async fn web_stop(data_dir: String) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let Some(node) = (host().load)(&lease).await?.peer_slot().get() else { return Ok(()) };
    node.stop_web().await.operation("Stop the web app")
}

#[napi]
async fn peers_open_folder(data_dir: String, owner: String, peer: String, folder: String) -> Result<String> {
    validate_owner(&owner)?;
    let peer = parse_peer(&peer)?;
    let (request, node) = with_node(data_dir, Some(&owner)).await?;
    let share = node.shared_folders().into_iter().find(|share| share.peer == peer && share.path == folder)
        .ok_or_else(|| Error::from_reason("This folder is no longer shared with this node"))?;
    let entries = node.list_folder(&peer.to_string(), &share.path, "").await
        .map_err(|error| Error::from_reason(format!("{} didn't list the folder: {error}", node.peer_name(&peer))))?;
    let share = Share {
        peer: peer.to_string(), name: node.peer_name(&peer),
        path: share.path, can_write: share.can_write,
    };
    request.slot.inner.lock().await.open_screen(owner.clone(), Screen::Folder(Folder { share: Arc::new(share), entries, ..Default::default() }))?;
    request.reply(&owner).await
}

async fn folder_request<F: FnOnce(&mut Folder)>(
    data_dir: String, owner: &str, screen: String,
    run: impl AsyncFnOnce(&Node, &Share, String) -> Result<F>,
) -> Result<String> {
    let (request, node) = with_node(data_dir, Some(owner)).await?;
    let (share, shown) = {
        let mut inner = request.slot.inner.lock().await;
        let folder = inner.folder(owner, &screen)?;
        (folder.share.clone(), folder.path.clone())
    };
    let apply = run(&node, &share, shown).await?;
    {
        let mut inner = request.slot.inner.lock().await;
        inner.ensure_active(owner)?;
        if let Some((_, Screen::Folder(folder))) = inner.screens.get_mut(owner)
            && Arc::ptr_eq(&folder.share, &share)
        {
            apply(folder);
        }
    }
    request.reply(owner).await
}

#[napi]
async fn peers_list_folder(data_dir: String, owner: String, screen: String, path: String) -> Result<String> {
    validate_owner(&owner)?;
    let path = relative_path(&path, false)?;
    folder_request(data_dir, &owner, screen, async move |node, target, _| {
        let entries = node.list_folder(&target.peer, &target.path, &path).await
            .map_err(|error| Error::from_reason(format!("{} didn't list the folder: {error}", target.name)))?;
        Ok(move |folder: &mut Folder| (folder.path, folder.entries) = (path, entries))
    }).await
}

#[napi]
async fn peers_open_folder_file(data_dir: String, owner: String, screen: String, path: String) -> Result<String> {
    validate_owner(&owner)?;
    let path = relative_path(&path, true)?;
    folder_request(data_dir, &owner, screen, async move |node, target, _| {
        let bytes = node.read_folder_file(&target.peer, &target.path, &path).await
            .map_err(|error| Error::from_reason(format!("{} didn't open {path}: {error}", target.name)))?;
        let size = bytes.len();
        let text = (size <= MAX_PREVIEW_BYTES).then(|| String::from_utf8(bytes).ok().filter(|text| !text.contains('\0'))).flatten();
        Ok(move |folder: &mut Folder| folder.file = Some(OpenFile { path, size, text }))
    }).await
}

#[napi]
async fn peers_folder_file_text(data_dir: String, owner: String, screen: String, path: String) -> Result<Option<String>> {
    validate_owner(&owner)?;
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    let mut inner = slot.inner.lock().await;
    let folder = inner.folder(&owner, &screen)?;
    Ok(folder.file.as_ref().filter(|file| file.path == path).and_then(|file| file.text.clone()))
}

#[napi]
async fn peers_save_folder_file(data_dir: String, owner: String, screen: String, path: String, content: String) -> Result<String> {
    validate_owner(&owner)?;
    let path = relative_path(&path, true)?;
    folder_request(data_dir, &owner, screen, async move |node, target, shown| {
        if !target.can_write {
            return Err(Error::from_reason(format!("{} shared this folder read only", target.name)));
        }
        node.write_folder_file(&target.peer, &target.path, &path, content.as_bytes()).await
            .map_err(|error| Error::from_reason(format!("{} didn't save {path}: {error}", target.name)))?;
        let entries = node.list_folder(&target.peer, &target.path, &shown).await.ok();
        Ok(move |folder: &mut Folder| {
            if let Some(entries) = entries.filter(|_| folder.path == shown) { folder.entries = entries; }
            if let Some(file) = folder.file.as_mut().filter(|file| file.path == path) {
                file.size = content.len();
                file.text = Some(content);
            }
        })
    }).await
}

#[napi]
async fn peers_close_folder_file(data_dir: String, owner: String, screen: String) -> Result<String> {
    let request = Request::load(data_dir, Some(&owner), false).await?;
    request.slot.inner.lock().await.folder(&owner, &screen)?.file = None;
    request.reply(&owner).await
}

#[napi]
async fn peers_close_screen(data_dir: String, owner: String, screen: String) -> Result<String> {
    let request = Request::load(data_dir, Some(&owner), false).await?;
    {
        let mut inner = request.slot.inner.lock().await;
        inner.require_screen(&owner, &screen)?;
        inner.close_screen(&owner);
    }
    request.reply(&owner).await
}

#[napi]
async fn peers_open_remote_session(data_dir: String, owner: String, peer: String, session: String) -> Result<String> {
    validate_owner(&owner)?;
    let peer = parse_peer(&peer)?;
    let session = parse_session(&session)?;
    let (request, node) = with_node(data_dir, Some(&owner)).await?;
    let binding = request.app.open_remote_session(&peer.to_string(), session).await.operation("Open the remote session")?;
    {
        let mut inner = request.slot.inner.lock().await;
        if inner.released.contains(&owner) {
            request.app.close_remote_session(&binding);
            return Err(Error::from_reason(OWNER_CLOSED));
        }
        if !inner.peers.as_ref().is_some_and(|current| Arc::ptr_eq(current, &request.app)) {
            request.app.close_remote_session(&binding);
            return Err(Error::from_reason("The peer node isn't running; see the notice from startup"));
        }
        if matches!(inner.screens.get(&owner), Some((_, Screen::Remote { binding: open, .. })) if open.same_binding(&binding)) {
            request.app.close_remote_session(&binding);
        } else {
            inner.open_screen(owner.clone(), Screen::Remote { peer_name: node.peer_name(&peer), binding })?;
        }
    }
    request.reply(&owner).await
}

async fn remote_binding(data_dir: String, owner: &str, screen: &str) -> Result<(Lease, RemoteBinding)> {
    validate_owner(owner)?;
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    match slot.inner.lock().await.require_screen(owner, screen)? {
        Screen::Remote { binding, .. } => Ok((lease, binding.clone())),
        _ => Err(Error::from_reason("No remote session is open")),
    }
}

#[napi]
async fn peers_remote_transcript(data_dir: String, owner: String, screen: String) -> Result<String> {
    let (_lease, binding) = remote_binding(data_dir, &owner, &screen).await?;
    let dom = binding.snapshot().unwrap_or_else(|_| Dom::new());
    to_string(&(host().project)(&dom))
}

async fn drive(data_dir: String, owner: &str, screen: &str) -> Result<(Lease, RemoteBinding)> {
    let (lease, binding) = remote_binding(data_dir, owner, screen).await?;
    match binding.ended() {
        Some(reason) => Err(Error::from_reason(format!("No longer following this session: {reason}"))),
        None if !binding.can(Action::Drive) => Err(Error::from_reason("View only: the peer's grant doesn't let this node prompt or answer")),
        None => Ok((lease, binding)),
    }
}

#[napi]
async fn peers_send_remote_prompt(data_dir: String, owner: String, screen: String, text: String) -> Result<()> {
    validate_owner(&owner)?;
    let text = text.trim().to_owned();
    invalid_if(text.is_empty() || text.len() > 256 * 1024, "Enter a message to send")?;
    let (_lease, binding) = drive(data_dir, &owner, &screen).await?;
    binding.send(Prompt { text, ..Default::default() }).await.operation("Send to the remote session")
}

#[napi]
async fn peers_answer_remote_decision(data_dir: String, owner: String, screen: String, decision: String, values: Vec<String>, reason: String) -> Result<()> {
    let (_lease, binding) = drive(data_dir, &owner, &screen).await?;
    let (id, reply) = binding.journal().operation("Read the remote session")?
        .with_dom(|dom| (host().decision)(dom, &decision, values, reason))?;
    binding.answer(id, Answer { by: String::new(), ..reply }).await.operation("Answer the remote session")
}

#[napi]
async fn peers_fork_remote_session(data_dir: String, owner: String, peer: String, session: String) -> Result<String> {
    validate_owner(&owner)?;
    let peer = parse_peer(&peer)?;
    let session = parse_session(&session)?;
    let (request, _) = with_node(data_dir, Some(&owner)).await?;
    let id = request.app.fork_remote_session(&peer.to_string(), session).await.operation("Fork the remote session")?;
    request.reply_with(&owner, json!({ "sessionId": id })).await
}

#[napi]
async fn peers_release(data_dir: String, owner: String) -> Result<()> {
    validate_owner(&owner)?;
    let Some(lease) = omgui_napi::existing(data_dir).await? else { return Ok(()) };
    let slot = lease.state().resource::<Slot>();
    slot.inner.lock().await.release_owner(owner);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_napi::test_host::{expect_invalid, expect_message, expect_reason as rejects, response, with_workspace};

    fn owner(ch: char) -> String { ch.to_string().repeat(32) }

    async fn with_offline_node(run: impl AsyncFnOnce(&str, &Slot, String)) {
        with_workspace(async |dir| {
            let app = omgui_app_node::offline_peers(dir).await;
            let slot = Lease::acquire(dir.into()).await.unwrap().state().resource::<Slot>();
            slot.inner.lock().await.peers = Some(app);
            run(dir, &slot, omgui_app_node::test_peer_id().to_string()).await;
        }).await;
    }

    #[tokio::test]
    async fn offline_peer_edits_round_trip_without_adding_this_node() {
        with_offline_node(async |dir, _, key| {
            let o = owner('a');
            expect_invalid(peers_snapshot(dir.into(), "bad".into()).await);
            let initial = response(peers_snapshot(dir.into(), o.clone()).await);
            assert_eq!(initial["node"]["listening"], false);
            let own = initial["node"]["key"].as_str().unwrap();
            rejects(peers_add_peer(dir.into(), o.clone(), own.into(), String::new()).await, OWN_KEY);

            let added = response(peers_add_peer(dir.into(), o.clone(), key.clone(), String::new()).await);
            assert_eq!(added["peers"].as_array().unwrap().len(), 1);
            assert_eq!(added["peers"][0]["key"], key);
            assert_eq!(added["peers"][0]["online"], false);
            let renamed = response(peers_rename_peer(dir.into(), o.clone(), key.clone(), "  Studio  ".into()).await);
            assert_eq!(renamed["peers"][0]["name"], "Studio");
            assert_eq!(response(peers_snapshot(dir.into(), o.clone()).await)["peers"][0]["name"], "Studio");
            let removed = response(peers_remove_peer(dir.into(), o, key).await);
            assert_eq!(removed["peers"], json!([]));
        }).await;
    }

    #[tokio::test]
    async fn offline_grants_require_a_saved_peer_and_revocation_survives_refresh() {
        with_offline_node(async |dir, _, key| {
            let o = owner('a');
            let input = json!({
                "peer":key, "resource":"folder", "permission":"view", "ttlHours":1,
                "reshare":false, "futureSessions":false, "sshConfirmed":false
            }).to_string();
            rejects(peers_issue_grant(dir.into(), o.clone(), input.clone(), Some(dir.into())).await, "Add this peer before granting it access");
            rejects(peers_add_nearby(dir.into(), o.clone(), "not-a-key".into()).await, INVALID_KEY);
            peers_add_peer(dir.into(), o.clone(), key.clone(), String::new()).await.unwrap();
            let issued = response(peers_issue_grant(dir.into(), o.clone(), input, Some(dir.into())).await);
            let grant = &issued["grants"][0];
            assert_eq!(grant["peer"], key);
            assert_eq!(grant["direction"], "given");
            assert_eq!(grant["ended"], false);
            let id = grant["id"].as_str().unwrap().to_owned();
            let renewed = response(peers_renew_grant(dir.into(), o.clone(), id.clone()).await);
            assert_eq!(renewed["grants"][0]["id"], id);
            assert_eq!(renewed["grants"][0]["ended"], false);
            peers_revoke_grant(dir.into(), o.clone(), id).await.unwrap();
            let refreshed = response(peers_check_presence(dir.into(), o).await);
            assert_eq!(refreshed["peers"][0]["online"], false);
            assert_eq!(refreshed["grants"][0]["ended"], true);
        }).await;
    }

    #[tokio::test]
    async fn disabled_tailscale_keeps_settings_without_discovery_or_login() {
        with_offline_node(async |dir, _, _| {
            let o = owner('a');
            let disabled = response(peers_set_tailscale_mode(dir.into(), o.clone(), "off".into()).await);
            assert_eq!(disabled["tailscale"]["mode"], "off");
            rejects(peers_set_tailscale_mode(dir.into(), o.clone(), "Off".into()).await, "Invalid Tailscale mode");
            let saved = response(peers_save_tailscale_settings(dir.into(), o.clone(), "  studio  ".into(), false).await);
            assert_eq!(saved["tailscale"]["hostname"], "studio");
            assert_eq!(saved["tailscale"]["ready"], false);
            expect_message(peers_scan_tailnet(dir.into(), o.clone()).await, "Tailscale discovery is off");
            assert_eq!(peers_tailscale_auth_url(dir.into()).await.unwrap(), None);
            rejects(peers_submit_tailscale_auth_key(dir.into(), o.clone(), "  ".into()).await, "Enter a Tailscale auth key");
            rejects(peers_tailscale_logout(dir.into(), o.clone()).await, "Built-in Tailscale is not selected");

            omgui_napi::shutdown(dir.into()).await.unwrap();
            rejects(peers_restart_node(dir.into(), o).await, "The desktop workspace has shut down");
        }).await;
    }

    #[tokio::test]
    async fn folder_preview_is_private_to_the_current_screen_and_read_only() {
        with_offline_node(async |dir, slot, peer| {
            let o = owner('a');
            rejects(peers_open_folder(dir.into(), o.clone(), peer.clone(), "/srv".into()).await, "This folder is no longer shared with this node");
            let share = || Arc::new(Share { peer: peer.clone(), name: "Studio".into(), path: "/srv".into(), can_write: false });
            slot.inner.lock().await.open_screen(o.clone(), Screen::Folder(Folder {
                share: share(),
                entries: vec![FolderEntry { name: "a".into(), dir: false, size: 6 }],
                file: Some(OpenFile { path: "a".into(), size: 6, text: Some("secret".into()) }),
                ..Default::default()
            })).unwrap();
            let view = response(peers_snapshot(dir.into(), o.clone()).await);
            assert_eq!(view["screen"]["entries"], json!([{"name":"a","dir":false,"size":6}]));
            assert_eq!(view["screen"]["file"], json!({"path":"a","size":6,"binary":false}));
            assert_eq!(peers_folder_file_text(dir.into(), o.clone(), "1".into(), "b".into()).await.unwrap(), None);
            rejects(peers_save_folder_file(dir.into(), o.clone(), "1".into(), "a".into(), "edit".into()).await, "Studio shared this folder read only");
            assert_eq!(peers_folder_file_text(dir.into(), o.clone(), "1".into(), "a".into()).await.unwrap().as_deref(), Some("secret"));
            let closed = response(peers_close_folder_file(dir.into(), o.clone(), "1".into()).await);
            assert!(closed["screen"]["file"].is_null());
            let reopened = response(folder_request(dir.into(), &o, "1".into(), async |_, _, _| {
                slot.inner.lock().await.open_screen(o.clone(), Screen::Folder(Folder { share: share(), ..Default::default() })).unwrap();
                Ok(|folder: &mut Folder| folder.path = "stale".into())
            }).await);
            assert_eq!(reopened["screen"]["id"], "2");
            assert_eq!(reopened["screen"]["path"], "");
            let panel = response(peers_close_screen(dir.into(), o.clone(), "2".into()).await);
            assert_eq!(panel["screen"]["kind"], "panel");
            rejects(peers_list_folder(dir.into(), o.clone(), "1".into(), String::new()).await, SCREEN_CLOSED);
            rejects(peers_open_folder_file(dir.into(), o, "1".into(), "a".into()).await, SCREEN_CLOSED);
        }).await;
    }

    #[tokio::test]
    async fn independent_owner_screens_use_global_ids_and_isolate_folder_reapply() {
        with_offline_node(async |dir, slot, peer| {
            let first = owner('a');
            let second = owner('b');
            let share = || Arc::new(Share { peer: peer.clone(), name: "Studio".into(), path: "/srv".into(), can_write: false });
            let folder = |text: &str| Screen::Folder(Folder {
                share: share(),
                file: Some(OpenFile { path: "note.txt".into(), size: text.len(), text: Some(text.into()) }),
                ..Default::default()
            });
            let id1 = slot.inner.lock().await.open_screen(first.clone(), folder("alpha")).unwrap();
            let id2 = slot.inner.lock().await.open_screen(second.clone(), folder("beta")).unwrap();
            assert_eq!((id1, id2), (1, 2));

            assert_eq!(response(peers_snapshot(dir.into(), first.clone()).await)["screen"]["id"], "1");
            assert_eq!(response(peers_snapshot(dir.into(), second.clone()).await)["screen"]["id"], "2");
            rejects(peers_list_folder(dir.into(), first.clone(), "2".into(), String::new()).await, SCREEN_CLOSED);
            rejects(peers_folder_file_text(dir.into(), first.clone(), "2".into(), "note.txt".into()).await, SCREEN_CLOSED);
            rejects(peers_close_folder_file(dir.into(), first.clone(), "2".into()).await, SCREEN_CLOSED);
            rejects(peers_close_screen(dir.into(), first.clone(), "2".into()).await, SCREEN_CLOSED);
            assert_eq!(peers_folder_file_text(dir.into(), second.clone(), "2".into(), "note.txt".into()).await.unwrap().as_deref(), Some("beta"));

            let after_stale = response(folder_request(dir.into(), &first, "1".into(), async |_, _, _| {
                slot.inner.lock().await.open_screen(first.clone(), folder("gamma")).unwrap();
                Ok(|folder: &mut Folder| folder.path = "stale".into())
            }).await);
            assert_eq!(after_stale["screen"]["id"], "3");
            assert_eq!(after_stale["screen"]["path"], "");
            assert_eq!(response(peers_snapshot(dir.into(), second.clone()).await)["screen"]["path"], "");

            let closed = response(peers_close_screen(dir.into(), first, "3".into()).await);
            assert_eq!(closed["screen"]["kind"], "panel");
            assert_eq!(response(peers_snapshot(dir.into(), second).await)["screen"]["id"], "2");
        }).await;
    }

    #[tokio::test]
    async fn release_does_not_load_node_and_blocks_released_owner() {
        with_workspace(async |dir| {
            let first = owner('a');
            peers_release(dir.into(), first.clone()).await.unwrap();
            assert!(omgui_napi::existing(dir.into()).await.unwrap().is_none());

            let lease = Lease::acquire(dir.into()).await.unwrap();
            let slot = lease.state().resource::<Slot>();
            drop(lease);
            peers_release(dir.into(), first.clone()).await.unwrap();
            assert!(slot.inner.lock().await.peers.is_none());
            assert!(slot.inner.lock().await.released.contains(&first));
            rejects(peers_snapshot(dir.into(), first).await, OWNER_CLOSED);
        }).await;

        with_offline_node(async |dir, slot, peer| {
            let first = owner('a');
            let second = owner('b');
            let make_folder = || Screen::Folder(Folder {
                share: Arc::new(Share { peer: peer.clone(), name: "Studio".into(), path: "/srv".into(), can_write: false }),
                ..Default::default()
            });
            slot.inner.lock().await.open_screen(first.clone(), make_folder()).unwrap();
            slot.inner.lock().await.open_screen(second.clone(), make_folder()).unwrap();
            peers_release(dir.into(), first.clone()).await.unwrap();
            peers_release(dir.into(), first.clone()).await.unwrap();
            assert_eq!(response(peers_snapshot(dir.into(), second).await)["screen"]["id"], "2");
            rejects(peers_snapshot(dir.into(), first.clone()).await, OWNER_CLOSED);
            rejects(peers_open_folder(dir.into(), first.clone(), peer.clone(), "/srv".into()).await, OWNER_CLOSED);
            rejects(peers_open_remote_session(dir.into(), first.clone(), peer, "s".into()).await, OWNER_CLOSED);
            rejects(peers_close_screen(dir.into(), first.clone(), "1".into()).await, OWNER_CLOSED);
            rejects(peers_remote_transcript(dir.into(), first, "1".into()).await, OWNER_CLOSED);
        }).await;
    }

    #[tokio::test]
    async fn remote_session_actions_reject_invalid_ids_and_stale_screens() {
        with_offline_node(async |dir, _, peer| {
            let o = owner('a');
            rejects(peers_open_remote_session(dir.into(), o.clone(), peer.clone(), String::new()).await, "Invalid remote session id");
            rejects(peers_fork_remote_session(dir.into(), o.clone(), peer, "s".repeat(257)).await, "Invalid remote session id");
            rejects(peers_remote_transcript(dir.into(), o.clone(), "1".into()).await, SCREEN_CLOSED);
            rejects(peers_send_remote_prompt(dir.into(), o.clone(), "1".into(), "hello".into()).await, SCREEN_CLOSED);
            rejects(peers_answer_remote_decision(dir.into(), o, "1".into(), "7".into(), vec!["Allow".into()], String::new()).await, SCREEN_CLOSED);
        }).await;
    }

    #[test]
    fn grant_scopes_use_issue_time_and_resolve_folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap().to_owned();
        let folder = Resource::Folder { path: path.clone() };
        let now = 55;
        assert!(scopes(folder.clone(), Action::Suggest, false, now).is_err());
        assert!(scopes(Resource::Sandbox, Action::View, false, now).is_err());
        assert!(scopes(Resource::Folder { path: "relative".into() }, Action::View, false, now).is_err());

        let future = scopes(Resource::FutureSessions { after_ms: 0 }, Action::View, false, now).unwrap();
        assert_eq!(future[0].resource, Resource::FutureSessions { after_ms: now });

        let resolved = scopes(folder, Action::Drive, false, now).unwrap();
        let real = omgui_exec::paths::canonicalize(&path).unwrap().into_os_string().into_string().unwrap();
        assert_eq!(resolved[0].resource, Resource::Folder { path: real });
        assert_eq!(resolved[0].actions, [Action::Read, Action::Write].into());
    }

    #[test]
    fn prompt_grants_can_cover_future_sessions() {
        let prompt = Resource::Prompt { session: "s".into(), turn: omgui_core_api::NodeId(4) };
        let both = scopes(prompt.clone(), Action::Suggest, true, 9).unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!(both[1].resource, Resource::FutureSessions { after_ms: 9 });
        assert_eq!(scopes(Resource::Session { id: "s".into() }, Action::Fork, true, 9).unwrap().len(), 1);
    }

    #[test]
    fn folder_paths_stay_inside_the_share() {
        assert_eq!(relative_path("", false).unwrap(), "");
        rejects(relative_path("", true), "Choose a file in the shared folder");
        assert_eq!(relative_path("a/b/c.txt", true).unwrap(), "a/b/c.txt");
        for bad in ["../secret", "a/../../b", "/etc/passwd", "a\\b", "a\0b", "./a"] {
            assert!(relative_path(bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn keys_are_checked_against_this_node() {
        let own = omgui_app_node::test_peer_id();
        let other = omgui_app_node::test_peer_id();
        assert_eq!(key_problem(&own.to_string(), own), Some(OWN_KEY));
        assert_eq!(key_problem(&format!("  {own} "), own), Some(OWN_KEY));
        assert_eq!(key_problem("not-a-key", own), Some(INVALID_KEY));
        assert_eq!(key_problem("", own), None);
        assert_eq!(key_problem(&other.to_string(), own), None);
    }

    #[test]
    fn permissions_match_the_native_form() {
        for action in [Action::Read, Action::Write, Action::Exec] {
            assert!(Permission::deserialize(json!(action)).is_err());
        }
        assert_eq!(choices(&Resource::Ssh { host: "h".into() }).0, Action::View);
        assert_eq!(choices(&Resource::Sandbox).0, Action::Drive);
        assert_eq!(choices(&Resource::Session { id: "s".into() }).0, Action::Fork);
        assert!(actions(&Resource::Folder { path: "/".into() }, Action::Fork).is_none());
        assert_eq!(actions(&Resource::Ssh { host: "h".into() }, Action::Drive), Some(&[Action::Read, Action::Write, Action::Exec][..]));
    }

    #[test]
    fn screen_operations_reject_another_or_closed_screen() {
        let mut inner = Inner::default();
        let first = owner('a');
        let second = owner('b');
        assert!(inner.require_screen(&first, "1").is_err());
        assert_eq!(inner.open_screen(first.clone(), Screen::Folder(Folder::default())).unwrap(), 1);
        assert_eq!(inner.open_screen(first.clone(), Screen::Folder(Folder::default())).unwrap(), 2);
        for (id, accepted) in [("02", false), ("2", true), ("1", false), ("", false), ("2a", false)] {
            assert_eq!(inner.require_screen(&first, id).is_ok(), accepted, "screen {id:?}");
        }
        assert!(inner.require_screen(&second, "2").is_err());
        inner.close_screen(&first);
        assert!(inner.require_screen(&first, "2").is_err());
    }

    #[test]
    fn remaining_rounds_up_to_the_unit() {
        for (ms, expected) in [(30_000, "30s"), (61_000, "2m"), (3_600_000, "1h"), (90_000_000, "2d")] {
            assert_eq!(remaining(ms), expected, "{ms} ms");
        }
    }
}
