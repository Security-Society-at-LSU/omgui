use super::{Launcher, Reply, WorkerRequest};
use crate::rpc::host_tool_result;
use omgui_rpc::rpc;
use omgui_tools_api::{CallCtx, ToolOutput, ToolSpec};
use omgui_harness_api::{NativeWorkerState, NativeWorkerStatus};
use omgui_util_api::error::{Errc, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

const CHILD_FD: libc::c_int = 3;
const MAX_FRAME: usize = 1024 * 1024;
const MAX_IN_FLIGHT: usize = 32;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(1);
const UNKNOWN_ATTEMPT: &str = "unknown_jam_worker";

pub(super) fn inherit(command: &mut Command, extension: &Path) -> io::Result<UnixStream> {
    let (parent, child) = std::os::unix::net::UnixStream::pair()?;
    parent.set_nonblocking(true)?;
    let parent = UnixStream::from_std(parent)?;
    unsafe {
        command.pre_exec(move || {
            let fd = child.as_raw_fd();
            let ret = if fd == CHILD_FD {
                libc::fcntl(fd, libc::F_SETFD, 0)
            } else {
                libc::dup2(fd, CHILD_FD)
            };
            if ret == -1 { return Err(io::Error::last_os_error()); }
            Ok(())
        });
    }
    command.arg("--extension").arg(extension).env("OMGUI_JAM_FD", "3");
    Ok(parent)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ready {
    #[serde(rename = "type")]
    kind: String,
    protocol_version: u32,
    supports_jam_workers: bool,
    jam_worker_access: Vec<String>,
}

impl Launcher {
    pub(super) async fn connect(socket: UnixStream, mut exited: oneshot::Receiver<()>) -> Option<Self> {
        let (read, write) = socket.into_split();
        let mut read = BufReader::new(read);
        let mut line = Vec::new();
        let ready = tokio::select! {
            result = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_frame(&mut read, &mut line)) => result.ok()?.ok()?,
            _ = &mut exited => return None,
        };
        let ready: Ready = serde_json::from_value(ready).ok()?;
        if ready.kind != "ready" || ready.protocol_version != 1 || !ready.supports_jam_workers
            || !ready.jam_worker_access.iter().any(|access| access == "read-only")
        {
            return None;
        }
        let (requests, rx) = mpsc::channel(MAX_IN_FLIGHT);
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = serve(read, write, line, rx) => {},
                _ = exited => {},
            }
        });
        Some(Self { requests, task: omgui_task::OwnedTask::new(task) })
    }
}

type Bindings = HashMap<String, Option<Vec<ToolSpec>>>;

struct Pending {
    reply: Reply,
    attempt_id: String,
    command: &'static str,
}

fn enqueue(id: &str, request: WorkerRequest, bindings: &mut Bindings) -> Result<(Frame, String, &'static str)> {
    #[derive(Serialize)]
    struct Envelope<'a> {
        id: &'a str,
        #[serde(flatten)]
        request: &'a WorkerRequest,
    }

    Errc::Conflict.reject_if(request.start.is_some() && bindings.contains_key(&request.attempt_id),
        "jam attempt already has a native worker binding")?;
    let frame = Frame::encode(&Envelope { id, request: &request })
        .map_err(|err| omgui_util_api::error::err(Errc::InvalidArgument, err.to_string()))?;
    if let Some(start) = request.start {
        bindings.insert(request.attempt_id.clone(), Some(start.tools));
    }
    Ok((frame, request.attempt_id, request.command))
}

