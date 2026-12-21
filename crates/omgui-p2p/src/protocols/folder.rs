use super::{PeerQuota, QuotaReservation, ResourceLimits};
use crate::auth::{GrantAccess, GrantService};
use crate::node::Node;
use crate::transport::{Connection, SendHalf, Stream};
use crate::wire::{self, Envelope, FolderReply, FolderRequest, WireEntry};
use crate::{NodeId, protocol, refused};
use omgui_bus_api::trust::{Action, Request, VerifiedGrant};
use omgui_util_api::error::{Errc, Error, Result};
use prost::Message;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;

const MAX_FILE: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 512 * 1024;
const LIST_ENTRY_OVERHEAD: usize = 64;

mod fs;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderEntry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedFolder {
    pub peer: NodeId,
    pub path: String,
    pub can_write: bool,
}

omgui_util_api::str_enum! { Op { List => "list", Read => "read", Write => "write" } }

#[derive(Clone, Default)]
pub(crate) struct CancelToken {
    flag: Arc<AtomicBool>,
    tx: Arc<watch::Sender<bool>>,
    closed: Option<watch::Receiver<Option<String>>>,
}

impl CancelToken {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(false);
        Self { flag: Arc::new(AtomicBool::new(false)), tx: Arc::new(tx), closed: None }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
        self.tx.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire) || self.closed.as_ref().is_some_and(|rx| rx.borrow().is_some())
    }

    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut rx = self.tx.subscribe();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }
}

struct GuardedCancel {
    external: CancelToken,
    dropped: CancelToken,
}

impl GuardedCancel {
    fn is_cancelled(&self) -> bool { self.external.is_cancelled() || self.dropped.is_cancelled() }

    async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        tokio::select! {
            _ = self.external.cancelled() => {}
            _ = self.dropped.cancelled() => {}
        }
    }
}

struct DropCancelGuard(Option<CancelToken>);

impl DropCancelGuard {
    fn disarm(&mut self) { self.0 = None; }
}

