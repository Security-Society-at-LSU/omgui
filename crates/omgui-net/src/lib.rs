use omgui_util_api::ensure;
mod platform;
pub use platform::pipe;

use futures::{StreamExt, future::BoxFuture};
use omgui_bus_api::{NodeKey, trust::TlsVerifySigner};
use omgui_util_api::{error::{Context, Errc, Result, err, fail}, LockExt, RwLockExt};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashMap, path::{Path, PathBuf}, process::Stdio, sync::atomic::{AtomicU64, Ordering}};
use std::{sync::{Arc, Mutex, RwLock}, time::{Duration, Instant}};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, sync::{Mutex as AsyncMutex, MutexGuard, broadcast, oneshot}};
use tokio::time::timeout;
use tokio_util::codec::LengthDelimitedCodec;

const MAX_FRAME: usize = 16 << 20;
const EVENT_CAPACITY: usize = 8192;

pub type BoxReader = Box<dyn tokio::io::AsyncRead + Send + Unpin>;
pub type BoxWriter = Box<dyn tokio::io::AsyncWrite + Send + Unpin>;

#[derive(Clone, Debug)] pub struct Event { pub name: String, pub data: Value }

pub type Handler = Arc<dyn Fn(Value) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

pub fn find_netd() -> Option<PathBuf> {
    if let Some(path) = omgui_exec::program::packaged_companion(platform::NETD) {
        return path.is_file().then_some(path);
    }
    let beside_exe = || Some(std::env::current_exe().ok()?.parent()?.join(platform::NETD));
    std::env::var("OMGUI_NETD").ok().map(PathBuf::from).filter(|p| p.is_file())
        .or_else(|| beside_exe().filter(|p| p.is_file()))
        .or_else(|| omgui_exec::program::which("omgui-netd"))
}

#[derive(Serialize)]
struct Request<'a, T: ?Sized> {
    id: u64,
    method: &'a str,
    params: &'a T,
}

async fn write_frame(mut w: MutexGuard<'_, BoxWriter>, frame: impl Serialize) -> Result<()> {
    let mut buf = vec![0; 4];
    serde_json::to_writer(&mut buf, &frame)?;
    drop(frame);
    let len = buf.len() - 4;
    ensure!(len <= MAX_FRAME, Errc::Protocol, "control frame too large: {len} bytes");
    buf[..4].copy_from_slice(&(len as u32).to_be_bytes());
    w.write_all(&buf).await?;
    w.flush().await.map_err(Into::into)
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value>>>;
type Child = Box<dyn process_wrap::tokio::ChildWrapper>;

pub struct NetdClient {
    endpoint: String,
    write: AsyncMutex<BoxWriter>,
    next_id: AtomicU64,
    pending: Mutex<Option<Pending>>,
    events: broadcast::Sender<Event>,
    handlers: RwLock<HashMap<String, Handler>>,
    pubkey: NodeKey,
    child: Mutex<Option<Child>>,
}

impl Drop for NetdClient {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.locked().take() {
            child.stdin().take();
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline && !matches!(child.try_wait(), Ok(Some(_))) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.start_kill();
        }
    }
}

fn handle_frame(client: Arc<NetdClient>, mut frame: Value) {
    if let Some(Value::String(name)) = frame.get_mut("event").map(Value::take) {
        let _ = client.events.send(Event { name, data: frame["data"].take() });
    } else if let Some(method) = frame.get("method") {
        let method = method.as_str().unwrap_or_default();
        let handler = client.handlers.read_ok().get(method).cloned().ok_or_else(|| method.to_owned());
        let id = frame["id"].take();
        let params = frame["params"].take();
        tokio::spawn(async move {
            let result = match handler {
                Ok(h) => h(params).await,
                Err(method) => fail(Errc::Unsupported, format!("method not found: {method}")),
            };
            let mut reply = json!({});
            reply["id"] = id;
            match result {
                Ok(value) => reply["result"] = value,
                Err(e) => reply["error"] = json!({"code": e.code, "msg": e.message}),
            }
            let _ = write_frame(client.write.lock().await, reply).await;
        });
    } else if let Some(tx) = frame["id"].as_u64().and_then(|id| client.pending.locked().as_mut()?.remove(&id)) {
        let _ = tx.send(match frame.get("error") {
            Some(e) => fail(
                e.get("code").filter(|code| code.is_string()).and_then(|code| Errc::deserialize(code).ok()).unwrap_or(Errc::Internal),
                e["msg"].as_str().unwrap_or_default(),
            ),
            None => Ok(frame["result"].take()),
        });
    }
}

