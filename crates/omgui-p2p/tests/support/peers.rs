use super::{Endpoint, Node, NodeConfig, NodeSlot};
use omgui_bus::{Authorize, JournalOptions, Store};
use omgui_core_api::{Dom, Draft, ElementKind, NodeId as DomNodeId, Value, attr};
use omgui_session::library::Library;
use omgui_trust::{Action, GrantId, GrantStore, KeySource, NodeIdentity, Resource, Scope};
use omgui_util_api::error::Result;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct Peer {
    pub(crate) node: Node,
    pub(crate) library: Arc<Library>,
    pub(crate) grants: Arc<GrantStore>,
    _slot: NodeSlot,
    _dir: tempfile::TempDir,
}

pub(crate) async fn peer(name: &str) -> Peer { peer_with(name, |_| {}).await }

pub(crate) fn node_parts(
    root: &std::path::Path,
    name: &str,
    authorize: Arc<dyn Authorize>,
) -> (NodeConfig, NodeIdentity, Arc<Library>, Arc<GrantStore>) {
    let config = NodeConfig::new(root.join("node"), name, "0.4.2");
    let identity = NodeIdentity::generate().unwrap();
    let store = Store::new(root.join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, identity.public_key().into(), authorize));
    let grants = Arc::new(GrantStore::open(&root.join("grants.db")).unwrap());
    (config, identity, library, grants)
}

pub(crate) async fn peer_with(name: &str, configure: impl FnOnce(&mut NodeConfig)) -> Peer {
    let dir = tempfile::tempdir().unwrap();
    let slot = NodeSlot::default();
    let (mut config, identity, library, grants) = node_parts(dir.path(), name, Arc::new(slot.authorizer()));
    config.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    config.mdns = false;
    config.presence_interval = Duration::from_secs(3600);
    configure(&mut config);
    let node = Node::open(config, KeySource::Keychain, library.clone(), grants.authority(&identity)).unwrap();
    slot.set(Some(node.clone()));
    node.start().await.unwrap();
    Peer { node, library, grants, _slot: slot, _dir: dir }
}

pub(crate) async fn pair(owner: &str, guest: &str) -> (Peer, Peer) {
    pair_with(owner, guest, |_| {}).await
}

pub(crate) async fn pair_with(owner: &str, guest: &str, configure: impl FnOnce(&mut NodeConfig)) -> (Peer, Peer) {
    let (owner, guest) = (peer_with(owner, configure).await, peer(guest).await);
    meet(&owner.node, &guest.node).await;
    (owner, guest)
}

pub(crate) async fn meet(owner: &Node, guest: &Node) {
    guest.add_peer(&owner.key().to_string(), Some(&addresses(owner).0.to_string())).await.unwrap();
    owner.add_peer(&guest.key().to_string(), Some(&addresses(guest).0.to_string())).await.unwrap();
}

pub(crate) fn addresses(node: &Node) -> (SocketAddr, SocketAddr) {
    match node.status().endpoint {
        Endpoint::Listening { udp, tcp } => (udp[0], tcp),
        other => panic!("not listening: {other:?}"),
    }
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn shared_folder() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let base = omgui_exec::paths::canonicalize(temp.path()).unwrap();
    let share = base.join("share");
    std::fs::create_dir_all(&share).unwrap();
    (temp, base, share)
}

pub(crate) fn session_root(id: &str, harness: &str, owner: &str, created: i64, extra: impl IntoIterator<Item = (&'static str, Value)>) -> Draft {
    let attrs = [
        (attr::ID, Value::from(id)),
        (attr::HARNESS, harness.into()),
        (attr::NODE, owner.into()),
        (attr::CREATED, created.into()),
    ];
    Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs.into_iter().chain(extra), "")
}

pub(crate) async fn share_session(owner: &Peer, guest: &Peer, session: &str, action: Action) -> GrantId {
    grant(&owner.node, &guest.node, Resource::Session { id: session.into() }, action).await
}

pub(crate) fn first_message(dom: &Dom) -> DomNodeId { dom.iter().find(|n| n.kind == ElementKind::Message).unwrap().id }

pub(crate) async fn grant(owner: &Node, guest: &Node, resource: Resource, action: Action) -> GrantId {
    owner.issue_grant(&guest.key().to_string(), vec![Scope::new(resource, [action]).unwrap()], None, false).await.unwrap()
}

pub(crate) async fn expect_delivery<T>(guest: &Node, id: GrantId, contact: impl Future<Output = Result<T>>) {
    let mut events = guest.events();
    contact.await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !guest.grants().iter().any(|grant| grant.id == id) {
            events.recv().await.unwrap();
        }
    }).await.expect("the issuer did not deliver the pending grant on contact");
}

pub(crate) async fn wait_until(attempts: usize, delay: Duration, mut check: impl AsyncFnMut() -> bool) -> bool {
    for _ in 0..attempts {
        if check().await {
            return true;
        }
        tokio::time::sleep(delay).await;
    }
    false
}
