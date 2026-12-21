use std::sync::mpsc::{self, Receiver, Sender};
use serde_json::Value;
use crate::{ExtensionCall, HostCall, JsonRpc, PROTOCOL, Request, Response, RpcResult};

pub trait Host {
    fn call(&mut self, call: HostCall) -> RpcResult;
}

pub trait ExtensionHandle: Send + 'static {
    fn dispatch(&mut self, call: ExtensionCall, host: &mut dyn Host) -> RpcResult;
}

pub trait Transport: Send {
    fn request(&mut self, frame: Value, host: &mut dyn Host) -> RpcResult;
}

pub struct InProcess {
    send: Sender<Value>,
    receive: Receiver<Value>,
}

impl InProcess {
    pub fn new(mut extension: Box<dyn ExtensionHandle>) -> std::io::Result<Self> {
        let (send, requests) = mpsc::channel();
        let (responses, receive) = mpsc::channel();
        std::thread::Builder::new().name("extension".into()).spawn(move || {
            let mut peer = Self { send: responses, receive: requests };
            while let Ok(frame) = peer.receive.recv() {
                if peer.respond(frame, |call, host| match call {
                    ExtensionCall::Initialize { protocol, .. } if protocol != PROTOCOL => Err("unsupported Host RPC protocol".into()),
                    call => extension.dispatch(call, host),
                }).is_err() { break; }
            }
        })?;
        Ok(Self { send, receive })
    }

    fn respond<M: serde::de::DeserializeOwned>(&mut self, frame: Value, dispatch: impl FnOnce(M, &mut Self) -> RpcResult) -> Result<(), String> {
        let Request { id, call, .. }: Request<M> = serde_json::from_value(frame).map_err(|e| e.to_string())?;
        let response = serde_json::to_value(Response::new(id, dispatch(call, self))).map_err(|e| e.to_string())?;
        self.send.send(response).map_err(|e| e.to_string())
    }
}

impl Host for InProcess {
    fn call(&mut self, call: HostCall) -> RpcResult {
        let frame = serde_json::to_value(Request { jsonrpc: JsonRpc::V2, id: 1, call }).map_err(|e| e.to_string())?;
        self.send.send(frame).map_err(|e| e.to_string())?;
        let frame = self.receive.recv().map_err(|e| e.to_string())?;
        serde_json::from_value::<Response>(frame).map_err(|e| e.to_string())?.result(1)
    }
}

impl Transport for InProcess {
    fn request(&mut self, frame: Value, host: &mut dyn Host) -> RpcResult {
        self.send.send(frame).map_err(|e| e.to_string())?;
        loop {
            let frame = self.receive.recv().map_err(|e| e.to_string())?;
            if frame.get("method").is_none() { return Ok(frame); }
            self.respond(frame, |call, _| host.call(call))?;
        }
    }
}
