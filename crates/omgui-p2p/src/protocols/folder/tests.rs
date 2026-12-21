use super::*;
use crate::auth::{Clock, Refuse};
use crate::node::{Node, NodeConfig};
use omgui_bus::{JournalOptions, Store};
use omgui_bus_api::NodeKey;
use omgui_session::library::Library;
#[cfg(any(target_os = "linux", windows))]
use omgui_trust::Narrowing;
use omgui_trust::{GrantId, GrantSpec, GrantStore, KeySource, NodeIdentity, Resource, Scope};
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::sync::oneshot::{Receiver, Sender};
use std::sync::atomic::AtomicI64;
#[cfg(any(target_os = "linux", windows))]
use std::time::Duration;
use tempfile::TempDir;
use tokio::task::JoinHandle;

struct Transfer {
    client: Stream,
    _close: watch::Sender<bool>,
    server: JoinHandle<Result<()>>,
}

impl Transfer {
    async fn upload(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(CHUNK) {
            wire::send(&mut self.client.send, &FolderRequest { data: chunk.to_vec(), ..Default::default() }).await.unwrap();
        }
    }

    async fn finish(mut self) -> Result<FolderReply> {
        let reply = wire::expect(&mut self.client.recv).await;
        drop(self.client);
        self.server.await.unwrap().unwrap();
        reply
    }

    #[cfg(any(target_os = "linux", windows))]
    fn disconnect(&self) {
        self._close.send_replace(true);
    }

    #[cfg(any(target_os = "linux", windows))]
    async fn cancelled(mut self) {
        assert_eq!(self.server.await.unwrap().unwrap_err().code, Errc::Cancelled);
        assert!(wire::expect::<FolderReply>(&mut self.client.recv).await.is_err());
    }
}

#[derive(Clone)]
struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    fn new(now_ms: i64) -> Self { Self(Arc::new(AtomicI64::new(now_ms))) }

    fn clock(&self) -> Clock {
        let now = Arc::clone(&self.0);
        Clock::custom(move || now.load(Ordering::Acquire))
    }

    fn now(&self) -> i64 { self.0.load(Ordering::Acquire) }
    fn set(&self, ms: i64) { self.0.store(ms, Ordering::Release); }
    fn advance(&self, delta_ms: i64) { self.0.fetch_add(delta_ms, Ordering::AcqRel); }
}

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
    #[cfg(any(target_os = "linux", windows))]
    fn at(target: T) -> (Arc<Self>, Receiver<()>, Sender<()>, Receiver<()>) {
        use tokio::sync::oneshot;
        let (entered, reached) = oneshot::channel();
        let (release, wait) = oneshot::channel();
        let (done, finished) = oneshot::channel();
        let signals = Mutex::new(Some(Signals { entered, wait, done }));
        (Arc::new(Self { target, signals }), reached, release, finished)
    }

    pub(super) fn enter(&self, stage: T) -> Option<(Receiver<()>, Sender<()>)> {
        if stage != self.target {
            return None;
        }
        let Signals { entered, wait, done } = self.signals.lock().unwrap().take()?;
        let _ = entered.send(());
        Some((wait, done))
    }
}

struct FolderHarness {
    _dir: TempDir,
    clock: ManualClock,
    owner_identity: NodeIdentity,
    owner_store: Arc<GrantStore>,
    owner_grants: Arc<GrantService>,
    guest_grants: GrantService,
    share_dir: PathBuf,
    #[cfg(any(target_os = "linux", windows))]
    outside_dir: PathBuf,
}

