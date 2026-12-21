pub mod control;
pub mod extra;
pub mod folder;
pub mod session;

use crate::NodeId;
use crate::auth::DEFAULT_MAX_INACTIVE_PEERS;
use crate::node::{Inner, Node};
use crate::transport::{Connection, SendHalf, Stream};
use crate::wire::{self, Envelope};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, Result};
use std::collections::{BTreeMap, HashMap, hash_map::Entry};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ResourceLimits {
    pub max_inbound_conns_per_peer: usize,
    pub max_inbound_conns_global: usize,
    pub max_pending_streams_per_peer: usize,
    pub max_pending_streams_global: usize,
    pub max_streams_per_peer: usize,
    pub max_streams_global: usize,
    pub max_blocking_jobs_per_peer: usize,
    pub max_blocking_jobs_global: usize,
    pub max_transfer_bytes_per_peer: usize,
    pub max_transfer_bytes_global: usize,
    pub max_folder_list_entries: usize,
    pub max_folder_list_bytes: usize,
    pub max_folder_list_frame_bytes: usize,
    pub max_inactive_grant_peers: usize,
    pub handshake_idle_timeout: Duration,
    pub io_idle_timeout: Duration,
    pub overload_reply_timeout: Duration,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_inbound_conns_per_peer: 32,
            max_inbound_conns_global: 256,
            max_pending_streams_per_peer: 16,
            max_pending_streams_global: 128,
            max_streams_per_peer: 16,
            max_streams_global: 128,
            max_blocking_jobs_per_peer: 16,
            max_blocking_jobs_global: 128,
            max_transfer_bytes_per_peer: 24 * 1024 * 1024,
            max_transfer_bytes_global: 64 * 1024 * 1024,
            max_folder_list_entries: 4096,
            max_folder_list_bytes: 4 * 1024 * 1024,
            max_folder_list_frame_bytes: 512 * 1024,
            max_inactive_grant_peers: DEFAULT_MAX_INACTIVE_PEERS,
            handshake_idle_timeout: Duration::from_secs(15),
            io_idle_timeout: Duration::from_secs(30),
            overload_reply_timeout: Duration::from_millis(50),
        }
    }
}

#[derive(Default)]
struct QuotaState {
    global_used: usize,
    per_peer: HashMap<NodeId, usize>,
}

pub(crate) struct PeerQuota {
    per_peer_limit: usize,
    global_limit: usize,
    resource: &'static str,
    state: Mutex<QuotaState>,
}

impl PeerQuota {
    pub fn new(per_peer_limit: usize, global_limit: usize, resource: &'static str) -> Arc<Self> {
        Arc::new(Self {
            per_peer_limit,
            global_limit,
            resource,
            state: Mutex::default(),
        })
    }

    pub fn try_reserve(self: &Arc<Self>, peer: NodeId, amount: usize) -> Result<QuotaReservation> {
        let mut reservation = QuotaReservation { quota: self.clone(), peer, amount: 0 };
        reservation.grow(amount)?;
        Ok(reservation)
    }

    #[cfg(test)]
    pub fn used(&self) -> (usize, usize) {
        let state = self.state.locked();
        (state.global_used, state.per_peer.len())
    }

    #[cfg(test)]
    pub fn peer_used(&self, peer: &NodeId) -> usize {
        self.state.locked().per_peer.get(peer).copied().unwrap_or(0)
    }
}

pub(crate) struct QuotaReservation {
    quota: Arc<PeerQuota>,
    peer: NodeId,
    amount: usize,
}

impl QuotaReservation {
    pub fn grow(&mut self, additional: usize) -> Result<()> {
        if additional == 0 {
            return Ok(());
        }
        let quota = &self.quota;
        let QuotaState { global_used, per_peer } = &mut *quota.state.locked();
        let entry = per_peer.entry(self.peer);
        let used = match &entry {
            Entry::Occupied(peer) => *peer.get(),
            Entry::Vacant(_) => 0,
        };
        let next = |used: usize, limit, scope| used.checked_add(additional).filter(|&n| n <= limit)
            .ok_or_else(|| omgui_util_api::error::err(Errc::Busy, format!("server busy; {scope} {} limit reached", quota.resource)));
        let peer_total = next(used, quota.per_peer_limit, "peer")?;
        *global_used = next(*global_used, quota.global_limit, "global")?;
        entry.insert_entry(peer_total);
        self.amount += additional;
        Ok(())
    }
}

