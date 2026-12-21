use super::*;
use crate::auth::{Clock, Refuse, DEFAULT_MAX_INACTIVE_PEERS};
#[cfg(any(target_os = "linux", windows))]
use omgui_trust::{GrantSpec, GrantStore, Narrowing, NodeIdentity};
use omgui_trust::{GrantId, KeySource, Resource, Scope};
use std::path::PathBuf;
#[cfg(any(target_os = "linux", windows))]
use crate::protocols::tests::Barrier;
#[cfg(any(target_os = "linux", windows))]
use tokio::sync::oneshot::{Receiver, Sender};
use std::sync::atomic::AtomicI64;
#[cfg(any(target_os = "linux", windows))]
use std::time::Duration;
use tempfile::TempDir;
use tokio::task::JoinHandle;

#[track_caller]
fn assert_rejected(reply: Result<FolderReply>, reason: &str) {
    let err = reply.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains(reason), "{err:?}");
}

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

struct FolderHarness {
    _dir: TempDir,
    now: Arc<AtomicI64>,
    owner_grants: Arc<GrantService>,
    guest_grants: GrantService,
    share_dir: PathBuf,
    #[cfg(any(target_os = "linux", windows))]
    outside_dir: PathBuf,
}

impl FolderHarness {
    fn new(access: Option<Action>) -> Self {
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

        let now = Arc::new(AtomicI64::new(1_000));
        let service = |name: &str| GrantService::fixture(&base.join(name), Clock::simulated(&now), DEFAULT_MAX_INACTIVE_PEERS);
        let h = Self {
            _dir: dir,
            owner_grants: Arc::new(service("owner_grants.db")),
            guest_grants: service("guest_grants.db"),
            now,
            share_dir,
            #[cfg(any(target_os = "linux", windows))]
            outside_dir,
        };
        if let Some(action) = access {
            h.issue(&h.guest_grants, action, 10_000);
        }
        h
    }

    fn folder(&self) -> String { self.share_dir.to_str().unwrap().to_owned() }

    fn issue(&self, guest: &GrantService, action: Action, until: i64) -> GrantId {
        let now = self.now.load(Ordering::Acquire);
        let ttl_ms = (until - now).min(omgui_trust::DEFAULT_TTL_MS);
        let scope = Scope::new(Resource::Folder { path: self.folder() }, [action]).unwrap();
        self.owner_grants.grant_to(guest, scope, ttl_ms, Some(until))
    }

    #[cfg(any(target_os = "linux", windows))]
    fn revoke(&self, id: &GrantId) {
        self.owner_grants.store.revoke(id, self.now.load(Ordering::Acquire)).unwrap();
    }

    async fn open(&self, guest: &GrantService, request: FolderRequest, state: State) -> Result<Transfer> {
        let (mut client, mut server) = crate::transport::duplex_pair();
        let grants = self.owner_grants.clone();
        let peer = guest.key();
        let (close, closed) = watch::channel(false);
        let task = tokio::spawn(async move { serve_inner(&grants, peer, &mut server, closed, Arc::new(state)).await });
        wire::send(&mut client.send, &request).await.unwrap();
        guest.present(self.owner_grants.key(), &mut client).await.unwrap();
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

    async fn start(&self, op: Op, path: &str, upload: &[u8], state: State) -> Result<Transfer> {
        let request = self.request(op, path, upload.len());
        let mut transfer = self.open(&self.guest_grants, request, state).await?;
        transfer.upload(upload).await;
        Ok(transfer)
    }

    async fn exchange(&self, op: Op, path: &str, upload: &[u8], state: State) -> Result<FolderReply> {
        self.start(op, path, upload, state).await?.finish().await
    }
}

#[cfg(any(target_os = "linux", windows))]
impl FolderHarness {
    fn memory_limits(peer: usize, global: usize) -> ResourceLimits {
        ResourceLimits {
            max_transfer_bytes_per_peer: peer,
            max_transfer_bytes_global: global,
            ..ResourceLimits::default()
        }
    }

    async fn pause(&self, stage: Stage, path: &str, upload: &[u8], mut state: State)
        -> (Transfer, Sender<()>, Receiver<()>)
    {
        let (gate, reached, release, done) = Barrier::at(stage);
        state.on_stage = Some(Arc::new(gate));
        let op = match stage {
            Stage::ListRelease => Op::List,
            Stage::ReadRelease(_) => Op::Read,
            Stage::WriteCommit => Op::Write,
            Stage::Blocking(op) => op,
        };
        let mut transfer = self.start(op, path, upload, state).await.unwrap();
        if let Stage::ReadRelease(n) = stage {
            for _ in 0..n {
                let chunk = wire::expect::<FolderReply>(&mut transfer.client.recv).await.unwrap();
                assert_eq!(chunk.data.len(), CHUNK);
                assert!(!chunk.done);
            }
        }
        reached.await.unwrap();
        (transfer, release, done)
    }

