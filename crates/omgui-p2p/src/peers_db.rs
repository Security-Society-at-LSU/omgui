use crate::discovery::{NearbyPeer, NearbySource, merge_addresses};
use crate::transport::TransportKind;
use crate::wire::{self, Hello};
use crate::NodeId;
use omgui_util_api::error::{Errc, Error, Result};
use omgui_util_api::time::now_ms;
use rusqlite::{Connection, ToSql, params};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;

omgui_util_api::str_enum! {
    pub DiscoverySource { Manual => "manual", Mdns => "mdns", Tailscale => "tailscale" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerInfo {
    pub key: NodeId,
    pub name: Option<String>,
    pub addresses: Vec<SocketAddr>,
    pub source: DiscoverySource,
    pub online: bool,
    pub last_seen_ms: Option<i64>,
    pub app_version: Option<String>,
    pub transport: Option<TransportKind>,
    pub shared_protocol: Option<bool>,
    pub protocols: Vec<String>,
}

const COLUMNS: &str = "SELECT key, name, addresses, discovery_source, online, last_seen_ms, app_version FROM net_peers";

pub(crate) struct PeerDirectory {
    db: Connection,
    nearby: HashMap<NodeId, NearbyPeer>,
    transports: HashMap<NodeId, TransportKind>,
    protocols: HashMap<NodeId, (bool, Vec<String>)>,
}

impl PeerDirectory {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).map_err(db_error)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS net_peers (key TEXT PRIMARY KEY NOT NULL, name TEXT, addresses TEXT NOT NULL DEFAULT '[]',
             discovery_source TEXT NOT NULL, online INTEGER NOT NULL DEFAULT 0, last_seen_ms INTEGER, app_version TEXT);",
        ).map_err(db_error)?;
        Ok(Self { db, nearby: HashMap::new(), transports: HashMap::new(), protocols: HashMap::new() })
    }

    pub fn save(&mut self, key: &NodeId, manual: Option<&[SocketAddr]>) -> Result<()> {
        let nearby = self.nearby.get(key);
        let name = nearby.and_then(|peer| peer.name.as_deref());
        let (addresses, source, version) = match manual {
            Some(addresses) => (addresses, DiscoverySource::Manual, None),
            None => {
                let peer = nearby.ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, format!("unknown peer {key}")))?;
                let source = match peer.source {
                    NearbySource::Mdns => DiscoverySource::Mdns,
                    NearbySource::Tailscale => DiscoverySource::Tailscale,
                    NearbySource::Incoming => DiscoverySource::Manual,
                };
                (peer.addresses.as_slice(), source, peer.app_version.as_ref())
            }
        };
        self.db.execute(
            "INSERT INTO net_peers (key, name, addresses, discovery_source) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(key) DO UPDATE SET name = COALESCE(excluded.name, net_peers.name),
               addresses = CASE WHEN excluded.addresses = '[]' THEN net_peers.addresses ELSE excluded.addresses END,
               discovery_source = excluded.discovery_source",
            params![key.to_string(), name, json(addresses), source.as_str()],
        ).map_err(db_error)?;
        if let Some(version) = version {
            self.update(key, "app_version = ?2", &[version]);
        }
        self.nearby.remove(key);
        Ok(())
    }

    fn lookup(&self, key: &NodeId) -> Option<PeerInfo> {
        let mut stmt = self.db.prepare_cached(&format!("{COLUMNS} WHERE key = ?1")).ok()?;
        stmt.query_and_then([key.to_string()], row).ok()?.next()?.ok()
    }

    pub fn saved<T>(&self, project: impl Fn(PeerInfo) -> Option<T>) -> Vec<T> {
        let Ok(mut stmt) = self.db.prepare_cached(&format!("{COLUMNS} ORDER BY key")) else { return Vec::new() };
        stmt.query_and_then([], row).map(|rows| rows.flatten().filter_map(project).collect()).unwrap_or_default()
    }

    pub fn list(&self) -> Vec<PeerInfo> {
        self.saved(|mut peer| {
            peer.transport = self.transports.get(&peer.key).copied().filter(|_| peer.online);
            if let Some((shared, protocols)) = self.protocols.get(&peer.key) {
                peer.shared_protocol = Some(*shared);
                peer.protocols.clone_from(protocols);
            }
            Some(peer)
        })
    }

    pub fn nearby(&self) -> Vec<NearbyPeer> {
        let mut nearby: Vec<_> = self.nearby.values().cloned().collect();
        nearby.sort_by(|a, b| b.seen_ms.cmp(&a.seen_ms).then_with(|| a.key.cmp(&b.key)));
        nearby
    }

    fn update(&self, key: &NodeId, set: &str, values: &[&dyn ToSql]) -> bool {
        let key = key.to_string();
        let params = rusqlite::params_from_iter(std::iter::once(&key as &dyn ToSql).chain(values.iter().copied()));
        self.db.prepare_cached(&format!("UPDATE net_peers SET {set} WHERE key = ?1"))
            .and_then(|mut stmt| stmt.execute(params)).is_ok_and(|n| n != 0)
    }

    pub fn rename(&self, key: &NodeId, name: &str) -> bool { self.update(key, "name = ?2", &[&name]) }

    pub fn remove(&mut self, key: &NodeId) -> bool {
        self.transports.remove(key);
        self.db.execute("DELETE FROM net_peers WHERE key = ?1", [key.to_string()]).is_ok_and(|n| n != 0)
    }

    pub fn clear_transports(&mut self) { self.transports.clear(); }

    pub fn offline(&mut self, key: &NodeId) {
        self.update(key, "online = 0", &[]);
        self.transports.remove(key);
    }

    pub fn name(&self, key: &NodeId) -> String {
        self.lookup(key).and_then(|p| p.name).filter(|n| !n.is_empty())
            .or_else(|| self.nearby.get(key)?.name.clone()).unwrap_or_else(|| key.fmt_short())
    }

    pub fn hints(&self, key: &NodeId) -> Vec<SocketAddr> {
        let saved = self.lookup(key).map(|p| p.addresses).unwrap_or_default();
        let nearby = self.nearby.get(key).map(|n| n.addresses.clone()).unwrap_or_default();
        merge_addresses(nearby, saved, false)
    }

    pub fn found(&mut self, peer: NearbyPeer) {
        match self.lookup(&peer.key) {
            Some(saved) if peer.addresses.is_empty() || saved.addresses == peer.addresses => {}
            Some(saved) => {
                let addresses = merge_addresses(saved.addresses, peer.addresses, peer.source == NearbySource::Mdns);
                self.update(&peer.key, "addresses = ?2", &[&json(&addresses)]);
            }
            None => match self.nearby.entry(peer.key) {
                std::collections::hash_map::Entry::Occupied(mut known) => known.get_mut().merge(peer),
                std::collections::hash_map::Entry::Vacant(slot) => { slot.insert(peer); }
            },
        }
    }

    pub fn observe(&mut self, peer: NodeId, hello: &Hello, kind: TransportKind, dial_back: Option<SocketAddr>) {
        let labels: Vec<String> = hello.protocols.iter().map(|p| format!("{}/{}", p.name, p.version)).collect();
        let known = self.update(&peer, "app_version = ?2, online = 1, last_seen_ms = ?3, name = CASE WHEN name IS NULL OR name = '' THEN NULLIF(?4, '') ELSE name END",
            &[&hello.app_version, &now_ms(), &hello.name]);
        self.transports.insert(peer, kind);
        if !known || dial_back.is_some() {
            let name = (!hello.name.is_empty()).then(|| hello.name.clone());
            let mut sighting = NearbyPeer::new(peer, NearbySource::Incoming, name, dial_back.into_iter().collect());
            sighting.app_version = Some(hello.app_version.clone());
            sighting.protocols.clone_from(&labels);
            self.found(sighting);
        }
        let shared = labels.iter().any(|label| label.as_bytes() == wire::SESSION);
        self.protocols.insert(peer, (shared, labels));
    }
}

fn db_error(e: rusqlite::Error) -> Error { omgui_util_api::error::err(Errc::Io, format!("peers database: {e}")) }

fn json(addresses: &[SocketAddr]) -> String { serde_json::to_string(addresses).unwrap_or_else(|_| "[]".into()) }

fn row(row: &rusqlite::Row<'_>) -> Result<PeerInfo, Box<dyn std::error::Error>> {
    Ok(PeerInfo {
        key: row.get_ref(0)?.as_str()?.parse()?,
        name: row.get(1)?,
        addresses: serde_json::from_str(row.get_ref(2)?.as_str()?)?,
        source: row.get_ref(3)?.as_str()?.parse()?,
        online: row.get(4)?,
        last_seen_ms: row.get(5)?,
        app_version: row.get(6)?,
        transport: None,
        shared_protocol: None,
        protocols: Vec::new(),
    })
}
