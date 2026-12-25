use super::*;
use omgui_trust::{GrantSpec, GrantStore, Narrowing, NodeIdentity};
use crate::protocols::{PeerQuota, tests::Barrier};
use tokio::sync::oneshot::{Receiver, Sender};
use std::time::Duration;

impl Transfer {
    fn disconnect(&self) {
        self._close.send_replace(true);
    }

    async fn cancel(mut self, release: Option<Sender<()>>) {
        self.disconnect();
        if let Some(release) = release {
            release.send(()).unwrap();
        }
        assert_eq!(self.server.await.unwrap().unwrap_err().code, Errc::Cancelled);
        assert!(wire::expect::<FolderReply>(&mut self.client.recv).await.is_err());
    }
}

impl FolderHarness {
    fn revoke(&self, id: &GrantId) {
        self.owner_grants.store.revoke(id, self.now.load(Ordering::Acquire)).unwrap();
    }

    async fn wait_for_cleanup(release: Sender<()>, done: Receiver<()>, budget: &PeerQuota) {
        release.send(()).unwrap();
        done.await.unwrap();
        budget.wait_empty(200, Duration::from_millis(2)).await;
    }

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
        transfer.cancel(None).await;
        (release, done)
    }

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
        let mut transfer = self.start(self.request(op, path, upload.len()), upload, state).await.unwrap();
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

    let mut transfer = h.start(h.request(Op::Read, "docs/big.bin", 0), &[], State::default()).await.unwrap();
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

#[tokio::test]
async fn list_refuses_data_release_when_grant_expires_or_is_revoked_before_reply() {
    for revoke in [false, true] {
        FolderHarness::new(None).lose_grant(Stage::ListRelease, "", &[], revoke).await;
    }
}

#[tokio::test]
async fn read_refuses_data_release_when_grant_expires_before_first_chunk_or_empty_file() {
    for path in ["empty.txt", "notes.txt"] {
        FolderHarness::new(None).lose_grant(Stage::ReadRelease(0), path, &[], false).await;
    }
}

#[tokio::test]
async fn read_stops_releasing_chunks_when_grant_expires_or_revokes_between_chunks() {
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();
    for revoke in [false, true] {
        let h = FolderHarness::new(None);
        std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
        h.lose_grant(Stage::ReadRelease(1), "docs/big.bin", &[], revoke).await;
    }
}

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

#[tokio::test]
async fn cancellation_aborts_list_and_read_before_data_release() {
    let h = FolderHarness::new(Some(Action::Read));
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();

    for (stage, path) in [(Stage::ListRelease, ""), (Stage::ReadRelease(1), "docs/big.bin")] {
        let (transfer, release, _) = h.pause(stage, path, &[], State::default()).await;
        transfer.cancel(Some(release)).await;
    }
}

