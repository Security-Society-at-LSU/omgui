use std::collections::HashMap;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::documents::{Rejection, Snapshot};
use super::{DEADLINE, Id, State, error, notification, success, valid_id};

const TOKENS: [&str; 2] = ["workDoneToken", "partialResultToken"];
const MAX_PENDING: usize = 256;

pub(super) struct Request {
    peer: Id,
    original: Value,
    snapshot: Option<Snapshot>,
    tokens: [Option<Value>; 2],
}

pub(super) struct Command {
    wire: Id,
    peer: Id,
    pub(super) deadline: Instant,
    edits: HashMap<Id, Value>,
    reply: Option<Value>,
}

fn cancellation(id: Id) -> Value {
    notification("$/cancelRequest", json!({"id":id}))
}

fn token(wire: Id, kind: usize) -> Value { Value::String(format!("omgui:{wire}:{kind}")) }

fn rejected(id: Value, reason: Rejection) -> Value {
    match reason {
        Rejection::Outside => error(id, -32602, "LSP target outside the authorized workspace"),
        Rejection::Stale => error(id, -32801, "Document changed; resync before retrying"),
    }
}

fn declined(id: Value) -> Value {
    success(id, json!({"applied":false, "failureReason":"No active command owns this workspace edit"}))
}

impl State {
    pub(super) async fn client(&mut self, peer: Id, mut message: Value) {
        let client = self.peer(peer);
        if message["jsonrpc"] != "2.0" || message.get("id").is_some_and(|id| !valid_id(id)) {
            client.failed = true;
            return;
        }
        let Some(method) = message["method"].as_str() else { return self.edit_response(peer, message).await };
        match (method, message.get("id").is_some()) {
            ("exit", false) => return self.detach(peer).await,
            _ if client.shutdown => return,
            ("shutdown", true) => {
                client.ready = false;
                client.shutdown = true;
                client.send(success(message["id"].take(), Value::Null));
                return self.release(peer).await;
            }
            (_, true) if !client.ready => return client.send(error(message["id"].take(), -32002, "Client not initialized")),
            (_, true) if method.starts_with("omp/") || method.starts_with("textDocument/did") || method.starts_with("workspace/did")
                || matches!(method, "initialize" | "exit" | "initialized" | "workspace/applyEdit") => {
                return client.send(error(message["id"].take(), -32600, "Invalid LSP request"));
            }
            (_, true) => return self.request(peer, message).await,
            ("initialized", false) if !client.ready => return self.ready(peer),
            _ if !client.ready => return,
            _ => {}
        }
        let params = &message["params"];
        match method {
            "$/cancelRequest" => {
                if let Some(wire) = self.wire(peer, &params["id"]) { self.cancel(wire, true); }
            }
            "window/workDoneProgress/cancel" => {
                if let Some((&wire, _)) = self.pending.iter().find(|(_, request)| {
                    request.peer == peer && request.tokens[0].as_ref() == Some(&params["token"])
                }) {
                    message["params"]["token"] = token(wire, 0);
                    self.upstream.push(message);
                }
            }
            "workspace/didChangeConfiguration" => {
                if let Some(settings) = &self.settings {
                    if settings != &params["settings"] { self.peer(peer).failed = true; }
                } else {
                    self.settings = Some(params["settings"].clone());
                    self.upstream.push(message);
                }
            }
            "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didSave" | "textDocument/didClose" => {
                let cached = matches!(method, "textDocument/didOpen" | "textDocument/didChange")
                    .then(|| self.replay.diagnostic(&params["textDocument"]["uri"]))
                    .flatten();
                if self.documents.sync(peer, message, &mut self.upstream).await.is_none() {
                    self.peer(peer).failed = true;
                } else if let Some((generation, cached)) = cached
                    && *generation == self.documents.version(&cached["params"]["uri"])
                    && let Some(mapped) = self.documents.diagnostic(peer, cached)
                {
                    self.peer(peer).send(mapped);
                }
                if self.documents.dirty() {
                    let blocked: Vec<_> = self.pending.iter().filter_map(|(&wire, request)| {
                        (!self.documents.visible(request.peer)).then_some(wire)
                    }).collect();
                    for wire in blocked { self.cancel(wire, true); }
                }
            }
            "workspace/didChangeWatchedFiles" | "workspace/didRenameFiles" | "workspace/didCreateFiles" | "workspace/didDeleteFiles"
                if self.documents.scoped(params).await => {
                    self.documents.watched(params, &mut self.upstream).await;
                    self.upstream.push(message);
                }
            _ => {}
        }
    }

    fn wire(&self, peer: Id, original: &Value) -> Option<Id> {
        self.pending.iter().find_map(|(&wire, request)| {
            (request.peer == peer && &request.original == original).then_some(wire)
        })
    }

    async fn request(&mut self, peer: Id, mut message: Value) {
        let original = message["id"].take();
        if self.wire(peer, &original).is_some() || self.pending.values().filter(|r| r.peer == peer).count() >= MAX_PENDING {
            self.peer(peer).failed = true;
            return;
        }
        let snapshot = match self.documents.request(peer, &mut message["params"], &mut self.upstream).await {
            Ok(snapshot) => snapshot,
            Err(reason) => {
                self.peer(peer).send(rejected(original, reason));
                return;
            }
        };
        let wire = self.id();
        message["id"] = Value::from(wire);
        let tokens = std::array::from_fn(|index| {
            let field = message["params"].get_mut(TOKENS[index])?;
            valid_id(field).then(|| std::mem::replace(field, token(wire, index)))
        });
        self.pending.insert(wire, Request { peer, original, snapshot, tokens });
        if message["method"] == "workspace/executeCommand" {
            self.commands.push_back((peer, message));
            if self.executing.is_none() { self.next_command(); }
        } else {
            self.upstream.push(message);
        }
    }

