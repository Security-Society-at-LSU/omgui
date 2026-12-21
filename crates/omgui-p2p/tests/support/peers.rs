use super::{Endpoint, Node, NodeConfig, NodeSlot};
use omgui_bus::{JournalOptions, Store};
use omgui_core_api::{Dom, ElementKind, NodeId as DomNodeId};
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

pub(crate) async fn peer_with(name: &str, configure: impl FnOnce(&mut NodeConfig)) -> Peer {
    let dir = tempfile::tempdir().unwrap();
    let mut config = NodeConfig::new(dir.path().join("node"), name, "0.4.2");
    config.bind = SocketAddr::from(([127, 0, 0, 1], 0));
    config.mdns = false;
    config.presence_interval = Duration::from_secs(3600);
    configure(&mut config);
    let identity = NodeIdentity::generate().unwrap();
    let store = Store::new(dir.path().join("sessions"), JournalOptions::default()).unwrap();
    let slot = NodeSlot::default();
    let library = Arc::new(Library::new(store, identity.public_key().into(), Arc::new(slot.authorizer())));
    let grants = Arc::new(GrantStore::open(&dir.path().join("grants.db")).unwrap());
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

pub(crate) async fn wait_until(attempts: usize, delay: Duration, mut check: impl FnMut() -> bool) -> bool {
    for _ in 0..attempts {
        if check() {
            return true;
        }
        tokio::time::sleep(delay).await;
    }
    false
}
