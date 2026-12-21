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

type Closed = watch::Receiver<bool>;

struct CancelOnDrop<'a>(&'a AtomicBool);

impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) { self.0.store(true, Ordering::Release); }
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

#[cfg_attr(test, derive(Clone))]
pub(super) struct State {
    limits: ResourceLimits,
    transfer_memory: Arc<PeerQuota>,
    blocking_jobs: Arc<PeerQuota>,
    #[cfg(test)]
    on_stage: Option<Arc<tests::Barrier<Stage>>>,
    #[cfg(test)]
    on_blocking: Option<Arc<tests::Barrier<BlockingStage>>>,
}

impl State {
    pub(super) fn new(limits: ResourceLimits) -> Self {
        Self {
            transfer_memory: PeerQuota::new(limits.max_transfer_bytes_per_peer, limits.max_transfer_bytes_global, "transfer memory"),
            blocking_jobs: PeerQuota::new(limits.max_blocking_jobs_per_peer, limits.max_blocking_jobs_global, "blocking work"),
            limits,
            #[cfg(test)]
            on_stage: None,
            #[cfg(test)]
            on_blocking: None,
        }
    }

    async fn hit(&self, _stage: Stage) {
        #[cfg(test)]
        if let Some((release, _)) = self.on_stage.as_ref().and_then(|gate| gate.enter(_stage)) {
            let _ = release.await;
        }
    }

    fn hit_blocking(&self, _stage: BlockingStage) {
        #[cfg(test)]
        if let Some((release, done)) = self.on_blocking.as_ref().and_then(|gate| gate.enter(_stage)) {
            let _ = release.blocking_recv();
            let _ = done.send(());
        }
    }
}

struct ResolvedTarget {
    anchored: fs::Root,
    relative: fs::RelativePath,
}

struct FolderOperation {
    peer: NodeId,
    closed: Closed,
    dropped: AtomicBool,
    state: Arc<State>,
    access: Arc<GrantAccess>,
    grants: Vec<VerifiedGrant>,
    op: Option<Op>,
    folder: String,
    path: String,
}

impl FolderOperation {
    fn is_cancelled(&self) -> bool {
        self.dropped.load(Ordering::Acquire) || *self.closed.borrow()
    }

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

async fn run_cancellable<T>(closed: &Closed, fut: impl Future<Output = Result<T>>) -> Result<T> {
    crate::transport::while_connected(closed.clone(), fut).await.ok_or_else(cancelled_err)?
}

pub(crate) async fn serve(node: &Node, conn: &Connection, stream: &mut Stream) -> Result<()> {
    serve_inner(&node.0.grants, conn.remote(), stream, conn.closed_watch(), node.0.protocols.folder.clone()).await
}

async fn serve_inner(grants: &GrantService, peer: NodeId, stream: &mut Stream, closed: Closed, state: Arc<State>) -> Result<()> {
    let handshake_limit = state.limits.handshake_idle_timeout;
    let request = run_cancellable(&closed, wire::recv_idle::<FolderRequest>(&mut stream.recv, handshake_limit))
        .await?
        .ok_or_else(|| protocol("no request"))?;
    let proven = run_cancellable(&closed, async {
        tokio::time::timeout(handshake_limit, grants.challenge(peer, stream))
            .await
            .map_err(|_| omgui_util_api::error::err(Errc::Timeout, "folder challenge timed out"))?
    }).await?;
    let operation = Arc::new(FolderOperation {
        peer,
        closed,
        dropped: AtomicBool::new(false),
        state,
        access: grants.access.clone(),
        grants: proven,
        op: Op::parse(&request.op),
        folder: request.folder,
        path: request.path,
    });
    let _cancel = CancelOnDrop(&operation.dropped);
    operation.serve(stream, request.size).await
}

impl FolderOperation {
    async fn send(&self, tx: &mut SendHalf, msg: &FolderReply) -> Result<()> {
        run_cancellable(&self.closed, wire::send_idle(tx, msg, self.state.limits.io_idle_timeout)).await
    }

    async fn send_data(&self, tx: &mut SendHalf, msg: &FolderReply, root: &str) -> Result<bool> {
        if let Err(error) = self.check_effective(root) {
            self.send(tx, &reply(error)).await?;
            return Ok(false);
        }
        let check = || self.check_effective(root).map_err(refused);
        run_cancellable(&self.closed, wire::send_checked_idle(tx, msg, check, self.state.limits.io_idle_timeout)).await?;
        Ok(true)
    }

    async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        tx: &mut SendHalf,
        work: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<Option<T>> {
        let result = run_cancellable(&self.closed, async {
            let permit = self.state.blocking_jobs.try_reserve(self.peer, 1)?;
            if self.is_cancelled() {
                return Err(cancelled_err());
            }
            let operation = self.clone();
            let task = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                work(&operation)
            });
            omgui_task::OwnedTask::new(task).await.map_err(omgui_task::join_error)?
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
            if this.is_cancelled() {
                return Err(cancelled_err());
            }
            let now = this.access.now_ms();
            resolve(&|path| this.allows_path(path, now), op, &this.folder, &this.path).map_err(refused)
        }).await?;
        let Some(resolved) = resolved else { return Ok(()) };