impl FolderHarness {
    fn new(initial_ms: i64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = omgui_exec::paths::canonicalize(dir.path()).unwrap();
        let share_dir = base.join("share");
        std::fs::create_dir_all(share_dir.join("docs")).unwrap();
        #[cfg(any(target_os = "linux", windows))]
        let outside_dir = {
            let outside_dir = base.join("outside");
            std::fs::create_dir_all(&outside_dir).unwrap();
            std::fs::write(outside_dir.join("secret.txt"), b"outside").unwrap();
            outside_dir
        };
        std::fs::write(share_dir.join("notes.txt"), b"original").unwrap();
        std::fs::write(share_dir.join("empty.txt"), b"").unwrap();

        let clock = ManualClock::new(initial_ms);
        let owner_identity = NodeIdentity::generate().unwrap();
        let guest_identity = NodeIdentity::generate().unwrap();
        let owner_store = Arc::new(GrantStore::open(&base.join("owner_grants.db")).unwrap());
        let guest_store = Arc::new(GrantStore::open(&base.join("guest_grants.db")).unwrap());
        let owner_grants = Arc::new(GrantService::with_clock(owner_store.authority(&owner_identity), 60_000, clock.clock()));
        let guest_grants = GrantService::with_clock(guest_store.authority(&guest_identity), 60_000, clock.clock());

        Self {
            _dir: dir,
            clock,
            owner_identity,
            owner_store,
            owner_grants,
            guest_grants,
            share_dir,
            #[cfg(any(target_os = "linux", windows))]
            outside_dir,
        }
    }

    fn folder(&self) -> String { self.share_dir.to_str().unwrap().to_owned() }

    fn issue(&self, action: Action, until: i64) -> GrantId {
        let now = self.clock.now();
        let ttl_ms = (until - now).min(omgui_trust::DEFAULT_TTL_MS);
        let scope = Scope::new(Resource::Folder { path: self.folder() }, [action]).unwrap();
        let issued = self
            .owner_store
            .issue(&self.owner_identity, self.guest_grants.key(), GrantSpec { scopes: vec![scope], ttl_ms, reshare: false, until_ms: Some(until) }, now)
            .unwrap();
        self.guest_grants.receive(self.owner_identity.public_key(), &issued.token, &[]).unwrap();
        issued.id
    }

    #[cfg(any(target_os = "linux", windows))]
    fn revoke(&self, id: &GrantId) {
        self.owner_store.revoke(&self.owner_identity.public_key(), id, self.clock.now()).unwrap();
    }

    async fn open(&self, guest: &GrantService, request: FolderRequest, state: State) -> Result<Transfer> {
        let (mut client, mut server) = crate::transport::duplex_pair();
        let grants = self.owner_grants.clone();
        let peer = guest.key();
        let (close, closed) = watch::channel(false);
        let task = tokio::spawn(async move { serve_inner(&grants, peer, &mut server, closed, Arc::new(state)).await });
        wire::send(&mut client.send, &request).await.unwrap();
        guest.present(self.owner_identity.public_key(), &mut client).await.unwrap();
        match wire::expect::<FolderReply>(&mut client.recv).await {
            Ok(reply) => assert!(reply.ready),
            Err(err) => {
                drop(client);
                task.await.unwrap().unwrap();
                return Err(err);
            }
        }
        Ok(Transfer { client, _close: close, server: task })
    }

    fn request(&self, op: Op, path: &str, size: usize) -> FolderRequest {
        FolderRequest { op: op.as_str().into(), folder: self.folder(), path: path.into(), size: size as u64, data: Vec::new() }
    }

    async fn exchange(&self, op: Op, path: &str, upload: &[u8], state: State) -> Result<FolderReply> {
        let request = self.request(op, path, upload.len());
        let mut transfer = self.open(&self.guest_grants, request, state).await?;
        transfer.upload(upload).await;
        transfer.finish().await
    }
}

#[cfg(any(target_os = "linux", windows))]
impl FolderHarness {
    async fn pause(&self, stage: Stage, path: &str, upload: &[u8], mut state: State)
        -> (Transfer, Sender<()>)
    {
        let (gate, reached, release, _) = Barrier::at(stage);
        state.on_stage = Some(gate);
        let op = match stage {
            Stage::ListRelease => Op::List,
            Stage::ReadRelease(_) => Op::Read,
            Stage::WriteCommit => Op::Write,
        };
        let request = self.request(op, path, upload.len());
        let mut transfer = self.open(&self.guest_grants, request, state).await.unwrap();
        transfer.upload(upload).await;
        if let Stage::ReadRelease(n) = stage {
            for _ in 0..n {
                let chunk = wire::expect::<FolderReply>(&mut transfer.client.recv).await.unwrap();
                assert_eq!(chunk.data.len(), CHUNK);
                assert!(!chunk.done);
            }
        }
        reached.await.unwrap();
        (transfer, release)
    }