async fn serve(mut read: BufReader<OwnedReadHalf>, mut write: OwnedWriteHalf, mut line: Vec<u8>, mut requests: mpsc::Receiver<(WorkerRequest, Reply)>) -> io::Result<()> {
    let mut bindings = Bindings::new();
    let mut pending = HashMap::<String, Pending>::new();
    let mut outgoing = VecDeque::<Frame>::new();
    let mut offset = 0;
    let mut next_id = 0u64;
    let mut tools = JoinSet::<serde_json::Result<Frame>>::new();
    loop {
        tokio::select! {
            frame = read_frame(&mut read, &mut line) => {
                let mut frame = frame?;
                match frame["type"].as_str() {
                    Some("response") => {
                        let Some(id) = frame["id"].as_str() else { return invalid("jam launcher response is missing an ID"); };
                        let Some(request) = pending.remove(id) else { continue; };
                        if frame["command"] != request.command || !frame["success"].is_boolean() {
                            return invalid("unexpected jam launcher response");
                        }
                        let result = rpc::v1_result(&frame).and_then(rpc::decode::<NativeWorkerStatus>);
                        let unknown = result.as_ref().err().is_some_and(|err| err.code() == Some(UNKNOWN_ATTEMPT));
                        if (unknown || result.as_ref().is_ok_and(|status| status.state != NativeWorkerState::Running)
                            || request.command == "start_jam_worker" && matches!(result, Err(rpc::RpcError::Command { .. })))
                            && let Some(binding) = bindings.get_mut(&request.attempt_id)
                        {
                            *binding = None;
                        }
                        let result = if unknown { Err(omgui_util_api::error::err(Errc::NotFound, "OMP does not know this jam attempt")) } else { result.map_err(Error::from) };
                        let _ = request.reply.send(result);
                    }
                    Some("host_tool_call") => {
                        let Some(id) = frame.as_object_mut().and_then(|f| f.remove("id")).filter(Value::is_string) else {
                            return invalid("jam worker tool call is missing an ID");
                        };
                        let call = tool_call(frame, &bindings);
                        match call {
                            Ok(call) if tools.len() < MAX_IN_FLIGHT => {
                                tools.spawn(async move {
                                    let output = call.await.unwrap_or_else(|e| ToolOutput::error(e.message));
                                    tool_frame(&id, output)
                                });
                            }
                            other => {
                                let error = other.err().unwrap_or("too many outstanding jam worker tool calls");
                                outgoing.push_back(tool_frame(&id, ToolOutput::error(error)).map_err(io::Error::other)?);
                            }
                        }
                    }
                    _ => return invalid("unexpected message on the jam launcher channel"),
                }
            }
            request = requests.recv() => {
                let Some((op, reply)) = request else { return Ok(()); };
                if reply.is_closed() { continue; }
                if pending.len() >= MAX_IN_FLIGHT {
                    pending.retain(|_, req| !req.reply.is_closed());
                }
                if pending.len() >= MAX_IN_FLIGHT || outgoing.len() >= MAX_IN_FLIGHT {
                    let _ = reply.send(Err(omgui_util_api::error::err(Errc::Busy, "too many outstanding OMP jam launcher requests")));
                    continue;
                }
                next_id += 1;
                let id = format!("j{next_id}");
                match enqueue(&id, op, &mut bindings) {
                    Ok((frame, attempt_id, command)) => {
                        pending.insert(id, Pending { reply, attempt_id, command });
                        outgoing.push_back(frame);
                    }
                    Err(error) => { let _ = reply.send(Err(error)); }
                }
            }
            Some(result) = tools.join_next(), if !tools.is_empty() => {
                outgoing.push_back(result.map_err(io::Error::other)?.map_err(io::Error::other)?);
            }
            result = async { write.write(&outgoing.front().unwrap().0[offset..]).await }, if !outgoing.is_empty() => {
                let count = result?;
                if count == 0 { return Err(io::ErrorKind::WriteZero.into()); }
                offset += count;
                if offset == outgoing.front().unwrap().0.len() {
                    outgoing.pop_front();
                    offset = 0;
                }
            }
        }
        if outgoing.len() > MAX_IN_FLIGHT { return invalid("jam launcher output queue is full"); }
    }
}

fn tool_call(mut frame: Value, bindings: &Bindings) -> std::result::Result<impl Future<Output = Result<ToolOutput>> + use<>, &'static str> {
    let attempt_id = frame["jamAttemptId"].as_str().ok_or("invalid jam attempt binding")?;
    let tools = bindings.get(attempt_id).and_then(Option::as_ref).ok_or("unknown jam attempt binding")?;
    let name = frame["toolName"].as_str().ok_or("missing jam worker tool name")?;
    let tool = tools.iter().find(|tool| tool.name == name).ok_or("unknown jam worker tool")?;
    let ctx = CallCtx { session_id: attempt_id.into(), harness: Some(crate::HARNESS.into()), ..Default::default() };
    let args = frame.as_object_mut().and_then(|frame| frame.remove("arguments")).filter(Value::is_object)
        .ok_or("missing jam worker tool arguments object")?;
    let run = tool.run.clone();
    Ok(async move { run(ctx, args).await })
}

fn tool_frame(id: &Value, output: ToolOutput) -> serde_json::Result<Frame> {
    Frame::encode(&host_tool_result(id, output)).or_else(|_| {
        Frame::encode(&host_tool_result(id, ToolOutput::error("jam worker tool output exceeded the frame limit")))
    })
}

#[derive(Default)]
struct Frame(Vec<u8>);

impl Frame {
    fn encode(value: &impl Serialize) -> serde_json::Result<Self> {
        let mut frame = Self::default();
        serde_json::to_writer(&mut frame, value)?;
        frame.0.push(b'\n');
        Ok(frame)
    }
}

impl io::Write for Frame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME - self.0.len() { return invalid("jam launcher frame exceeds the size limit"); }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

async fn read_frame(read: &mut BufReader<OwnedReadHalf>, line: &mut Vec<u8>) -> io::Result<Value> {
    let mut bounded = read.take((MAX_FRAME + 1 - line.len()) as u64);
    bounded.read_until(b'\n', line).await?;
    if line.last() != Some(&b'\n') {
        if line.len() > MAX_FRAME { return invalid("jam launcher frame exceeds the size limit"); }
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    line.pop();
    let frame = serde_json::from_slice(line).map_err(io::Error::other)?;
    line.clear();
    Ok(frame)
}

fn invalid<T>(message: &'static str) -> io::Result<T> { Err(io::Error::new(io::ErrorKind::InvalidData, message)) }