impl Drop for DropCancelGuard {
    fn drop(&mut self) {
        if let Some(token) = self.0.take() {
            token.cancel();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    ListRelease,
    ReadRelease(usize),
    WriteCommit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockingStage {
    List,
    Read,
    Write,
}

#[cfg(test)]
type StageHook = Arc<dyn Fn(Stage) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

#[cfg(test)]
type BlockingHook = Arc<dyn Fn(BlockingStage) + Send + Sync>;

#[cfg_attr(test, derive(Clone))]
struct Hooks {
    limits: ResourceLimits,
    transfer_memory: Arc<PeerQuota>,
    blocking_jobs: Arc<PeerQuota>,
    #[cfg(test)]
    on_stage: Option<StageHook>,
    #[cfg(test)]
    on_blocking: Option<BlockingHook>,
}

impl Hooks {
    fn with_budgets(limits: ResourceLimits, transfer_memory: Arc<PeerQuota>, blocking_jobs: Arc<PeerQuota>) -> Self {
        Self {
            limits,
            transfer_memory,
            blocking_jobs,
            #[cfg(test)]
            on_stage: None,
            #[cfg(test)]
            on_blocking: None,
        }
    }

    async fn hit(&self, _stage: Stage) {
        #[cfg(test)]
        if let Some(hook) = &self.on_stage {
            hook(_stage).await;
        }
    }

    fn hit_blocking(&self, _stage: BlockingStage) {
        #[cfg(test)]
        if let Some(hook) = &self.on_blocking {
            hook(_stage);
        }
    }
}

struct ResolvedTarget {
    anchored: fs::Root,
    relative: fs::RelativePath,
    root: String,
}

// A detached job keeps the same authorization, cancellation and quota state as its stream.
struct FolderOperation {
    peer: NodeId,
    cancel: GuardedCancel,
    hooks: Hooks,
    access: Arc<GrantAccess>,
    grants: Vec<VerifiedGrant>,
    op: Option<Op>,
    folder: String,
    path: String,
}

impl FolderOperation {
    fn allows_path(&self, path: &str, now: i64) -> bool {
        let action = if self.op == Some(Op::Write) { Action::Write } else { Action::Read };
        self.access.allows_grants(&self.grants, &Request::folder(action, path), now)
    }

    fn check_effective(&self, root: &str) -> std::result::Result<(), String> {
        let now = self.access.now_ms();
        let verb = if self.op == Some(Op::Write) { "write to" } else { "read" };
        if !self.allows_path(&self.folder, now) {
            return Err(format!("no grant lets this node {verb} {}", self.folder));
        }
        if !self.allows_path(root, now) {
            return Err(format!("{} leads outside the shared folder", self.folder));
        }
        Ok(())
    }
}

fn too_big(verb: &str) -> String { format!("files over {} MiB can't be {verb} over the peer link", MAX_FILE >> 20) }

fn cancelled_err() -> Error { omgui_util_api::error::err(Errc::Cancelled, "folder request cancelled") }

fn reply(error: String) -> FolderReply { FolderReply::ack(Some(error)) }

fn done_reply(entries: Vec<WireEntry>, data: Vec<u8>) -> FolderReply {
    FolderReply { entries, data, done: true, ..FolderReply::default() }
}

async fn run_cancellable<T>(cancel: &GuardedCancel, fut: impl Future<Output = Result<T>>) -> Result<T> {
    if cancel.is_cancelled() {
        return Err(cancelled_err());
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(cancelled_err()),
        res = fut => res,
    }
}

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream) -> Result<()> {
    let mut closed = conn.closed_watch();
    let cancel = CancelToken { closed: Some(closed.clone()), ..CancelToken::new() };
    let hooks = Hooks::with_budgets(
        node.0.config.limits.clone(),
        Arc::clone(&node.0.protocols.transfer_memory),
        Arc::clone(&node.0.protocols.blocking_jobs),
    );
    tokio::select! {
        biased;
        _ = closed.wait_for(Option::is_some) => Err(cancelled_err()),
        result = serve_inner(&node.0.grants, conn.remote(), &mut stream, cancel, hooks) => result,
    }
}

async fn serve_inner(grants: &GrantService, peer: NodeId, stream: &mut Stream, external_cancel: CancelToken, hooks: Hooks) -> Result<()> {
    let dropped = CancelToken::new();
    let mut drop_guard = DropCancelGuard(Some(dropped.clone()));
    let cancel = GuardedCancel { external: external_cancel, dropped };
    let handshake_limit = hooks.limits.handshake_idle_timeout;
    let request = run_cancellable(&cancel, wire::recv_idle::<FolderRequest>(&mut stream.recv, handshake_limit))
        .await?
        .ok_or_else(|| protocol("no request"))?;
    let proven = run_cancellable(&cancel, async {
        tokio::time::timeout(handshake_limit, grants.challenge(peer, stream))
            .await
            .map_err(|_| omgui_util_api::error::err(Errc::Timeout, "folder challenge timed out"))?
    }).await?;
    let operation = Arc::new(FolderOperation {
        peer,
        cancel,
        hooks,
        access: grants.access.clone(),
        grants: proven,
        op: Op::parse(&request.op),
        folder: request.folder,
        path: request.path,
    });
    operation.serve(stream, request.size).await?;
    drop_guard.disarm();
    Ok(())
}

impl FolderOperation {
    async fn send(&self, tx: &mut SendHalf, msg: &FolderReply) -> Result<()> {
        run_cancellable(&self.cancel, wire::send_idle(tx, msg, self.hooks.limits.io_idle_timeout)).await
    }

    async fn send_data(&self, tx: &mut SendHalf, msg: &FolderReply, root: &str) -> Result<bool> {
        if let Err(error) = self.check_effective(root) {
            self.send(tx, &reply(error)).await?;
            return Ok(false);
        }
        let check = || self.check_effective(root).map_err(refused);
        run_cancellable(&self.cancel, wire::send_checked_idle(tx, msg, check, self.hooks.limits.io_idle_timeout)).await?;
        Ok(true)
    }

    // None means we already sent a terminal refusal. Cancellation and I/O failures
    // must propagate without attempting another write.
    async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        tx: &mut SendHalf,
        work: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<Option<T>> {
        struct AbortQueued(tokio::task::AbortHandle);
        impl Drop for AbortQueued {
            fn drop(&mut self) { self.0.abort(); }
        }
        let result = run_cancellable(&self.cancel, async {
            let permit = self.hooks.blocking_jobs.try_reserve(self.peer, 1)?;
            if self.cancel.is_cancelled() {
                return Err(cancelled_err());
            }
            let operation = self.clone();
            let task = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                work(&operation)
            });
            let _abort = AbortQueued(task.abort_handle());
            task.await.map_err(omgui_task::join_error)?
        }).await;
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) if matches!(error.code, Errc::Busy | Errc::Rejected) => {
                self.send(tx, &reply(error.message)).await?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    async fn serve(self: &Arc<Self>, stream: &mut Stream, size: u64) -> Result<()> {
        let tx = &mut stream.send;
        let Some(op) = self.op else {
            return self.send(tx, &reply("unknown folder request".into())).await;
        };
        if op == Op::Write && size > MAX_FILE {
            return self.send(tx, &reply(too_big("written"))).await;
        }
        let resolved = self.blocking(tx, move |this| {
            if this.cancel.is_cancelled() {
                return Err(cancelled_err());
            }
            let now = this.access.now_ms();
            resolve(&|path| this.allows_path(path, now), op, &this.folder, &this.path).map_err(refused)
        }).await?;
        let Some(resolved) = resolved else { return Ok(()) };

        if op == Op::Write {
            let reservation = match self.hooks.transfer_memory.try_reserve(self.peer, size as usize) {
                Ok(reservation) => reservation,
                Err(error) => return self.send(tx, &reply(error.message)).await,
            };
            self.send(tx, &FolderReply::ack(None)).await?;
            return self.write(stream, resolved, size as usize, reservation).await;
        }

        self.send(tx, &FolderReply::ack(None)).await?;
        self.download(tx, resolved, op).await
    }

    async fn download(self: &Arc<Self>, tx: &mut SendHalf, resolved: ResolvedTarget, op: Op) -> Result<()> {
        enum Contents {
            Listing(Vec<WireEntry>),
            File(Vec<u8>),
        }
        let loaded = self.blocking(tx, move |this| {
            if this.cancel.is_cancelled() {
                return Err(cancelled_err());
            }
            this.check_effective(&resolved.root).map_err(refused)?;
            let (contents, reservation) = if op == Op::List {
                let (entries, reservation) = this.list_reserved(&resolved).map_err(refused)?;
                (Contents::Listing(entries), reservation)
            } else {
                let (bytes, reservation) = this.read_reserved(&resolved).map_err(refused)?;
                (Contents::File(bytes), reservation)
            };
            Ok((resolved, contents, reservation))
        }).await?;
        let Some((resolved, contents, _reservation)) = loaded else { return Ok(()) };

        let bytes = match contents {
            Contents::Listing(entries) => {
                let frame = done_reply(entries, Vec::new());
                if frame.encoded_len() > self.hooks.limits.max_folder_list_frame_bytes.min(wire::MAX_FRAME_SIZE) {
                    return self.send(tx, &reply("folder listing exceeds frame budget".into())).await;
                }
                self.hooks.hit(Stage::ListRelease).await;
                return self.send_data(tx, &frame, &resolved.root).await.map(drop);
            }
            Contents::File(bytes) => bytes,
        };

        if bytes.is_empty() {
            self.hooks.hit(Stage::ReadRelease(0)).await;
            return self.send_data(tx, &done_reply(Vec::new(), Vec::new()), &resolved.root).await.map(drop);
        }
        let mut chunks = bytes.chunks(CHUNK).enumerate().peekable();
        while let Some((index, chunk)) = chunks.next() {
            self.hooks.hit(Stage::ReadRelease(index)).await;
            let frame = FolderReply { data: chunk.to_vec(), done: chunks.peek().is_none(), ..FolderReply::default() };
            if !self.send_data(tx, &frame, &resolved.root).await? { break; }
        }
        Ok(())
    }

    async fn write(self: &Arc<Self>, stream: &mut Stream, resolved: ResolvedTarget, size: usize, reservation: QuotaReservation) -> Result<()> {
        let mut bytes = Vec::with_capacity(size);
        loop {
            let complete = bytes.len() == size;
            if complete {
                self.hooks.hit(Stage::WriteCommit).await;
            }
            if self.cancel.is_cancelled() {
                return Err(cancelled_err());
            }
            if let Err(error) = self.check_effective(&resolved.root) {
                return self.send(&mut stream.send, &reply(error)).await;
            }
            if complete {
                break;
            }
            let next = wire::recv_idle::<FolderRequest>(&mut stream.recv, self.hooks.limits.io_idle_timeout);
            let chunk = run_cancellable(&self.cancel, next).await?.unwrap_or_default();
            if chunk.data.is_empty() || bytes.len() + chunk.data.len() > size {
                return self.send(&mut stream.send, &reply("the file's bytes don't match its size".into())).await;
            }
            bytes.extend_from_slice(&chunk.data);
        }

        let written = self.blocking(&mut stream.send, move |this| {
            let _reservation = reservation;
            this.hooks.hit_blocking(BlockingStage::Write);
            if this.cancel.is_cancelled() {
                return Err(cancelled_err());
            }
            this.check_effective(&resolved.root).map_err(refused)?;
            resolved.anchored.write_atomic_checked(&resolved.relative, &bytes, || {
                use std::io::{Error, ErrorKind};
                this.check_effective(&resolved.root).map_err(|error| Error::new(ErrorKind::PermissionDenied, error))?;
                if this.cancel.is_cancelled() {
                    return Err(Error::new(ErrorKind::Interrupted, "folder request cancelled"));
                }
                Ok(())
            }).map_err(|error| {
                if this.cancel.is_cancelled() { cancelled_err() } else { refused(error.format_op(&this.path)) }
            })
        }).await?;
        if written.is_some() {
            self.send(&mut stream.send, &done_reply(Vec::new(), Vec::new())).await?;
        }
        Ok(())
    }
}

fn resolve(covered: &dyn Fn(&str) -> bool, op: Op, folder: &str, path: &str) -> std::result::Result<ResolvedTarget, String> {
    let verb = if op == Op::Write { "write to" } else { "read" };
    if !covered(folder) {
        return Err(format!("no grant lets this node {verb} {folder}"));
    }
    let folder_path = Path::new(folder);
    let anchor = folder_path.ancestors().take_while(|path| {
        path.is_absolute() && path.to_str().is_some_and(covered)
    }).last().ok_or_else(|| format!("{folder} is not an absolute shared folder"))?;
    let anchored = fs::Root::open(anchor).map_err(|err| match err {
        fs::FsError::Link | fs::FsError::Outside => format!("{folder} leads outside the shared folder"),
        other => format!("{folder} can't be opened: {}", other.format_op(folder)),
    })?;
    let root = anchored.canonical().to_owned();
    if !covered(&root) {
        return Err(format!("{folder} leads outside the shared folder"));
    }
    let requested = fs::RelativePath::parse(path, op != Op::List).map_err(|err| err.format_resolve(path))?;
    let base = folder_path.strip_prefix(anchor).map_err(|_| format!("{folder} leads outside the shared folder"))?;
    let relative = fs::RelativePath::parse(base.to_str().ok_or_else(|| format!("invalid folder: {folder}"))?, false)
        .map_err(|e| e.format_resolve(folder))?.join(requested);
    match op {
        Op::List => anchored.check_list(&relative),
        Op::Read => anchored.check_read(&relative),
        Op::Write => anchored.check_write(&relative),
    }.map_err(|err| err.format_resolve(path))?;
    Ok(ResolvedTarget { anchored, relative, root })
}

impl FolderOperation {
    fn list_reserved(&self, resolved: &ResolvedTarget) -> Result<(Vec<WireEntry>, QuotaReservation), String> {
        let limits = &self.hooks.limits;
        let mut reservation = self.hooks.transfer_memory.try_reserve(self.peer, 0).map_err(|e| e.message)?;
        let mut entries = Vec::new();
        let mut total_bytes = 0usize;
        let mut scanned = 0usize;
        let denied = |message| fs::FsError::Io(std::io::Error::other(message));
        resolved.anchored.visit(&resolved.relative, |entry| {
            if self.cancel.is_cancelled() { return Err(denied("folder request cancelled".to_owned())); }
            let Some(entry) = entry else {
                scanned += 1;
                if scanned > limits.max_folder_list_entries.saturating_mul(2).saturating_add(2) {
                    return Err(denied("folder scan exceeds the size limit".to_owned()));
                }
                return Ok(());
            };
            if entries.len() >= limits.max_folder_list_entries {
                return Err(denied(format!("folder has more than {} entries", limits.max_folder_list_entries)));
            }
            let entry_bytes = entry.name.len().saturating_add(LIST_ENTRY_OVERHEAD);
            total_bytes = total_bytes.saturating_add(entry_bytes);
            if total_bytes > limits.max_folder_list_bytes {
                return Err(denied("folder listing exceeds the size limit".to_owned()));
            }
            reservation.grow(entry_bytes).map_err(|e| denied(e.message))?;
            entries.push(entry);
            Ok(())
        }).map_err(|e| e.format_op(""))?;
        self.hooks.hit_blocking(BlockingStage::List);
        fs::sort_entries(&mut entries);
        Ok((entries, reservation))
    }

