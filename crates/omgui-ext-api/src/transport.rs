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

pub struct InProcess(Sender<(ExtensionCall, Callbacks, Sender<RpcResult>)>);

impl InProcess {
    pub fn new(mut extension: Box<dyn ExtensionHandle>) -> std::io::Result<Self> {
        let (send, requests) = mpsc::channel();
        let transport = Self(send);
        std::thread::Builder::new().name("extension".into()).spawn(move || {
            for (call, mut host, reply) in requests {
                let result = match call {
                    ExtensionCall::Initialize { protocol, .. } if protocol != PROTOCOL => Err("unsupported Host RPC protocol".into()),
                    call => extension.dispatch(call, &mut host),
                };
                if reply.send(result).is_err() { break; }
            }
        })?;
        Ok(transport)
    }
}

impl Transport for InProcess {
    fn request(&mut self, frame: Value, host: &mut dyn Host) -> RpcResult {
        let Request { id, call, .. } = serde_json::from_value(frame).map_err(|e| e.to_string())?;
        let (callbacks, calls) = mpsc::channel();
        let (reply, result) = mpsc::channel();
        self.0.send((call, Callbacks(callbacks), reply)).map_err(|e| e.to_string())?;
        for (call, respond) in calls {
            respond.send(host.call(call)).map_err(|e| e.to_string())?;
        }
        let result = result.recv().map_err(|e| e.to_string())?;
        serde_json::to_value(Response::new(id, result)).map_err(|e| e.to_string())
    }
}