    async fn interrupt(&self, stage: Stage, path: &str, upload: &[u8], change: impl FnOnce()) -> Result<FolderReply> {
        let (transfer, release) = self.pause(stage, path, upload, State::default()).await;
        change();
        release.send(()).unwrap();
        transfer.finish().await
    }

    async fn lose_grant(&self, stage: Stage, path: &str, upload: &[u8], revoke: bool) {
        let action = if stage == Stage::WriteCommit { Action::Write } else { Action::Read };
        let id = self.issue(action, 5_000);
        let err = self.interrupt(stage, path, upload, || {
            if revoke {
                self.revoke(&id);
            } else {
                self.clock.set(5_000);
            }
        }).await.unwrap_err();
        assert_eq!(err.code, Errc::Rejected);
        assert!(err.message.contains("no grant"), "{err:?}");
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn authorized_list_read_and_write_succeed_before_expiry() {
    let h = FolderHarness::new(1_000);
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
    h.issue(Action::Write, 10_000);

    h.clock.set(9_999);
    let listed = h.exchange(Op::List, "", &[], State::default()).await.unwrap();
    assert!(listed.done);
    assert_eq!(listed.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["docs", "empty.txt", "notes.txt"]);

    let empty = h.exchange(Op::Read, "empty.txt", &[], State::default()).await.unwrap();
    assert!(empty.done);
    assert!(empty.data.is_empty());

    let request = h.request(Op::Read, "docs/big.bin", 0);
    let mut transfer = h.open(&h.guest_grants, request, State::default()).await.unwrap();
    for chunk in big.chunks(CHUNK).take(2) {
        let reply = wire::expect::<FolderReply>(&mut transfer.client.recv).await.unwrap();
        assert!(!reply.done);
        assert_eq!(reply.data, chunk);
    }
    let last = transfer.finish().await.unwrap();
    assert!(last.done);
    assert_eq!(last.data, big[2 * CHUNK..]);

    for (path, bytes) in [("sub/copied.bin", big.as_slice()), ("empty_out.txt", &[])] {
        assert!(h.exchange(Op::Write, path, bytes, State::default()).await.unwrap().done);
        assert_eq!(std::fs::read(h.share_dir.join(path)).unwrap(), bytes);
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn list_refuses_data_release_when_grant_expires_or_is_revoked_before_reply() {
    for revoke in [false, true] {
        FolderHarness::new(1_000).lose_grant(Stage::ListRelease, "", &[], revoke).await;
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn read_refuses_data_release_when_grant_expires_before_first_chunk_or_empty_file() {
    for path in ["empty.txt", "notes.txt"] {
        FolderHarness::new(1_000).lose_grant(Stage::ReadRelease(0), path, &[], false).await;
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn read_stops_releasing_chunks_when_grant_expires_or_revokes_between_chunks() {
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();
    for revoke in [false, true] {
        let h = FolderHarness::new(1_000);
        std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
        h.lose_grant(Stage::ReadRelease(1), "docs/big.bin", &[], revoke).await;
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn revoking_root_grant_of_reshared_chain_stops_read_release() {
    let h = FolderHarness::new(1_000);
    let mid_identity = NodeIdentity::generate().unwrap();
    let mid_store = Arc::new(GrantStore::open(&h.outside_dir.join("mid_grants.db")).unwrap());
    let scope = Scope::new(Resource::Folder { path: h.folder() }, [Action::Read]).unwrap();
    let root_issued = h
        .owner_store
        .issue(&h.owner_identity, mid_identity.public_key(), GrantSpec { scopes: vec![scope], ttl_ms: 10_000, reshare: true, until_ms: Some(11_000) }, 1_000)
        .unwrap();
    mid_store.receive(&mid_identity.public_key(), &h.owner_identity.public_key(), &root_issued.token).unwrap();
    let reshared = mid_store
        .reshare(&mid_identity, &root_issued.id, h.guest_grants.key(), Narrowing { scopes: None, ttl_ms: 10_000, reshare: false }, 1_000)
        .unwrap();
    h.guest_grants.receive(mid_identity.public_key(), &reshared.token, h.owner_identity.public_key().as_bytes()).unwrap();

    let err = h.interrupt(Stage::ReadRelease(0), "notes.txt", &[], || h.revoke(&root_issued.id)).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_reports_busy_when_commit_admission_is_exhausted_after_upload() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);
    let peer = h.guest_grants.key();
    let blocking_jobs = PeerQuota::new(1, 1, "blocking work");
    let state = State { blocking_jobs: blocking_jobs.clone(), ..State::default() };
    let pause = h.pause(Stage::WriteCommit, "notes.txt", b"updated", state);
    let (transfer, release) = tokio::time::timeout(Duration::from_secs(5), pause).await.unwrap();
    let _permit = blocking_jobs.try_reserve(peer, 1).unwrap();
    release.send(()).unwrap();
    let err = transfer.finish().await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("blocking work"), "{err:?}");
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_refuses_commit_when_grant_expires_or_revokes_without_partial_mutation() {
    let h = FolderHarness::new(1_000);
    let payload: Vec<u8> = (0..700_000u32).map(|i| (i % 239) as u8).collect();
    h.lose_grant(Stage::WriteCommit, "notes.txt", &payload, false).await;
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let h = FolderHarness::new(1_000);
    h.lose_grant(Stage::WriteCommit, "never_created/file.bin", &[], true).await;
    assert!(!h.share_dir.join("never_created").exists());
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn cancellation_aborts_list_and_read_before_data_release() {
    let h = FolderHarness::new(1_000);
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
    h.issue(Action::Read, 10_000);

    for (stage, path) in [(Stage::ListRelease, ""), (Stage::ReadRelease(1), "docs/big.bin")] {
        let (transfer, release) = h.pause(stage, path, &[], State::default()).await;
        transfer.disconnect();
        release.send(()).unwrap();
        transfer.cancelled().await;
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn cancellation_and_abort_prevent_write_commit_without_partial_mutation() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);

    let request = h.request(Op::Write, "notes.txt", 1024);
    let mut partial = h.open(&h.guest_grants, request, State::default()).await.unwrap();
    partial.upload(&[b'x'; 256]).await;
    partial.disconnect();
    assert_eq!(partial.server.await.unwrap().unwrap_err().code, Errc::Cancelled);
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let (transfer, release) = h.pause(Stage::WriteCommit, "new_sub/out.txt", b"hello", State::default()).await;
    transfer.disconnect();
    release.send(()).unwrap();
    transfer.cancelled().await;
    assert!(!h.share_dir.join("new_sub").exists());

    let (mut transfer, _release) = h.pause(Stage::WriteCommit, "notes.txt", b"changed", State::default()).await;
    transfer.server.abort();
    assert!(transfer.server.await.unwrap_err().is_cancelled());
    assert!(wire::expect::<FolderReply>(&mut transfer.client.recv).await.is_err());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let (on_blocking, entered, release, done) = Barrier::at(BlockingStage::Write);
    let state = State { on_blocking: Some(on_blocking), ..State::default() };
    let budget = state.blocking_jobs.clone();
    let mut blocked = h.open(&h.guest_grants, h.request(Op::Write, "notes.txt", 1), state).await.unwrap();
    blocked.upload(b"x").await;
    entered.await.unwrap();
    blocked.server.abort();
    assert!(blocked.server.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    done.await.unwrap();
    wait_for_reclaim(&budget).await;
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let request = h.request(Op::Write, "notes.txt", 100);
    let mut partial = h.open(&h.guest_grants, request, State::default()).await.unwrap();
    partial.upload(b"part").await;
    drop(partial.client.send);
    let reply = wire::expect::<FolderReply>(&mut partial.client.recv).await;
    assert!(matches!(reply, Err(e) if e.code == Errc::Rejected));
    partial.server.await.unwrap().unwrap();
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn write_rejects_symlink_introduced_before_commit_without_mutating_target() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);
    let err = h.interrupt(Stage::WriteCommit, "late_link.txt", b"changed", || {
        std::os::unix::fs::symlink(h.outside_dir.join("secret.txt"), h.share_dir.join("late_link.txt")).unwrap();
    }).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert_eq!(std::fs::read(h.outside_dir.join("secret.txt")).unwrap(), b"outside");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_stays_anchored_to_retained_root_when_folder_is_renamed_before_commit() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);
    let moved = h.share_dir.parent().unwrap().join("share_moved");
    let reply = h.interrupt(Stage::WriteCommit, "anchored.txt", b"changed", || {
        std::fs::rename(&h.share_dir, &moved).unwrap();
        #[cfg(target_os = "linux")]
        std::os::unix::fs::symlink(&h.outside_dir, &h.share_dir).unwrap();
        #[cfg(windows)]
        std::fs::create_dir(&h.share_dir).unwrap();
    }).await.unwrap();
    assert!(reply.done);
    assert_eq!(std::fs::read(moved.join("anchored.txt")).unwrap(), b"changed");
    assert!(!h.outside_dir.join("anchored.txt").exists());
    #[cfg(windows)]
    assert!(!h.share_dir.join("anchored.txt").exists());
}

#[tokio::test]
async fn invalid_openings_are_rejected_before_accepting_an_upload() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);
    let mut unknown = h.request(Op::Write, "notes.txt", 1);
    unknown.op = "invalid".into();
    let oversized = h.request(Op::Write, "notes.txt", MAX_FILE as usize + 1);
    for (request, message) in [(unknown, "unknown folder request"), (oversized, "files over 16 MiB can't be written over the peer link")] {
        let Err(err) = h.open(&h.guest_grants, request, State::default()).await else {
            panic!("accepted an invalid upload");
        };
        assert_eq!(err.code, Errc::Rejected);
        assert_eq!(err.message, message);
    }
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

#[tokio::test]
async fn node_open_with_clock_respects_injected_clock_for_grants_and_shared_folders() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(1_000);
    let owner_id = NodeIdentity::generate().unwrap();
    let guest_id = NodeIdentity::generate().unwrap();

    let open_node = |sub: &str, id: &NodeIdentity| {
        let root = dir.path().join(sub);
        let store = Store::new(root.join("sessions"), JournalOptions::default()).unwrap();
        let lib = Arc::new(Library::new(store, NodeKey(id.public_key().0), Arc::new(Refuse)));
        let grants = Arc::new(GrantStore::open(&root.join("grants.db")).unwrap());
        let cfg = NodeConfig::new(root.join("node"), sub, "0.4.2");
        Node::open_with_clock(cfg, KeySource::Keychain, lib, grants.authority(id), clock.clock()).unwrap()
    };

    let owner = open_node("owner", &owner_id);
    let guest = open_node("guest", &guest_id);
    let share = dir.path().join("shared");
    std::fs::create_dir_all(&share).unwrap();
    let folder = omgui_exec::paths::canonicalize(&share).unwrap().to_str().unwrap().to_owned();
    let scope = Scope::new(Resource::Folder { path: folder.clone() }, [Action::Read]).unwrap();

    let id = owner.issue_grant(&guest.key().to_string(), vec![scope], Some(5_000), false).await.unwrap();
    let issued = owner.issued_grants().unwrap();
    assert_eq!(issued[0].created_ms, 1_000);
    let raw_token = owner.0.grants.store.renew(&id, &guest.key(), 1_000).unwrap().token;
    guest.0.grants.store.receive(&owner.key(), &raw_token).unwrap();

    clock.set(4_999);
    assert_eq!(guest.shared_folders(), [SharedFolder { peer: owner.key(), path: folder, can_write: false }]);

    clock.advance(1);
    assert!(guest.shared_folders().is_empty());

    clock.advance(500);
    owner.revoke_grant(&id).await.unwrap();
    assert_eq!(owner.issued_grants().unwrap()[0].revoked_ms, Some(5_500));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn folder_list_enforces_frame_entry_and_byte_caps() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Read, 10_000);
    let sub = h.share_dir.join("many");
    std::fs::create_dir_all(&sub).unwrap();
    for i in 0..12 {
        std::fs::write(sub.join(format!("entry_{i:02}_with_a_longer_name.txt")), b"x").unwrap();
    }

    let mut state = State::new(ResourceLimits {
        max_transfer_bytes_per_peer: 1024 * 1024,
        max_transfer_bytes_global: 2 * 1024 * 1024,
        ..ResourceLimits::default()
    });
    let limits = &state.limits;
    for (frame, entries, size, expected) in [
        (128, limits.max_folder_list_entries, limits.max_folder_list_bytes, "frame budget"),
        (1024, 5, limits.max_folder_list_bytes, "entries"),
        (1024, 100, 256, "size limit"),
    ] {
        state.limits.max_folder_list_frame_bytes = frame;
        state.limits.max_folder_list_entries = entries;
        state.limits.max_folder_list_bytes = size;
        let err = h.exchange(Op::List, "many", &[], state.clone()).await.unwrap_err();
        assert_eq!(err.code, Errc::Rejected);
        assert!(err.message.contains(expected), "{err:?}");
        assert_eq!(state.transfer_memory.used(), (0, 0));
    }
}

#[cfg(any(target_os = "linux", windows))]
impl FolderHarness {
    fn other_reader(&self) -> GrantService {
        let identity = NodeIdentity::generate().unwrap();
        let store = Arc::new(GrantStore::open(&self.outside_dir.join("guest_b.db")).unwrap());
        let guest = GrantService::with_clock(store.authority(&identity), 60_000, self.clock.clock());
        let scope = Scope::new(Resource::Folder { path: self.folder() }, [Action::Read]).unwrap();
        let grant = GrantSpec { scopes: vec![scope], ttl_ms: 9_000, reshare: false, until_ms: Some(10_000) };
        let issued = self.owner_store.issue(&self.owner_identity, guest.key(), grant, 1_000).unwrap();
        guest.receive(self.owner_identity.public_key(), &issued.token, &[]).unwrap();
        guest
    }

    async fn assert_reader(&self, guest: &GrantService, state: State, path: &str, bytes: &[u8]) {
        let transfer = self.open(guest, self.request(Op::Read, path, 0), state).await.unwrap();
        assert_eq!(transfer.finish().await.unwrap().data, bytes);
    }

    async fn detach_read(&self, path: &str, mut state: State) -> (Sender<()>, Receiver<()>) {
        let (blocking_hook, entered, release, done) = Barrier::at(BlockingStage::Read);
        state.on_blocking = Some(blocking_hook);
        let request = self.request(Op::Read, path, 0);
        let transfer = self.open(&self.guest_grants, request, state).await.unwrap();
        entered.await.unwrap();
        transfer.disconnect();
        transfer.cancelled().await;
        (release, done)
    }
}

#[cfg(any(target_os = "linux", windows))]
async fn wait_for_reclaim(budget: &PeerQuota) {
    for _ in 0..200 {
        if budget.used() == (0, 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(budget.used(), (0, 0));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn per_peer_memory_limit_isolates_unrelated_peers_and_reclaims_on_completion() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);
    let payload_a = vec![b'a'; 1024];
    std::fs::write(h.share_dir.join("a.bin"), &payload_a).unwrap();

    let guest_b = h.other_reader();
    let payload_b = vec![b'b'; 512];
    std::fs::write(h.share_dir.join("b.bin"), &payload_b).unwrap();

    let limits = ResourceLimits {
        max_transfer_bytes_per_peer: 1024,
        max_transfer_bytes_global: 1536,
        ..ResourceLimits::default()
    };
    let state = State::new(limits);
    let budget = state.transfer_memory.clone();
    let (transfer, release) = h.pause(Stage::ReadRelease(0), "a.bin", &[], state.clone()).await;
    assert_eq!(budget.peer_used(&h.guest_grants.key()), 1024);

    let err = h.exchange(Op::Write, "blocked.bin", &[b'x'; 512], state.clone()).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("peer"), "{err:?}");
    h.assert_reader(&guest_b, state.clone(), "b.bin", &payload_b).await;

    release.send(()).unwrap();
    assert_eq!(transfer.finish().await.unwrap().data, payload_a);
    assert_eq!(budget.used(), (0, 0));

    h.exchange(Op::Write, "ok.bin", &[b'z'; 512], state).await.unwrap();
    assert_eq!(budget.used(), (0, 0));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn detached_blocking_work_retains_owned_memory_reservation_until_finish() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);
    std::fs::write(h.share_dir.join("detached.bin"), vec![b'd'; 1024]).unwrap();

    let limits = ResourceLimits {
        max_transfer_bytes_per_peer: 1024,
        max_transfer_bytes_global: 2048,
        ..ResourceLimits::default()
    };
    let state = State::new(limits);
    let budget = state.transfer_memory.clone();

    let (release, done) = h.detach_read("detached.bin", state.clone()).await;
    assert_eq!(budget.peer_used(&h.guest_grants.key()), 1024);
    let err = h.exchange(Op::Write, "over.bin", &[b'x'; 128], state).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("peer"), "{err:?}");

    release.send(()).unwrap();
    done.await.unwrap();
    wait_for_reclaim(&budget).await;
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn idle_deadlines_timeout_stalls_but_allow_active_slow_progress() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);
    let mut state = State::new(ResourceLimits {
        max_transfer_bytes_per_peer: 4 * 1024 * 1024,
        max_transfer_bytes_global: 8 * 1024 * 1024,
        handshake_idle_timeout: Duration::from_millis(60),
        io_idle_timeout: Duration::from_millis(60),
        ..ResourceLimits::default()
    });
    let budget = state.transfer_memory.clone();
    let request = h.request(Op::Write, "stalled.bin", 1024);
    let mut stalled = h.open(&h.guest_grants, request, state.clone()).await.unwrap();
    stalled.upload(&[b's'; 256]).await;
    assert_eq!(stalled.server.await.unwrap().unwrap_err().code, Errc::Timeout);
    drop(stalled.client);
    assert_eq!(budget.used(), (0, 0));
    assert!(!h.share_dir.join("stalled.bin").exists());

    state.limits.io_idle_timeout = Duration::from_millis(120);
    let request = h.request(Op::Write, "paced.bin", 400);
    let mut paced = h.open(&h.guest_grants, request, state).await.unwrap();
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(45)).await;
        paced.upload(&[b'p'; 100]).await;
    }
    assert!(paced.finish().await.unwrap().done);
    assert_eq!(std::fs::read(h.share_dir.join("paced.bin")).unwrap(), vec![b'p'; 400]);
    assert_eq!(budget.used(), (0, 0));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn detached_blocking_jobs_are_bounded_per_peer_without_starving_unrelated_peers() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Read, 10_000);