    async fn interrupt(&self, stage: Stage, path: &str, upload: &[u8], change: impl FnOnce()) -> Result<FolderReply> {
        let (transfer, release, _) = self.pause(stage, path, upload, State::default()).await;
        change();
        release.send(()).unwrap();
        transfer.finish().await
    }

    async fn lose_grant(&self, stage: Stage, path: &str, upload: &[u8], revoke: bool) {
        let action = if stage == Stage::WriteCommit { Action::Write } else { Action::Read };
        let id = self.issue(&self.guest_grants, action, 5_000);
        let reply = self.interrupt(stage, path, upload, || {
            if revoke {
                self.revoke(&id);
            } else {
                self.now.store(5_000, Ordering::Release);
            }
        }).await;
        assert_rejected(reply, "no grant");
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn authorized_list_read_and_write_succeed_before_expiry() {
    let h = FolderHarness::new(Some(Action::Write));
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();

    h.now.store(9_999, Ordering::Release);
    let listed = h.exchange(Op::List, "", &[], State::default()).await.unwrap();
    assert!(listed.done);
    assert_eq!(listed.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["docs", "empty.txt", "notes.txt"]);

    let empty = h.exchange(Op::Read, "empty.txt", &[], State::default()).await.unwrap();
    assert!(empty.done);
    assert!(empty.data.is_empty());

    let mut transfer = h.start(Op::Read, "docs/big.bin", &[], State::default()).await.unwrap();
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
        FolderHarness::new(None).lose_grant(Stage::ListRelease, "", &[], revoke).await;
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn read_refuses_data_release_when_grant_expires_before_first_chunk_or_empty_file() {
    for path in ["empty.txt", "notes.txt"] {
        FolderHarness::new(None).lose_grant(Stage::ReadRelease(0), path, &[], false).await;
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn read_stops_releasing_chunks_when_grant_expires_or_revokes_between_chunks() {
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();
    for revoke in [false, true] {
        let h = FolderHarness::new(None);
        std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
        h.lose_grant(Stage::ReadRelease(1), "docs/big.bin", &[], revoke).await;
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn revoking_root_grant_of_reshared_chain_stops_read_release() {
    let h = FolderHarness::new(None);
    let mid_identity = NodeIdentity::generate().unwrap();
    let mid_store = Arc::new(GrantStore::open(&h.outside_dir.join("mid_grants.db")).unwrap());
    let scope = Scope::new(Resource::Folder { path: h.folder() }, [Action::Read]).unwrap();
    let root_issued = h.owner_grants.store
        .issue(mid_identity.public_key(), GrantSpec { scopes: vec![scope], ttl_ms: 10_000, reshare: true, until_ms: Some(11_000) }, 1_000)
        .unwrap();
    mid_store.receive(&mid_identity.public_key(), &h.owner_grants.key(), &root_issued.token).unwrap();
    let reshared = mid_store
        .reshare(&mid_identity, &root_issued.id, h.guest_grants.key(), Narrowing { scopes: None, ttl_ms: 10_000, reshare: false }, 1_000)
        .unwrap();
    h.guest_grants.receive(mid_identity.public_key(), &reshared.token, h.owner_grants.key().as_bytes()).unwrap();

    let err = h.interrupt(Stage::ReadRelease(0), "notes.txt", &[], || h.revoke(&root_issued.id)).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_reports_busy_when_commit_admission_is_exhausted_after_upload() {
    let h = FolderHarness::new(Some(Action::Write));
    let peer = h.guest_grants.key();
    let blocking_jobs = PeerQuota::new(1, 1, "blocking work");
    let state = State { blocking_jobs: blocking_jobs.clone(), ..State::default() };
    let pause = h.pause(Stage::WriteCommit, "notes.txt", b"updated", state);
    let (transfer, release, _) = tokio::time::timeout(Duration::from_secs(5), pause).await.unwrap();
    let _permit = blocking_jobs.try_reserve(peer, 1).unwrap();
    release.send(()).unwrap();
    assert_rejected(transfer.finish().await, "blocking work");
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_refuses_commit_when_grant_expires_or_revokes_without_partial_mutation() {
    let h = FolderHarness::new(None);
    let payload: Vec<u8> = (0..700_000u32).map(|i| (i % 239) as u8).collect();
    h.lose_grant(Stage::WriteCommit, "notes.txt", &payload, false).await;
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let h = FolderHarness::new(None);
    h.lose_grant(Stage::WriteCommit, "never_created/file.bin", &[], true).await;
    assert!(!h.share_dir.join("never_created").exists());
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn cancellation_aborts_list_and_read_before_data_release() {
    let h = FolderHarness::new(Some(Action::Read));
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();

    for (stage, path) in [(Stage::ListRelease, ""), (Stage::ReadRelease(1), "docs/big.bin")] {
        let (transfer, release, _) = h.pause(stage, path, &[], State::default()).await;
        transfer.disconnect();
        release.send(()).unwrap();
        transfer.cancelled().await;
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn cancellation_and_abort_prevent_write_commit_without_partial_mutation() {
    let h = FolderHarness::new(Some(Action::Write));

    let request = h.request(Op::Write, "notes.txt", 1024);
    let mut partial = h.open(&h.guest_grants, request, State::default()).await.unwrap();
    partial.upload(&[b'x'; 256]).await;
    partial.disconnect();
    assert_eq!(partial.server.await.unwrap().unwrap_err().code, Errc::Cancelled);
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let (transfer, release, _) = h.pause(Stage::WriteCommit, "new_sub/out.txt", b"hello", State::default()).await;
    transfer.disconnect();
    release.send(()).unwrap();
    transfer.cancelled().await;
    assert!(!h.share_dir.join("new_sub").exists());

    let (mut transfer, _release, _) = h.pause(Stage::WriteCommit, "notes.txt", b"changed", State::default()).await;
    transfer.server.abort();
    assert!(transfer.server.await.unwrap_err().is_cancelled());
    assert!(wire::expect::<FolderReply>(&mut transfer.client.recv).await.is_err());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let state = State::default();
    let budget = state.blocking_jobs.clone();
    let (blocked, release, done) = h.pause(Stage::Blocking(Op::Write), "notes.txt", b"x", state).await;
    blocked.server.abort();
    assert!(blocked.server.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    done.await.unwrap();
    budget.wait_empty(200, Duration::from_millis(2)).await;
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
    let h = FolderHarness::new(Some(Action::Write));
    let err = h.interrupt(Stage::WriteCommit, "late_link.txt", b"changed", || {
        std::os::unix::fs::symlink(h.outside_dir.join("secret.txt"), h.share_dir.join("late_link.txt")).unwrap();
    }).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert_eq!(std::fs::read(h.outside_dir.join("secret.txt")).unwrap(), b"outside");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_stays_anchored_to_retained_root_when_folder_is_renamed_before_commit() {
    let h = FolderHarness::new(Some(Action::Write));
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
    let h = FolderHarness::new(Some(Action::Write));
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
    let now = Arc::new(AtomicI64::new(1_000));
    let open_node = |name: &str| {
        let (cfg, id, library, grants) = crate::test_peers::node_parts(&dir.path().join(name), name, Arc::new(Refuse));
        Node::open_with_clock(cfg, KeySource::Keychain, library, grants.authority(&id), Clock::simulated(&now)).unwrap()
    };
    let owner = open_node("owner");
    let guest = open_node("guest");
    let share = dir.path().join("shared");
    std::fs::create_dir_all(&share).unwrap();
    let folder = omgui_exec::paths::canonicalize(&share).unwrap().to_str().unwrap().to_owned();
    let scope = Scope::new(Resource::Folder { path: folder.clone() }, [Action::Read]).unwrap();

    let id = owner.issue_grant(&guest.key().to_string(), vec![scope], Some(5_000), false).await.unwrap();
    let issued = owner.issued_grants().unwrap();
    assert_eq!(issued[0].created_ms, 1_000);
    let raw_token = owner.0.grants.store.renew(&id, &guest.key(), 1_000).unwrap().token;
    guest.0.grants.store.receive(&owner.key(), &raw_token).unwrap();

    now.store(4_999, Ordering::Release);
    assert_eq!(guest.shared_folders(), [SharedFolder { peer: owner.key(), path: folder, can_write: false }]);

    now.fetch_add(1, Ordering::AcqRel);
    assert!(guest.shared_folders().is_empty());

    now.fetch_add(500, Ordering::AcqRel);
    owner.revoke_grant(&id).await.unwrap();
    assert_eq!(owner.issued_grants().unwrap()[0].revoked_ms, Some(5_500));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn folder_list_enforces_frame_entry_and_byte_caps() {
    let h = FolderHarness::new(Some(Action::Read));
    let sub = h.share_dir.join("many");
    std::fs::create_dir_all(&sub).unwrap();
    for i in 0..12 {
        std::fs::write(sub.join(format!("entry_{i:02}_with_a_longer_name.txt")), b"x").unwrap();
    }

    let mut state = State::new(FolderHarness::memory_limits(1024 * 1024, 2 * 1024 * 1024));
    let limits = &state.limits;
    for (frame, entries, size, expected) in [
        (128, limits.max_folder_list_entries, limits.max_folder_list_bytes, "frame budget"),
        (1024, 5, limits.max_folder_list_bytes, "entries"),
        (1024, 100, 256, "size limit"),
    ] {
        state.limits.max_folder_list_frame_bytes = frame;
        state.limits.max_folder_list_entries = entries;
        state.limits.max_folder_list_bytes = size;
        assert_rejected(h.exchange(Op::List, "many", &[], state.clone()).await, expected);
        assert_eq!(state.transfer_memory.used(), (0, 0));
    }
}

#[cfg(any(target_os = "linux", windows))]
impl FolderHarness {
    fn other_reader(&self) -> GrantService {
        let guest = GrantService::fixture(&self.outside_dir.join("guest_b.db"), Clock::simulated(&self.now), DEFAULT_MAX_INACTIVE_PEERS);
        self.issue(&guest, Action::Read, 10_000);
        guest
    }

    async fn assert_reader(&self, guest: &GrantService, state: State, path: &str, bytes: &[u8]) {
        let transfer = self.open(guest, self.request(Op::Read, path, 0), state).await.unwrap();
        assert_eq!(transfer.finish().await.unwrap().data, bytes);
    }

    async fn detach_read(&self, path: &str, state: State) -> (Sender<()>, Receiver<()>) {
        let (transfer, release, done) = self.pause(Stage::Blocking(Op::Read), path, &[], state).await;
        transfer.disconnect();
        transfer.cancelled().await;
        (release, done)
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn per_peer_memory_limit_isolates_unrelated_peers_and_reclaims_on_completion() {
    let h = FolderHarness::new(Some(Action::Write));
    let payload_a = vec![b'a'; 1024];
    std::fs::write(h.share_dir.join("a.bin"), &payload_a).unwrap();

    let guest_b = h.other_reader();
    let payload_b = vec![b'b'; 512];
    std::fs::write(h.share_dir.join("b.bin"), &payload_b).unwrap();

    let state = State::new(FolderHarness::memory_limits(1024, 1536));
    let budget = state.transfer_memory.clone();
    let (transfer, release, _) = h.pause(Stage::ReadRelease(0), "a.bin", &[], state.clone()).await;
    assert_eq!(budget.peer_used(&h.guest_grants.key()), 1024);

    assert_rejected(h.exchange(Op::Write, "blocked.bin", &[b'x'; 512], state.clone()).await, "peer");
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
    let h = FolderHarness::new(Some(Action::Write));
    std::fs::write(h.share_dir.join("detached.bin"), vec![b'd'; 1024]).unwrap();

    let state = State::new(FolderHarness::memory_limits(1024, 2048));
    let budget = state.transfer_memory.clone();

    let (release, done) = h.detach_read("detached.bin", state.clone()).await;
    assert_eq!(budget.peer_used(&h.guest_grants.key()), 1024);
    assert_rejected(h.exchange(Op::Write, "over.bin", &[b'x'; 128], state).await, "peer");

    release.send(()).unwrap();
    done.await.unwrap();
    budget.wait_empty(200, Duration::from_millis(2)).await;
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn idle_deadlines_timeout_stalls_but_allow_active_slow_progress() {
    let h = FolderHarness::new(Some(Action::Write));
    let mut state = State::new(ResourceLimits {
        handshake_idle_timeout: Duration::from_millis(60),
        io_idle_timeout: Duration::from_millis(60),
        ..FolderHarness::memory_limits(4 * 1024 * 1024, 8 * 1024 * 1024)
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
    let h = FolderHarness::new(Some(Action::Read));

    let guest_b = h.other_reader();
    let state = State::new(ResourceLimits {
        max_blocking_jobs_per_peer: 1,
        max_blocking_jobs_global: 2,
        ..FolderHarness::memory_limits(1024 * 1024, 2 * 1024 * 1024)
    });
    let blocking_jobs = state.blocking_jobs.clone();
    let (release, done) = h.detach_read("empty.txt", state.clone()).await;
    assert_eq!(blocking_jobs.peer_used(&h.guest_grants.key()), 1);
    assert_rejected(h.exchange(Op::Read, "empty.txt", &[], state.clone()).await, "blocking work");
    h.assert_reader(&guest_b, state, "notes.txt", b"original").await;

    release.send(()).unwrap();
    done.await.unwrap();
    blocking_jobs.wait_empty(200, Duration::from_millis(2)).await;
}

#[cfg(not(any(target_os = "linux", windows)))]
#[tokio::test]
async fn unsupported_platform_folder_requests_fail_closed_without_mutating_files() {
    let h = FolderHarness::new(Some(Action::Write));

    for (op, path, data) in [
        (Op::List, "", &[][..]),
        (Op::Read, "notes.txt", &[]),
        (Op::Write, "blocked.txt", b"denied"),
    ] {
        assert_rejected(h.exchange(op, path, data, State::default()).await, "only supported on Linux and Windows");
    }
    assert!(!h.share_dir.join("blocked.txt").exists());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

impl Default for State {
    fn default() -> Self {
        Self::new(ResourceLimits::default())
    }
}
