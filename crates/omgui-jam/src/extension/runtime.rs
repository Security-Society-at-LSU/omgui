use std::{cell::RefCell, collections::BTreeMap, path::PathBuf};
use omgui_ext_api::{Delivery, Host, HostCall, Message, RpcResult};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use crate::{board::{Boards, Event}, run::RunStore, settings::JamSettings};
use super::{State, exec, pings, runner::{self, Key}};

pub(super) struct Services {
    pub boards: Boards,
    pub run_store: RunStore,
    pub settings: JamSettings,
    pub global: PathBuf,
    pub home: PathBuf,
    events: broadcast::Receiver<Event>,
    board_changes: watch::Receiver<u64>,
    run_changes: watch::Receiver<u64>,
}

impl Services {
    pub fn open(host: &mut dyn Host, settings: JamSettings) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Mount { root: PathBuf, global: PathBuf, home: Option<PathBuf> }
        let mount: Mount = serde_json::from_value(host.call(HostCall::Mount {})?).map_err(|e| e.to_string())?;
        let boards = Boards::open(mount.root.join("boards")).map_err(|e| e.to_string())?;
        let run_store = RunStore::open(mount.root.join("runs")).map_err(|e| e.to_string())?;
        Ok(Self { events: boards.subscribe(), board_changes: boards.changes(), run_changes: run_store.changes(),
            boards, run_store, settings, global: mount.global, home: mount.home.unwrap_or_default() })
    }
}

pub(super) struct Runtime<'a> {
    pub host: RefCell<&'a mut dyn Host>,
    pub services: &'a mut Services,
    pub state: &'a mut State,
    pub closing: Vec<String>,
}

impl Runtime<'_> {
    pub fn call(&self, call: HostCall) -> RpcResult { self.host.borrow_mut().call(call) }
    pub fn ancestors(&self, session: &str) -> Result<Vec<String>, String> {
        serde_json::from_value(self.call(HostCall::Ancestors { session: session.into() })?).map_err(|e| e.to_string())
    }
    pub fn board(&self, root: &str) -> Result<std::sync::Arc<crate::board::Board>, String> {
        self.services.boards.load(root).map_err(|error| error.to_string())
    }
    pub fn context(&self, session: &str) -> RpcResult { self.call(HostCall::Context { session: session.into() }) }
    pub fn unique(&self) -> Result<String, String> {
        serde_json::from_value(self.call(HostCall::Unique {})?).map_err(|e| e.to_string())
    }
    pub fn notify(&self, text: impl Into<String>) { let _ = self.call(HostCall::Notify { message: text.into() }); }
    pub fn report<T, E: std::fmt::Display>(&self, title: &str, result: Result<T, E>) -> Option<T> {
        match result { Ok(value) => Some(value), Err(error) => { self.notify(format!("{title}: {error}")); None } }
    }
    pub fn close_sessions(&mut self) {
        for session in std::mem::take(&mut self.closing) {
            self.report("Jam host request", self.call(HostCall::Interrupt { session, close: true }));
        }
    }
    pub fn notice(&self, session: &str, text: String, context: Option<String>, request: Option<&str>, steer: bool) -> bool {
        let message = Message { session: session.into(), text, context, by: "jam".into(), request: request.map(str::to_owned), steer };
        self.call(HostCall::Notice(message)).ok().and_then(|v| serde_json::from_value(v).ok())
            .is_some_and(|delivery| matches!(delivery, Delivery::Sent | Delivery::Queued | Delivery::Uncertain))
    }
    pub fn flush(&mut self) {
        loop {
            match self.services.events.try_recv() {
                Ok(event) => pings::event(self, event),
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
        for (path, changes) in [("boards", &mut self.services.board_changes), ("runs", &mut self.services.run_changes)] {
            if changes.has_changed().unwrap_or(false) {
                changes.borrow_and_update();
                let _ = self.host.borrow_mut().call(HostCall::Changed { path: path.into() });
            }
        }
    }
    pub fn queue(&mut self, key: &Key, path: String, program: bool) {
        let request = serde_json::to_string(&(key, &path)).expect("jam launch identifiers are strings");
        if self.report("Queue Jam launch", self.call(HostCall::Admit { session: key.0.clone(), request: request.clone(), program })).is_some() {
            self.state.admission.0.insert(request, (key.clone(), path));
        }
    }
    pub fn withdraw(&mut self, key: &Key, path: Option<&str>) {
        self.state.admission.0.retain(|request,(queued, node)| {
            if key != queued || path.is_some_and(|p| p != node) { return true; }
            let _ = self.host.borrow_mut().call(HostCall::Withdraw { request: request.clone() });
            false
        });
    }
}

#[derive(Default)]
pub(super) struct Queue(BTreeMap<String, (Key, String)>);
impl Queue {
    pub fn queued(&self, root: &str, id: &str, path: &str) -> bool {
        self.0.values().any(|((r,i),p)| r == root && i == id && p == path)
    }
}

pub(super) enum Attempt { Launched, Done, Retry }
pub(super) fn admit(app: &mut Runtime, data: Value) -> RpcResult {
    let request = data["request"].as_str().ok_or("missing request")?;
    let Some((key, mut path)) = app.state.admission.0.remove(request) else { return Ok(Value::Null); };
    let room = data["room"] == true;
    let attempt = if data["program"] == true { exec::launch_queued(app, &key, &mut path, room) }
        else { runner::launch_queued(app, &key, &path, room) };
    let result = match attempt {
        Attempt::Retry => { app.state.admission.0.insert(request.into(), (key, path)); "retry" }
        Attempt::Launched => "launched",
        Attempt::Done => "done",
    };
    app.close_sessions();
    Ok(json!(result))
}