impl Drop for QuotaReservation {
    fn drop(&mut self) {
        if self.amount == 0 {
            return;
        }
        let mut state = self.quota.state.locked();
        state.global_used = state.global_used.saturating_sub(self.amount);
        if let Entry::Occupied(mut peer) = state.per_peer.entry(self.peer) {
            if *peer.get() <= self.amount {
                peer.remove();
            } else {
                *peer.get_mut() -= self.amount;
            }
        }
    }
}

#[cfg_attr(test, derive(Clone))]
pub(crate) struct ProtocolState {
    limits: ResourceLimits,
    pub streams: Arc<PeerQuota>,
    transfer_memory: Arc<PeerQuota>,
    blocking_jobs: Arc<PeerQuota>,
    #[cfg(test)]
    drive: std::sync::OnceLock<Arc<tests::Barrier<()>>>,
    #[cfg(test)]
    on_stage: Option<Arc<tests::Barrier<folder::Stage>>>,
}

impl ProtocolState {
    pub fn new(limits: ResourceLimits) -> Self {
        Self {
            streams: PeerQuota::new(limits.max_streams_per_peer, limits.max_streams_global, "stream"),
            transfer_memory: PeerQuota::new(limits.max_transfer_bytes_per_peer, limits.max_transfer_bytes_global, "transfer memory"),
            blocking_jobs: PeerQuota::new(limits.max_blocking_jobs_per_peer, limits.max_blocking_jobs_global, "blocking work"),
            limits,
            #[cfg(test)]
            drive: Default::default(),
            #[cfg(test)]
            on_stage: None,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Protocol {
    Control,
    Session,
    Folder,
    Added(Arc<extra::AddedProtocol>),
}

pub(crate) static PROTOCOLS: &[(&[u8], Protocol)] = &[
    (wire::CONTROL, Protocol::Control),
    (wire::SESSION, Protocol::Session),
    (wire::FOLDER, Protocol::Folder),
];

pub(crate) struct Router {
    node: Weak<Inner>,
    routes: BTreeMap<Vec<u8>, Protocol>,
}

impl Router {
    pub fn new(node: Weak<Inner>, added: Vec<extra::AddedProtocol>) -> Self {
        let builtins = PROTOCOLS.iter().map(|(label, protocol)| (label.to_vec(), protocol.clone()));
        let mut routes: BTreeMap<_, _> = builtins.collect();
        for protocol in added {
            routes.insert(protocol.label(), Protocol::Added(Arc::new(protocol)));
        }
        Self { node, routes }
    }

    pub fn labels(&self) -> impl Iterator<Item = &[u8]> {
        self.routes.keys().map(Vec::as_slice)
    }

    pub fn node(&self) -> Option<Node> {
        self.node.upgrade().map(Node)
    }

    pub fn dispatch(&self, conn: Arc<Connection>) {
        match self.routes.get(conn.alpn.as_slice()) {
            Some(protocol) => {
                tokio::spawn(protocol.clone().accept(self.node.clone(), conn));
            }
            None => conn.close(0x404, "no handler"),
        }
    }
}

impl Protocol {
    async fn overloaded(&self, tx: &mut SendHalf, reason: String) -> Result<()> {
        match self {
            Self::Control => wire::send(tx, &wire::ControlFrame::ack(Some(reason))).await,
            _ => wire::send(tx, &wire::Frame::ack(Some(reason))).await,
        }
    }

    async fn accept(self, node: Weak<Inner>, conn: Arc<Connection>) {
        let peer = conn.peer;
        while let Ok(mut stream) = conn.accept_stream().await {
            let Some(inner) = node.upgrade() else { return };
            let permit = match inner.protocols.streams.try_reserve(peer, 1) {
                Ok(permit) => permit,
                Err(error) => {
                    let timeout = inner.config.limits.overload_reply_timeout;
                    let _ = tokio::time::timeout(timeout, self.overloaded(&mut stream.send, error.message)).await;
                    continue;
                }
            };
            let (protocol, conn) = (self.clone(), conn.clone());
            tokio::spawn(async move {
                let _permit = permit;
                let node = Node(inner);
                if conn.alpn.as_slice() != wire::CONTROL {
                    node.peer_connected(peer);
                }
                let result = match &protocol {
                    Self::Control => conn.serve("control stream closed", control::serve(&node, &conn, &mut stream)).await,
                    Self::Session => conn.serve("session stream closed", session::serve(&node, peer, stream)).await,
                    Self::Folder => conn.serve("folder request cancelled", folder::serve(&node, &conn, &mut stream)).await,
                    Self::Added(added) => conn.serve("protocol stream closed", extra::serve(&node, peer, stream, added)).await,
                };
                if let Err(error) = result {
                    tracing::debug!(%peer, %error, "peer stream ended");
                }
            });
        }
    }
}

pub(crate) async fn open(node: &Node, peer: NodeId, label: &[u8], opening: &impl prost::Message) -> Result<(Arc<Connection>, Stream)> {
    let timeout = node.0.config.limits.handshake_idle_timeout;
    let conn = node.dial(peer, label).await?;
    node.peer_connected(peer);
    let mut stream = tokio::time::timeout(timeout, conn.open_stream())
        .await
        .map_err(|_| omgui_util_api::error::err(Errc::Timeout, "opening the stream timed out"))??;
    let handshake = async {
        wire::send_idle(&mut stream.send, opening, timeout).await?;
        tokio::time::timeout(timeout, node.0.grants.present(peer, &mut stream))
            .await
            .map_err(|_| omgui_util_api::error::err(Errc::Timeout, "presenting grants timed out"))??;
        Ok::<(), Error>(())
    };
    if let Err(error) = handshake.await {
        conn.close(0, "handshake failed");
        return Err(error);
    }
    Ok((conn, stream))
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_trust::NodeIdentity;
    use tokio::sync::oneshot::{Receiver, Sender};

    struct Signals {
        entered: Sender<()>,
        wait: Receiver<()>,
        done: Sender<()>,
    }

    pub(super) struct Barrier<T> {
        target: T,
        signals: Mutex<Option<Signals>>,
    }

    impl<T: PartialEq> Barrier<T> {
        pub(super) fn at(target: T) -> (Self, Receiver<()>, Sender<()>, Receiver<()>) {
            use tokio::sync::oneshot;
            let (entered, reached) = oneshot::channel();
            let (release, wait) = oneshot::channel();
            let (done, finished) = oneshot::channel();
            let signals = Mutex::new(Some(Signals { entered, wait, done }));
            (Self { target, signals }, reached, release, finished)
        }

        pub(super) fn enter(&self, stage: T) -> Option<(Receiver<()>, Sender<()>)> {
            if stage != self.target {
                return None;
            }
            let Signals { entered, wait, done } = self.signals.locked().take()?;
            let _ = entered.send(());
            Some((wait, done))
        }
    }

    impl PeerQuota {
        pub(super) async fn wait_empty(&self, attempts: usize, delay: Duration) {
            crate::test_peers::wait_until(attempts, delay, async || self.used() == (0, 0)).await;
            assert_eq!(self.used(), (0, 0));
        }
    }

    #[test]
    fn peer_quota_bounds_per_peer_before_global_without_starving_unrelated_peers() {
        let quota = PeerQuota::new(2, 4, "stream");
        let peers = [(); 2].map(|()| NodeIdentity::generate().unwrap().public_key());
        let held = peers.map(|peer| {
            let reservations = [(); 2].map(|()| quota.try_reserve(peer, 1).unwrap());
            let err = quota.try_reserve(peer, 1).err().unwrap();
            assert_eq!(err.code, Errc::Busy, "{peer}");
            assert!(err.message.contains("peer"), "{peer}: {err:?}");
            reservations
        });
        let third = NodeIdentity::generate().unwrap().public_key();
        let denied = quota.try_reserve(third, 1).err().unwrap();
        assert_eq!(denied.code, Errc::Busy);
        assert!(denied.message.contains("global"));
        assert_eq!(quota.used(), (4, 2));

        drop(held);
        assert_eq!(quota.used(), (0, 0));
        for peer in peers {
            assert_eq!(quota.peer_used(&peer), 0, "{peer}");
        }
    }

    #[test]
    fn quota_reservation_grow_checks_per_peer_before_global_atomically() {
        let quota = PeerQuota::new(100, 150, "transfer memory");
        let peer_a = NodeIdentity::generate().unwrap().public_key();
        let peer_b = NodeIdentity::generate().unwrap().public_key();

        let mut a = quota.try_reserve(peer_a, 60).unwrap();
        let _b = quota.try_reserve(peer_b, 80).unwrap();
        assert_eq!(a.grow(20).unwrap_err().code, Errc::Busy);
        assert_eq!(quota.peer_used(&peer_a), 60);
        assert_eq!(quota.used(), (140, 2));
        a.grow(10).unwrap();
        assert_eq!(quota.peer_used(&peer_a), 70);
        assert_eq!(quota.used(), (150, 2));
    }
}