impl std::fmt::Debug for NetdClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetdClient").field("pid", &self.pid()).field("endpoint", &self.endpoint()).finish_non_exhaustive()
    }
}

async fn connect_auth(
    endpoint: &str,
    abort: impl FnMut() -> Option<String>,
    tag: u8,
    key: &[u8],
    what: &str,
) -> Result<pipe::Stream> {
    const LIMIT: Duration = Duration::from_secs(5);
    let mut stream = pipe::connect_retry(endpoint, LIMIT, abort).await
        .map_err(|e| err(Errc::Io, format!("connecting to daemon at {endpoint}: {e}")))?;
    stream.write_all(&[std::slice::from_ref(&tag), key].concat()).await
        .map_err(|e| err(Errc::Io, format!("authenticating {what}: {e}")))?;
    let mut ack = [0];
    match timeout(LIMIT, stream.read_exact(&mut ack)).await {
        Ok(Ok(_)) if ack[0] == 1 => Ok(stream),
        Ok(Ok(_)) => fail(Errc::Auth, format!("{what} rejected (ack {:02x})", ack[0])),
        Ok(Err(e)) => fail(Errc::Io, format!("{what} ack: {e}")),
        Err(_) => fail(Errc::Timeout, format!("{what} ack timed out")),
    }
}

impl NetdClient {
    fn new(endpoint: String, write: BoxWriter, pubkey: NodeKey, child: Option<Child>) -> Self {
        Self {
            endpoint,
            write: AsyncMutex::new(write),
            next_id: AtomicU64::new(1),
            pending: Mutex::new(Some(Pending::new())),
            events: broadcast::Sender::new(EVENT_CAPACITY),
            handlers: RwLock::default(),
            pubkey,
            child: Mutex::new(child),
        }
    }

    pub async fn spawn(exe: &Path, signer: Arc<dyn TlsVerifySigner>) -> Result<Arc<Self>> {
        let secret_hex = omgui_id::random_hex(32);
        let secret: [u8; 32] = data_encoding::HEXLOWER.decode(secret_hex.as_bytes()).expect("random_hex yields lowercase hex").try_into().expect("64 hex chars decode to 32 bytes");
        let endpoint = pipe::new_endpoint();
        let mut cmd = omgui_exec::exec::command(exe, &[], &[], None);
        cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut cmd = omgui_exec::exec::job_tree(cmd, "OMGUI network companion".into())?;
        let mut child = cmd.spawn().map_err(|e| err(Errc::Io, format!("spawning {exe:?}: {e}")))?;
        let stderr_tail = platform::stderr_tail(child.stderr().take())?;
        let daemon_detail = |prefix: &str| {
            let tail = stderr_tail.as_ref().map(|t| t.joined()).unwrap_or_default();
            if tail.is_empty() { prefix.to_owned() } else { format!("{prefix}; stderr:\n{tail}") }
        };
        let stdin = child.stdin().as_mut().ok_or_else(|| err(Errc::Io, "daemon stdin unavailable"))?;
        let mut line = serde_json::to_vec(&json!({"pipe": endpoint, "secret": secret_hex}))?;
        line.push(b'\n');
        stdin.write_all(&line).await
            .map_err(|e| err(Errc::Io, daemon_detail(&format!("writing bootstrap to daemon: {e}"))))?;
        let abort = || match omgui_workload::process::try_wait_leader(&mut *child) {
            Ok(None) => None,
            Ok(Some(_)) => Some(daemon_detail("daemon exited")),
            Err(e) => Some(format!("waiting on daemon: {e}")),
        };
        let stream = connect_auth(&endpoint, abort, 1, &secret, "control").await?;
        let (read, write) = pipe::split_stream(stream);
        let client = Arc::new(Self::new(endpoint, write, signer.public_key(), Some(child)));
        let weak = Arc::downgrade(&client);
        client.register_handler("auth.sign_tls_verify", Arc::new(move |params| {
            let signer = signer.clone();
            Box::pin(async move {
                let b64 = params["transcript_b64"].as_str()
                    .ok_or_else(|| err(Errc::InvalidArgument, "auth.sign_tls_verify: missing transcript_b64"))?;
                let transcript = data_encoding::BASE64.decode(b64.as_bytes())
                    .map_err(|e| err(Errc::Parse, format!("auth.sign_tls_verify: bad base64: {e}")))?;
                Ok(json!({"sig_b64": data_encoding::BASE64.encode(&signer.sign_tls13_verify(&transcript)?)}))
            })
        }));
        tokio::spawn(async move {
            let mut frames = LengthDelimitedCodec::builder().max_frame_length(MAX_FRAME).new_read(read);
            while let Some(Ok(bytes)) = frames.next().await {
                let Ok(frame) = serde_json::from_slice(&bytes) else { break };
                let Some(client) = weak.upgrade() else { return };
                handle_frame(client, frame);
            }
            if let Some(client) = weak.upgrade() {
                let _pending = client.pending.locked().take();
            }
        });
        Ok(client)
    }