#[tokio::test]
async fn cancellation_and_abort_prevent_write_commit_without_partial_mutation() {
    let h = FolderHarness::new(Some(Action::Write));

    let request = h.request(Op::Write, "notes.txt", 1024);
    let partial = h.start(request, &[b'x'; 256], State::default()).await.unwrap();
    partial.disconnect();
    assert_eq!(partial.server.await.unwrap().unwrap_err().code, Errc::Cancelled);
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let (transfer, release, _) = h.pause(Stage::WriteCommit, "new_sub/out.txt", b"hello", State::default()).await;
    transfer.cancel(Some(release)).await;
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
    FolderHarness::wait_for_cleanup(release, done, &budget).await;
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let request = h.request(Op::Write, "notes.txt", 100);
    let mut partial = h.start(request, b"part", State::default()).await.unwrap();
    drop(partial.client.send);
    let reply = wire::expect::<FolderReply>(&mut partial.client.recv).await;
    assert!(matches!(reply, Err(e) if e.code == Errc::Rejected));
    partial.server.await.unwrap().unwrap();
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

impl FolderHarness {
    async fn assert_ordinary_operations_work(&self) {
        let reply = self.exchange(Op::Read, "docs/nested.txt", &[], State::default()).await;
        assert_eq!(reply.unwrap().data, b"nested");
        let reply = self.exchange(Op::Write, "fresh/nested/out.txt", b"written", State::default()).await;
        assert!(reply.unwrap().done);
        assert_eq!(std::fs::read(self.share_dir.join("fresh/nested/out.txt")).unwrap(), b"written");
        let reply = self.exchange(Op::Write, "notes.txt", b"replaced", State::default()).await;
        assert!(reply.unwrap().done);
        assert_eq!(std::fs::read(self.share_dir.join("notes.txt")).unwrap(), b"replaced");
        crate::protocols::folder::tests::links::assert_no_temp_files(&self.share_dir);
    }

    fn prepare_nested(&self) {
        std::fs::create_dir_all(self.share_dir.join("docs")).unwrap();
        std::fs::write(self.share_dir.join("docs/nested.txt"), b"nested").unwrap();
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn write_rejects_symlink_introduced_before_commit_without_mutating_target() {
    use std::os::unix::fs::symlink;

    for (path, setup) in [
        ("late_link.txt", None),
        ("late_dir/out.txt", None),
        ("existing.txt", Some("existing.txt")),
    ] {
        let h = FolderHarness::new(Some(Action::Write));
        h.prepare_nested();
        if let Some(existing) = setup {
            std::fs::write(h.share_dir.join(existing), b"inside").unwrap();
        }
        let outside = h.outside_dir.clone();
        let share = h.share_dir.clone();
        let err = h.interrupt(Stage::WriteCommit, path, b"changed", move || {
            if let Some(existing) = setup {
                std::fs::remove_file(share.join(existing)).unwrap();
                symlink(outside.join("secret.txt"), share.join(existing)).unwrap();
            } else if path.contains('/') {
                symlink(&outside, share.join("late_dir")).unwrap();
            } else {
                symlink(outside.join("secret.txt"), share.join("late_link.txt")).unwrap();
            }
        }).await.unwrap_err();
        assert_eq!(err.code, Errc::Rejected, "{path}");
        assert_eq!(std::fs::read(h.outside_dir.join("secret.txt")).unwrap(), b"outside");
        assert!(!h.outside_dir.join("out.txt").exists());
        if let Some(existing) = setup {
            assert_eq!(std::fs::read(h.share_dir.join(existing)).unwrap(), b"outside");
        }
        h.assert_ordinary_operations_work().await;
    }
}

#[cfg(windows)]
#[tokio::test]
async fn write_rejects_junction_introduced_before_commit_without_mutating_target() {
    for (path, existing) in [("late_junction/out.txt", None), ("existing.txt", Some("existing.txt"))] {
        let h = FolderHarness::new(Some(Action::Write));
        h.prepare_nested();
        if let Some(existing) = existing {
            std::fs::write(h.share_dir.join(existing), b"inside").unwrap();
        }
        let outside = h.outside_dir.clone();
        let share = h.share_dir.clone();
        let err = h.interrupt(Stage::WriteCommit, path, b"changed", move || {
            if let Some(existing) = existing {
                std::fs::remove_file(share.join(existing)).unwrap();
                crate::protocols::folder::tests::links::junction(&share.join(existing), &outside);
            } else {
                crate::protocols::folder::tests::links::junction(&share.join("late_junction"), &outside);
            }
        }).await.unwrap_err();
        assert_eq!(err.code, Errc::Rejected, "{path}");
        assert_eq!(std::fs::read(h.outside_dir.join("secret.txt")).unwrap(), b"outside");
        assert!(!h.outside_dir.join("out.txt").exists());
        if let Some(existing) = existing {
            assert!(std::fs::symlink_metadata(h.share_dir.join(existing)).unwrap().file_type().is_symlink());
        }
        h.assert_ordinary_operations_work().await;
    }
}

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
async fn folder_list_enforces_frame_entry_and_byte_caps() {
    let h = FolderHarness::new(Some(Action::Read));
    let sub = omgui_fs::testing::fixture_tree(h.share_dir.join("many"));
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

#[tokio::test]
async fn detached_blocking_work_retains_owned_memory_reservation_until_finish() {
    let h = FolderHarness::new(Some(Action::Write));
    std::fs::write(h.share_dir.join("detached.bin"), vec![b'd'; 1024]).unwrap();

    let state = State::new(FolderHarness::memory_limits(1024, 2048));
    let budget = state.transfer_memory.clone();

    let (release, done) = h.detach_read("detached.bin", state.clone()).await;
    assert_eq!(budget.peer_used(&h.guest_grants.key()), 1024);
    assert_rejected(h.exchange(Op::Write, "over.bin", &[b'x'; 128], state).await, "peer");

    FolderHarness::wait_for_cleanup(release, done, &budget).await;
}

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
    let stalled = h.start(request, &[b's'; 256], state.clone()).await.unwrap();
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

    FolderHarness::wait_for_cleanup(release, done, &blocking_jobs).await;
}