    fn read_reserved(&self, resolved: &ResolvedTarget) -> Result<(Vec<u8>, QuotaReservation), String> {
        let mut file = resolved.anchored.open_read(&resolved.relative).map_err(|e| e.format_op(""))?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("not a file".into());
        }
        if meta.len() > MAX_FILE {
            return Err(too_big("opened"));
        }
        let len = meta.len() as usize;
        let mut reservation = self.hooks.transfer_memory.try_reserve(self.peer, len).map_err(|e| e.message)?;
        self.hooks.hit_blocking(BlockingStage::Read);
        let mut buf = Vec::with_capacity(len);
        let mut chunk = [0; 8192];
        let mut reserved = len;
        loop {
            if self.cancel.is_cancelled() { return Err("folder request cancelled".into()); }
            let count = match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.to_string()),
            };
            let end = buf.len() + count;
            if end as u64 > MAX_FILE { return Err(too_big("opened")); }
            if end > reserved {
                reservation.grow(end - reserved).map_err(|e| e.message)?;
                reserved = end;
                buf.reserve_exact(count);
            }
            buf.extend_from_slice(&chunk[..count]);
        }
        Ok((buf, reservation))
    }
}

async fn request(node: &Node, peer: NodeId, op: Op, folder: &str, path: &str, upload: &[u8], mut on_reply: impl FnMut(FolderReply) -> Result<bool>) -> Result<()> {
    let io_limit = node.0.config.limits.io_idle_timeout;
    let opening = FolderRequest { op: op.as_str().into(), folder: folder.into(), path: path.into(), size: upload.len() as u64, data: Vec::new() };
    let (conn, mut stream) = super::open(node, peer, wire::FOLDER, &opening).await?;
    let result = async {
        if !wire::expect_idle::<FolderReply>(&mut stream.recv, io_limit).await?.ready {
            return Err(protocol("expected the owner's go-ahead"));
        }
        if !upload.is_empty() {
            let send = async {
                for chunk in upload.chunks(CHUNK) {
                    wire::send_idle(&mut stream.send, &FolderRequest { data: chunk.to_vec(), ..FolderRequest::default() }, io_limit).await?;
                }
                Ok::<(), Error>(())
            };
            let receive = async {
                wire::recv_framed_idle::<FolderReply>(&mut stream.recv, io_limit).await?
                    .ok_or_else(|| protocol("the stream ended early"))?.into_ack()
            };
            tokio::pin!(receive);
            let first = tokio::select! {
                biased;
                sent = send => {
                    sent?;
                    tokio::time::timeout(io_limit, receive).await
                        .map_err(|_| omgui_util_api::error::err(Errc::Timeout, "folder upload acknowledgement timed out"))?
                }
                reply = &mut receive => {
                    reply?;
                    return Err(protocol("the owner ended the upload before all bytes were sent"));
                }
            }?;
            if on_reply(first)? { return Ok(()); }
        }
        while !on_reply(wire::expect_idle::<FolderReply>(&mut stream.recv, io_limit).await?)? {}
        Ok(())
    }
    .await;
    conn.close(0, b"done");
    result
}