    pub async fn call<Req: Serialize + ?Sized, Resp: DeserializeOwned>(&self, method: &str, params: &Req) -> Result<Resp> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let closed = || err(Errc::Closed, "control channel closed");
        self.pending.locked().as_mut().ok_or_else(closed)?.insert(id, tx);
        let pending = scopeguard::guard(id, |id| { self.pending.locked().as_mut().and_then(|p| p.remove(&id)); });
        write_frame(self.write.lock().await, Request { id, method, params }).await
            .with_context(|| format!("calling {method}"))?;
        let response = rx.await.map_err(|_| closed())?;
        scopeguard::ScopeGuard::into_inner(pending);
        serde_json::from_value(response?).map_err(|e| err(Errc::Parse, format!("decoding {method} result: {e}")))
    }

    pub fn register_handler(&self, method: &str, handler: Handler) { self.handlers.write_ok().insert(method.to_string(), handler); }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Event> { self.events.subscribe() }

    pub async fn open_data_stream(&self, token: [u8; 16]) -> Result<(BoxReader, BoxWriter)> {
        Ok(pipe::split_stream(connect_auth(self.endpoint(), || None, 2, &token, "data stream").await?))
    }

    pub fn is_running(&self) -> bool { self.child.locked().as_mut().is_some_and(|c| matches!(omgui_workload::process::try_wait_leader(&mut **c), Ok(None))) }

    pub async fn shutdown(&self) {
        let Some(mut child) = self.child.locked().take() else { return };
        child.stdin().take();
        if timeout(Duration::from_secs(1), omgui_workload::process::wait_leader_and_kill_job(&mut *child)).await.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    }

    pub fn pid(&self) -> Option<u32> { self.child.locked().as_ref().and_then(|c| c.id()) }

    pub fn endpoint(&self) -> &str { &self.endpoint }
}

#[derive(Clone, Default)]
pub struct NetdSlot(Arc<SlotInner>);

#[derive(Default)]
struct SlotInner {
    state: Mutex<Option<Arc<NetdClient>>>,
    gate: AsyncMutex<()>,
}

impl std::fmt::Debug for NetdSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.debug_struct("NetdSlot").finish_non_exhaustive() }
}

impl NetdSlot {
    pub async fn get_or_spawn(&self, signer: Arc<dyn TlsVerifySigner>) -> Result<Arc<NetdClient>> {
        let _gate = self.0.gate.lock().await;
        if let Some(client) = self.0.state.locked().as_ref().filter(|client| client.is_running()) {
            ensure!(client.pubkey == signer.public_key(), Errc::InvalidArgument, "running netd client serves a different public key");
            return Ok(client.clone());
        }
        let exe = find_netd().ok_or_else(|| err(Errc::NotFound, "omgui-netd executable not found"))?;
        let client = NetdClient::spawn(&exe, signer).await?;
        *self.0.state.locked() = Some(client.clone());
        Ok(client)
    }

    pub fn current(&self) -> Option<Arc<NetdClient>> { self.0.state.locked().clone() }

    pub async fn shutdown(&self) {
        let client = self.0.state.locked().take();
        if let Some(client) = client { client.shutdown().await; }
    }
}

#[cfg(test)]
mod tests;
