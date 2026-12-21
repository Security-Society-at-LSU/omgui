use std::sync::mpsc::{self, Sender};
use serde_json::Value;
use crate::{ExtensionCall, HostCall, PROTOCOL, Request, Response, RpcResult};

pub trait Host {
    fn call(&mut self, call: HostCall) -> RpcResult;
}

pub trait ExtensionHandle: Send + 'static {
    fn dispatch(&mut self, call: ExtensionCall, host: &mut dyn Host) -> RpcResult;
}

pub trait Transport: Send {
    fn request(&mut self, frame: Value, host: &mut dyn Host) -> RpcResult;
}

struct Callbacks(Sender<(HostCall, Sender<RpcResult>)>);

impl Host for Callbacks {
    fn call(&mut self, call: HostCall) -> RpcResult {
        let (reply, result) = mpsc::channel();
        self.0.send((call, reply)).map_err(|e| e.to_string())?;
        result.recv().map_err(|e| e.to_string())?
    }
}

pub struct InProcess(Sender<(Value, Callbacks, Sender<Response>)>);

impl InProcess {
    pub fn new(mut extension: Box<dyn ExtensionHandle>) -> std::io::Result<Self> {
        let (send, requests) = mpsc::channel();
        let transport = Self(send);
        std::thread::Builder::new().name("extension".into()).spawn(move || {
            for (frame, mut host, reply) in requests {
                let Ok(Request { id, call, .. }) = serde_json::from_value(frame) else { break };
                let result = match call {
                    ExtensionCall::Initialize { protocol, .. } if protocol != PROTOCOL => Err("unsupported Host RPC protocol".into()),
                    call => extension.dispatch(call, &mut host),
                };
                if reply.send(Response::new(id, result)).is_err() { break; }
            }
        })?;
        Ok(transport)
    }
}

impl Transport for InProcess {
    fn request(&mut self, frame: Value, host: &mut dyn Host) -> RpcResult {
        let (callbacks, calls) = mpsc::channel();
        let (reply, result) = mpsc::channel();
        self.0.send((frame, Callbacks(callbacks), reply)).map_err(|e| e.to_string())?;
        for (call, respond) in calls {
            respond.send(host.call(call)).map_err(|e| e.to_string())?;
        }
        let result = result.recv().map_err(|e| e.to_string())?;
        serde_json::to_value(result).map_err(|e| e.to_string())
    }
}