    fn next_command(&mut self) {
        self.executing = self.commands.pop_front().map(|(peer, message)| {
            let wire = message["id"].as_u64().unwrap();
            self.upstream.push(message);
            Command { wire, peer, deadline: Instant::now() + DEADLINE, edits: HashMap::new(), reply: None }
        });
    }

    fn cancel(&mut self, wire: Id, reply: bool) {
        let request = self.pending.remove(&wire).unwrap();
        if let Some(index) = self.commands.iter().position(|(_, message)| message["id"] == wire) {
            self.commands.remove(index);
        } else {
            let active = self.executing.as_ref().filter(|command| command.wire == wire);
            if active.is_none_or(|command| command.reply.is_none()) { self.upstream.push(cancellation(wire)); }
            if let Some(command) = active && !command.edits.is_empty()
                && let Some(peer) = self.peers.iter_mut().find(|p| p.id == command.peer && p.ready)
            {
                for &id in command.edits.keys() { peer.send(cancellation(id)); }
            }
        }
        if reply { self.peer(request.peer).send(error(request.original, -32800, "Request cancelled")); }
    }

    pub(super) fn cancel_all(&mut self, peer: Id) {
        let ids: Vec<_> = self.pending.iter().filter_map(|(&wire, request)| (request.peer == peer).then_some(wire)).collect();
        for wire in ids { self.cancel(wire, false); }
        if let Some(command) = self.executing.as_mut().filter(|command| command.peer == peer) {
            self.upstream.extend(command.edits.drain().map(|(_, id)| declined(id)));
            if command.reply.is_some() { self.next_command(); }
        }
    }

    pub(super) async fn response(&mut self, mut message: Value) {
        let Some(wire) = message["id"].as_u64() else { return };
        if let Some(command) = self.executing.as_mut().filter(|command| command.wire == wire) {
            if !command.edits.is_empty() {
                command.reply = Some(message);
                return;
            }
            self.next_command();
        }
        let Some(request) = self.pending.remove(&wire) else { return };
        let peer = request.peer;
        if let Some(result) = message.get_mut("result")
            && let Err(reason) = self.documents.output(peer, request.snapshot.as_ref(), result).await
        {
            self.peer(peer).send(rejected(request.original, reason));
            return;
        }
        message["id"] = request.original;
        self.peer(peer).send(message);
    }

    pub(super) async fn private_progress(&mut self, message: &mut Value) -> bool {
        let Some(key) = message["params"]["token"].as_str().and_then(|s| s.strip_prefix("omgui:")) else { return false };
        let Some((wire, index)) = key.split_once(':') else { return false };
        let (Ok(wire), Ok(index)) = (wire.parse::<Id>(), index.parse::<usize>()) else { return false };
        if let Some(request) = self.pending.get(&wire)
            && let Some(Some(original)) = request.tokens.get(index)
        {
            let peer = request.peer;
            if let Err(reason) = self.documents.output(peer, request.snapshot.as_ref(), &mut message["params"]["value"]).await {
                let original = request.original.clone();
                self.cancel(wire, false);
                self.peer(peer).send(rejected(original, reason));
                return true;
            }
            message["params"]["token"] = original.clone();
            self.peer(peer).send(message.take());
        }
        true
    }

    pub(super) async fn apply_edit(&mut self, server_id: Value, mut message: Value) {
        if let Some(command) = &self.executing && self.pending.contains_key(&command.wire)
            && let Some(edit) = message.get_mut("params").and_then(|p| p.get_mut("edit")).filter(|e| e.is_object())
            && self.documents.output(command.peer, None, edit).await.is_ok()
        {
            let peer = command.peer;
            if !self.peer(peer).link.done.is_closed() {
                let id = self.id();
                self.executing.as_mut().unwrap().edits.insert(id, server_id);
                message["id"] = Value::from(id);
                self.peer(peer).send(message);
                return;
            }
        }
        self.upstream.push(declined(server_id));
    }

    async fn edit_response(&mut self, peer: Id, mut message: Value) {
        let Some(command) = self.executing.as_mut().filter(|command| command.peer == peer) else { return };
        let Some(server_id) = message["id"].as_u64().and_then(|id| command.edits.remove(&id)) else { return };
        if message["result"]["applied"].is_boolean() || message.get("error").is_some() {
            message["id"] = server_id;
            self.upstream.push(message);
        } else {
            self.upstream.push(declined(server_id));
        }
        if command.edits.is_empty() && let Some(reply) = command.reply.take() {
            self.response(reply).await;
        }
    }

    pub(super) fn cancel_edit(&mut self, original: &Value) {
        if let Some(command) = &self.executing && let Some((&id, _)) = command.edits.iter().find(|(_, v)| *v == original) {
            self.peer(command.peer).send(cancellation(id));
        }
    }
}
