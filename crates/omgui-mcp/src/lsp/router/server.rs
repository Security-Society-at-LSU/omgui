use std::collections::BTreeMap;

use omgui_util_api::error::{Errc, Result, fail};
use serde_json::{Value, json};

use super::{Id, State, closed, error, success, valid_id};

#[derive(Default)]
pub(super) struct Replay {
    registrations: BTreeMap<String, Value>,
    active: Vec<Value>,
    completed: Option<[Value; 2]>,
}

impl Replay {
    fn progress(&mut self, message: &Value) {
        let params = &message["params"];
        let index = self.active.iter().position(|old| old["params"]["token"] == params["token"]);
        match params["value"]["kind"].as_str() {
            Some("begin") => {
                self.completed = None;
                if let Some(index) = index { self.active.swap_remove(index); }
                self.active.push(message.clone());
            }
            Some("report") => if let Some(index) = index {
                for key in ["message", "percentage", "cancellable"] {
                    if let Some(value) = params["value"].get(key) {
                        self.active[index]["params"]["value"][key] = value.clone();
                    }
                }
            },
            Some("end") => if let Some(index) = index {
                let begin = self.active.swap_remove(index);
                if self.active.is_empty() { self.completed = Some([begin, message.clone()]); }
            },
            _ => {}
        }
    }

    fn registration(&mut self, method: &str, params: &Value) {
        if method == "client/registerCapability" {
            self.registrations.extend(params["registrations"].as_array().into_iter().flatten().filter_map(|item| {
                Some((item["id"].as_str()?.to_owned(), item.clone()))
            }));
        } else if let Some(items) = params["unregisterations"].as_array().or_else(|| params["unregistrations"].as_array()) {
            for id in items.iter().filter_map(|item| item["id"].as_str()) {
                self.registrations.remove(id);
            }
        }
    }
}

impl State {
    pub(super) fn ready(&mut self, id: Id) {
        let registration = if self.replay.registrations.is_empty() { None } else {
            let request = self.id();
            Some(json!({"jsonrpc":"2.0", "method":"client/registerCapability", "id":request,
                "params":{"registrations":self.replay.registrations.values().collect::<Vec<_>>()}}))
        };
        let peer = self.peers.iter_mut().find(|peer| peer.id == id).unwrap();
        peer.ready = true;
        if let Some(message) = registration { peer.send(message); }
        for message in self.replay.active.iter().chain(self.replay.completed.iter().flatten()) {
            peer.send(message.clone());
        }
        self.documents.replay(peer, None);
    }

    fn broadcast(&mut self, message: &Value) {
        for peer in &mut self.peers {
            if peer.ready { peer.send(message.clone()); }
        }
    }

    pub(super) async fn server(&mut self, mut message: Value) -> Result<()> {
        if message["jsonrpc"] != "2.0" { return fail(Errc::Protocol, "invalid LSP server frame"); }
        let Some(method) = message["method"].as_str() else {
            if !valid_id(&message["id"]) || message.get("result").is_some() == message.get("error").is_some() {
                return fail(Errc::Protocol, "invalid LSP response");
            }
            self.response(message).await;
            return Ok(());
        };
        if let Some(id) = message.get("id") {
            if !valid_id(id) { return fail(Errc::Protocol, "invalid LSP server request ID"); }
            self.server_request(message).await;
            return Ok(());
        }
        match method {
            "omp/muxServerExited" => {
                self.broadcast(&message);
                return Err(closed());
            }
            "$/cancelRequest" => self.cancel_edit(&message["params"]["id"]),
            "$/progress" => {
                if !self.private_progress(&mut message).await {
                    self.replay.progress(&message);
                    self.broadcast(&message);
                }
            }
            "textDocument/publishDiagnostics" => self.documents.publish(&mut self.peers, message).await,
            _ => self.broadcast(&message),
        }
        Ok(())
    }

    async fn server_request(&mut self, mut message: Value) {
        let id = message["id"].take();
        let method = message["method"].as_str().unwrap();
        let params = &message["params"];
        let result = match method {
            "workspace/configuration" => {
                let settings = self.settings.as_ref();
                let items = params["items"].as_array().into_iter().flatten().map(|item| {
                    let section = item["section"].as_str().unwrap_or("");
                    settings.and_then(|settings| settings.get(section)).cloned().unwrap_or(Value::Null)
                });
                Value::Array(items.collect())
            }
            "workspace/workspaceFolders" => self.folders.clone(),
            "workspace/applyEdit" => return self.apply_edit(id, message).await,
            "client/registerCapability" | "client/unregisterCapability" | "window/workDoneProgress/create"
            | "workspace/semanticTokens/refresh" | "workspace/inlayHint/refresh" | "workspace/codeLens/refresh"
            | "workspace/codeAction/refresh" | "workspace/inlineValue/refresh" | "workspace/foldingRange/refresh"
            | "workspace/diagnostic/refresh" => {
                if method.starts_with("client/") { self.replay.registration(method, params); }
                message["id"] = Value::from(self.id());
                self.broadcast(&message);
                Value::Null
            }
            "window/showMessageRequest" => Value::Null,
            "window/showDocument" => json!({"success":false}),
            _ => {
                self.upstream.push(error(id, -32601, "Unsupported LSP server request"));
                return;
            }
        };
        self.upstream.push(success(id, result));
    }
}
