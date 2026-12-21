mod platform;
pub use platform::pipe;

use futures::future::BoxFuture;
use omgui_bus_api::{NodeKey, trust::TlsVerifySigner};
use omgui_util_api::error::{Errc, Result, err, fail};
use omgui_util_api::{LockExt, RwLockExt};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStdin;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard, broadcast, oneshot};
use tokio::time::timeout;

const MAX_FRAME: usize = 16 << 20;
const EVENT_CAPACITY: usize = 8192;

pub type BoxReader = Box<dyn tokio::io::AsyncRead + Send + Unpin>;
pub type BoxWriter = Box<dyn tokio::io::AsyncWrite + Send + Unpin>;

#[derive(Clone, Debug)] pub struct Event { pub name: String, pub data: Value }

pub type Handler = Arc<dyn Fn(Value) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

pub fn find_netd() -> Option<PathBuf> {
    let beside_exe = || Some(std::env::current_exe().ok()?.parent()?.join(platform::NETD));
    std::env::var("OMGUI_NETD").ok().map(PathBuf::from).filter(|p| p.is_file())
        .or_else(|| beside_exe().filter(|p| p.is_file()))
        .or_else(|| omgui_exec::program::which("omgui-netd"))
}

async fn write_frame(mut w: MutexGuard<'_, BoxWriter>, frame: &Value) -> Result<()> {
    let mut buf = vec![0; 4];
    serde_json::to_writer(&mut buf, frame)?;
    let len = buf.len() - 4;
    if len > MAX_FRAME {
        return fail(Errc::Protocol, format!("control frame too large: {len} bytes"));
    }
    buf[..4].copy_from_slice(&(len as u32).to_be_bytes());
    w.write_all(&buf).await?;
    w.flush().await.map_err(Into::into)
}

async fn read_frame(r: &mut BoxReader) -> Option<Value> {
    let len = r.read_u32().await.ok()? as usize;
    if len > MAX_FRAME { return None; }
    let mut buf = vec![0; len];
    r.read_exact(&mut buf).await.ok()?;
    serde_json::from_slice(&buf).ok()
}

struct ClientInner {
    endpoint: String,
    write: AsyncMutex<BoxWriter>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>,
    events: broadcast::Sender<Event>,
    handlers: RwLock<HashMap<String, Handler>>,
    pubkey: NodeKey,
    child: Mutex<Option<Box<dyn process_wrap::tokio::ChildWrapper>>>,
    stdin: Mutex<Option<ChildStdin>>,
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        self.stdin.locked().take();
        if let Some(mut child) = self.child.locked().take() {
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline && !matches!(child.try_wait(), Ok(Some(_))) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.start_kill();
        }
    }
}

fn handle_frame(client: Arc<ClientInner>, mut frame: Value) {
    if let Some(name) = frame["event"].as_str().map(str::to_owned) {
        let _ = client.events.send(Event { name, data: frame["data"].take() });
    } else if let Some(method) = frame.get("method") {
        let method = method.as_str().unwrap_or_default().to_owned();
        let handler = client.handlers.read_ok().get(&method).cloned();
        let id = frame["id"].take();
        let params = frame["params"].take();
        tokio::spawn(async move {
            let result = match handler {
                Some(h) => h(params).await,
                None => fail(Errc::Unsupported, format!("method not found: {method}")),
            };
            let reply = match result {
                Ok(value) => json!({"id": id, "result": value}),
                Err(e) => json!({"id": id, "error": {"code": e.code, "msg": e.message}}),
            };
            let _ = write_frame(client.write.lock().await, &reply).await;
        });
    } else if let Some(id) = frame["id"].as_u64()
        && let Some(tx) = client.pending.locked().remove(&id) {
        let result = match frame.get("error") {
            Some(e) => {
                let code = serde_json::from_value(json!(e["code"].as_str())).unwrap_or(Errc::Internal);
                fail(code, e["msg"].as_str().unwrap_or_default())
            }
            None => Ok(frame["result"].take()),
        };
        let _ = tx.send(result);
    }
}

pub struct NetdClient {
    inner: Arc<ClientInner>,
}

impl std::fmt::Debug for NetdClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetdClient").field("pid", &self.pid()).field("endpoint", &self.inner.endpoint).finish_non_exhaustive()
    }
}