pub(crate) async fn list_remote(node: &Node, peer: NodeId, folder: &str, path: &str) -> Result<Vec<FolderEntry>> {
    let limits = &node.0.config.limits;
    let mut out = Vec::new();
    let mut total_bytes = 0usize;
    request(node, peer, Op::List, folder, path, &[], |reply| {
        if out.len().saturating_add(reply.entries.len()) > limits.max_folder_list_entries {
            return Err(protocol("folder listing exceeds entry limit"));
        }
        for entry in reply.entries {
            total_bytes = total_bytes.saturating_add(entry.name.len().saturating_add(LIST_ENTRY_OVERHEAD));
            if total_bytes > limits.max_folder_list_bytes {
                return Err(protocol("folder listing exceeds size limit"));
            }
            out.push(FolderEntry { name: entry.name, dir: entry.dir, size: entry.size });
        }
        Ok(reply.done)
    })
    .await?;
    Ok(out)
}

pub(crate) async fn read_remote(node: &Node, peer: NodeId, folder: &str, path: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    request(node, peer, Op::Read, folder, path, &[], |reply| {
        bytes.extend_from_slice(&reply.data);
        if bytes.len() as u64 > MAX_FILE {
            return Err(protocol("the file is larger than the owner said"));
        }
        Ok(reply.done)
    })
    .await?;
    Ok(bytes)
}

pub(crate) async fn write_remote(node: &Node, peer: NodeId, folder: &str, path: &str, bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 > MAX_FILE {
        return Err(omgui_util_api::error::err(Errc::InvalidArgument, too_big("written")));
    }
    request(node, peer, Op::Write, folder, path, bytes, |reply| {
        if reply.done && !reply.ready && reply.data.is_empty() && reply.entries.is_empty() {
            Ok(true)
        } else {
            Err(protocol("expected a terminal upload acknowledgement"))
        }
    }).await
}

#[cfg(test)]
mod tests;
