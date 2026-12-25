use super::*;
use crate::protocols::{ProtocolState as State, ResourceLimits};
use crate::auth::{Clock, Refuse, DEFAULT_MAX_INACTIVE_PEERS};
use omgui_trust::{GrantId, KeySource, Resource, Scope};
use std::path::PathBuf;
use std::sync::atomic::AtomicI64;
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
        let (dir, base, share_dir) = crate::test_peers::shared_folder();
        std::fs::create_dir_all(share_dir.join("docs")).unwrap();
        #[cfg(any(target_os = "linux", windows))]
        let outside_dir = {
            let outside_dir = omgui_fs::testing::fixture_tree(base.join("outside"));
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

    async fn start(&self, request: FolderRequest, upload: &[u8], state: State) -> Result<Transfer> {
        let mut transfer = self.open(&self.guest_grants, request, state).await?;
        transfer.upload(upload).await;
        Ok(transfer)
    }

    async fn exchange(&self, op: Op, path: &str, upload: &[u8], state: State) -> Result<FolderReply> {
        self.start(self.request(op, path, upload.len()), upload, state).await?.finish().await
    }
}

#[cfg(any(target_os = "linux", windows))]
mod supported;
#[cfg(any(target_os = "linux", windows))]
pub(super) mod links;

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
    let share = omgui_fs::testing::fixture_tree(dir.path().join("shared"));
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