fn daemon_detail(stderr_tail: &Option<omgui_exec::exec::StderrTail>, prefix: &str) -> String {
    let tail = stderr_tail.as_ref().map(|t| t.joined()).unwrap_or_default();
    if tail.is_empty() { prefix.to_string() } else { format!("{prefix}; stderr:\n{tail}") }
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
    pub async fn spawn(exe: &Path, signer: Arc<dyn TlsVerifySigner>) -> Result<Arc<Self>> {
        let secret_hex = omgui_id::random_hex(32);
        let secret: [u8; 32] = data_encoding::HEXLOWER.decode(secret_hex.as_bytes()).expect("random_hex yields lowercase hex").try_into().expect("64 hex chars decode to 32 bytes");
        let endpoint = pipe::new_endpoint();
        let mut cmd = omgui_exec::exec::command(exe, &[], &[], None);
        cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut cmd = omgui_exec::exec::job_tree(cmd, "OMGUI network companion".into())?;
        let mut child = cmd.spawn().map_err(|e| err(Errc::Io, format!("spawning {exe:?}: {e}")))?;
        let mut stdin = child.stdin().take().ok_or_else(|| err(Errc::Io, "daemon stdin unavailable"))?;
        let stderr_tail = platform::stderr_tail(child.stderr().take())?;
        let mut line = serde_json::to_vec(&json!({"pipe": endpoint, "secret": secret_hex}))?;
        line.push(b'\n');
        stdin.write_all(&line).await
            .map_err(|e| err(Errc::Io, daemon_detail(&stderr_tail, &format!("writing bootstrap to daemon: {e}"))))?;
        let abort = || match child.try_wait() {
            Ok(None) => None,
            Ok(Some(_)) => Some(daemon_detail(&stderr_tail, "daemon exited")),
            Err(e) => Some(format!("waiting on daemon: {e}")),
        };
        let stream = connect_auth(&endpoint, abort, 1, &secret, "control").await?;
        let (mut read, write) = pipe::split_stream(stream);
        let inner = Arc::new(ClientInner {
            endpoint,
            write: AsyncMutex::new(write),
            next_id: AtomicU64::new(1),
            pending: Mutex::default(),
            events: broadcast::channel(EVENT_CAPACITY).0,
            handlers: RwLock::default(),
            pubkey: signer.public_key(),
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(Some(stdin)),
        });
        let weak = Arc::downgrade(&inner);
        let client = Arc::new(NetdClient { inner });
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
            while let Some(frame) = read_frame(&mut read).await {
                let Some(inner) = weak.upgrade() else { return };
                handle_frame(inner, frame);
            }
            if let Some(inner) = weak.upgrade() {
                let pending = std::mem::take(&mut *inner.pending.locked());
                for tx in pending.into_values() {
                    let _ = tx.send(fail(Errc::Closed, "control channel closed"));
                }
            }
        });
        Ok(client)
    }

    pub async fn call<Req: Serialize + ?Sized, Resp: DeserializeOwned>(&self, method: &str, params: &Req) -> Result<Resp> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.inner.pending.locked().insert(id, tx);
        write_frame(self.inner.write.lock().await, &json!({"id": id, "method": method, "params": params})).await
            .map_err(|e| {
                self.inner.pending.locked().remove(&id);
                err(e.code, format!("calling {method}: {e}"))
            })?;
        let value = rx.await.map_err(|_| err(Errc::Closed, format!("control channel closed while calling {method}")))??;
        serde_json::from_value(value).map_err(|e| err(Errc::Parse, format!("decoding {method} result: {e}")))
    }

    pub fn register_handler(&self, method: &str, handler: Handler) { self.inner.handlers.write_ok().insert(method.to_string(), handler); }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Event> { self.inner.events.subscribe() }

    pub async fn open_data_stream(&self, token: [u8; 16]) -> Result<(BoxReader, BoxWriter)> {
        Ok(pipe::split_stream(connect_auth(&self.inner.endpoint, || None, 2, &token, "data stream").await?))
    }

    pub fn is_running(&self) -> bool { self.inner.child.locked().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) }

    pub async fn shutdown(&self) {
        self.inner.stdin.locked().take();
        let child = self.inner.child.locked().take();
        if let Some(mut child) = child
            && timeout(Duration::from_secs(1), child.wait()).await.is_err() {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
    }

    pub fn pid(&self) -> Option<u32> { self.inner.child.locked().as_ref().and_then(|c| c.id()) }

    pub fn endpoint(&self) -> &str { &self.inner.endpoint }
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
        if let Some(client) = self.0.state.locked().as_ref() {
            match (client.is_running(), client.inner.pubkey == signer.public_key()) {
                (true, true) => return Ok(client.clone()),
                (true, false) => return fail(Errc::InvalidArgument, "running netd client serves a different public key"),
                _ => {}
            }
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