        if op == Op::Write {
            let reservation = match self.state.transfer_memory.try_reserve(self.peer, size as usize) {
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
        let loaded = self.blocking(tx, move |this| {
            if this.is_cancelled() {
                return Err(cancelled_err());
            }
            this.check_effective(resolved.anchored.canonical()).map_err(refused)?;
            let load = if op == Op::List { Self::list_reserved } else { Self::read_reserved };
            let (frame, reservation) = load(this, &resolved).map_err(refused)?;
            Ok((resolved, frame, reservation))
        }).await?;
        let Some((resolved, frame, _reservation)) = loaded else { return Ok(()) };
        let root = resolved.anchored.canonical();
        if op == Op::List {
            if frame.encoded_len() > self.state.limits.max_folder_list_frame_bytes.min(wire::MAX_FRAME_SIZE) {
                return self.send(tx, &reply("folder listing exceeds frame budget".into())).await;
            }
            self.state.hit(Stage::ListRelease).await;
        } else if frame.data.len() <= CHUNK {
            self.state.hit(Stage::ReadRelease(0)).await;
        } else {
            let mut chunks = frame.data.chunks(CHUNK).enumerate().peekable();
            let mut part = FolderReply { data: Vec::with_capacity(CHUNK), ..FolderReply::default() };
            while let Some((index, chunk)) = chunks.next() {
                self.state.hit(Stage::ReadRelease(index)).await;
                part.data.clear();
                part.data.extend_from_slice(chunk);
                part.done = chunks.peek().is_none();
                if !self.send_data(tx, &part, root).await? { break; }
            }
            return Ok(());
        }
        self.send_data(tx, &frame, root).await.map(drop)
    }

    async fn write(self: &Arc<Self>, stream: &mut Stream, resolved: ResolvedTarget, size: usize, reservation: QuotaReservation) -> Result<()> {
        let mut bytes = Vec::with_capacity(size);
        loop {
            let complete = bytes.len() == size;
            if complete {
                self.state.hit(Stage::WriteCommit).await;
            }
            if self.is_cancelled() {
                return Err(cancelled_err());
            }
            if let Err(error) = self.check_effective(resolved.anchored.canonical()) {
                return self.send(&mut stream.send, &reply(error)).await;
            }
            if complete {
                break;
            }
            let next = wire::recv_idle::<FolderRequest>(&mut stream.recv, self.state.limits.io_idle_timeout);
            let chunk = run_cancellable(&self.closed, next).await?.unwrap_or_default();
            if chunk.data.is_empty() || bytes.len() + chunk.data.len() > size {
                return self.send(&mut stream.send, &reply("the file's bytes don't match its size".into())).await;
            }
            bytes.extend_from_slice(&chunk.data);
        }

        let written = self.blocking(&mut stream.send, move |this| {
            let _reservation = reservation;
            this.state.hit_blocking(BlockingStage::Write);
            if this.is_cancelled() {
                return Err(cancelled_err());
            }
            this.check_effective(resolved.anchored.canonical()).map_err(refused)?;
            resolved.anchored.write_atomic_checked(&resolved.relative, &bytes, || {
                use std::io::{Error, ErrorKind};
                this.check_effective(resolved.anchored.canonical()).map_err(|error| Error::new(ErrorKind::PermissionDenied, error))?;
                if this.is_cancelled() {
                    return Err(Error::new(ErrorKind::Interrupted, "folder request cancelled"));
                }
                Ok(())
            }).map_err(|error| {
                if this.is_cancelled() { cancelled_err() } else { refused(error.format_op(&this.path)) }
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
    if !covered(anchored.canonical()) {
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
    Ok(ResolvedTarget { anchored, relative })
}

impl FolderOperation {
    fn list_reserved(&self, resolved: &ResolvedTarget) -> Result<(FolderReply, QuotaReservation), String> {
        let limits = &self.state.limits;
        let mut reservation = self.state.transfer_memory.try_reserve(self.peer, 0).map_err(|e| e.message)?;
        let mut entries = Vec::new();
        let mut scanned = 0usize;
        let denied = |message| fs::FsError::Io(std::io::Error::other(message));
        resolved.anchored.visit(&resolved.relative, |entry| {
            if self.is_cancelled() { return Err(denied("folder request cancelled".to_owned())); }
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
            if reservation.amount.saturating_add(entry_bytes) > limits.max_folder_list_bytes {
                return Err(denied("folder listing exceeds the size limit".to_owned()));
            }
            reservation.grow(entry_bytes).map_err(|e| denied(e.message))?;
            entries.push(entry);
            Ok(())
        }).map_err(|e| e.format_op(""))?;
        self.state.hit_blocking(BlockingStage::List);
        fs::sort_entries(&mut entries);
        Ok((done_reply(entries, Vec::new()), reservation))
    }

    fn read_reserved(&self, resolved: &ResolvedTarget) -> Result<(FolderReply, QuotaReservation), String> {
        let mut file = resolved.anchored.open_read(&resolved.relative).map_err(|e| e.format_op(""))?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("not a file".into());
        }
        if meta.len() > MAX_FILE {
            return Err(too_big("opened"));
        }
        let len = meta.len() as usize;
        let mut reservation = self.state.transfer_memory.try_reserve(self.peer, len).map_err(|e| e.message)?;
        self.state.hit_blocking(BlockingStage::Read);
        let mut buf = Vec::with_capacity(len);
        let mut chunk = [0; 8192];
        loop {
            if self.is_cancelled() { return Err("folder request cancelled".into()); }
            let count = match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.to_string()),
            };
            let end = buf.len() + count;
            if end as u64 > MAX_FILE { return Err(too_big("opened")); }
            if end > reservation.amount {
                reservation.grow(end - reservation.amount).map_err(|e| e.message)?;
                buf.reserve_exact(count);
            }
            buf.extend_from_slice(&chunk[..count]);
        }
        Ok((done_reply(Vec::new(), buf), reservation))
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