    let guest_b = h.other_reader();
    let state = State::new(ResourceLimits {
        max_blocking_jobs_per_peer: 1,
        max_blocking_jobs_global: 2,
        max_transfer_bytes_per_peer: 1024 * 1024,
        max_transfer_bytes_global: 2 * 1024 * 1024,
        ..ResourceLimits::default()
    });
    let blocking_jobs = state.blocking_jobs.clone();
    let (release, done) = h.detach_read("empty.txt", state.clone()).await;
    assert_eq!(blocking_jobs.peer_used(&h.guest_grants.key()), 1);
    let err = h.exchange(Op::Read, "empty.txt", &[], state.clone()).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("blocking work"), "{err:?}");
    h.assert_reader(&guest_b, state, "notes.txt", b"original").await;

    release.send(()).unwrap();
    done.await.unwrap();
    wait_for_reclaim(&blocking_jobs).await;
}

#[cfg(not(any(target_os = "linux", windows)))]
#[tokio::test]
async fn unsupported_platform_folder_requests_fail_closed_without_mutating_files() {
    let h = FolderHarness::new(1_000);
    h.issue(Action::Write, 10_000);

    for (op, path, data) in [
        (Op::List, "", &[][..]),
        (Op::Read, "notes.txt", &[]),
        (Op::Write, "blocked.txt", b"denied"),
    ] {
        let err = h.exchange(op, path, data, State::default()).await.unwrap_err();
        assert_eq!(err.code, Errc::Rejected);
        assert!(err.message.contains("only supported on Linux and Windows"), "{err:?}");
    }
    assert!(!h.share_dir.join("blocked.txt").exists());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

impl Default for State {
    fn default() -> Self {
        Self::new(ResourceLimits::default())
    }
}
