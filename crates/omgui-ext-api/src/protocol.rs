use super::{Capability, Deserialize, Manifest, Serialize, Value};

pub const PROTOCOL: u32 = 1;
pub type RpcResult = Result<Value, String>;

wire! {
    #[derive(Copy)]
    pub enum JsonRpc { #[serde(rename = "2.0")] V2 }

    pub struct Request<M> { pub jsonrpc: JsonRpc, pub id: u64, #[serde(flatten)] pub call: M }

    pub struct Response { pub jsonrpc: JsonRpc, pub id: u64, #[serde(flatten)] pub outcome: Outcome }

    #[serde(rename_all = "camelCase")]
    pub enum Outcome { Result(Value), Error { code: i32, message: String } }
}

impl Response {
    pub fn new(id: u64, result: RpcResult) -> Self {
        let outcome = match result {
            Ok(value) => Outcome::Result(value),
            Err(message) => Outcome::Error { code: -32000, message },
        };
        Self { jsonrpc: JsonRpc::V2, id, outcome }
    }
    pub fn result(self, id: u64) -> RpcResult {
        if self.id != id { return Err("mismatched RPC response id".into()); }
        match self.outcome {
            Outcome::Result(value) => Ok(value),
            Outcome::Error { message, .. } => Err(message),
        }
    }
}

wire! {
    #[serde(tag = "method", content = "params", rename_all = "camelCase")]
    pub enum ExtensionCall {
        Initialize { protocol: u32, manifest: Box<Manifest>, grants: Vec<Capability>, settings: Value },
        Activate {},
        Deactivate {},
        #[serde(rename = "tool/call")] Tool(ToolCall),
        #[serde(rename = "command/run")] Command { name: String, args: String, text: String, session: String, origin: String },
        #[serde(rename = "session/event")] Session(SessionEvent),
        #[serde(rename = "ui/action")] Action { tile: String, action: String, payload: Value, gesture: bool },
        #[serde(rename = "settings/changed")] Settings { settings: Value },
        #[serde(rename = "host/event")] Hook { session: String, event: String, data: Value },
        #[serde(rename = "storage/changed")] Storage { path: String },
    }

    pub struct ToolCall { pub name: String, pub args: Value, pub ctx: ToolContext }
    pub struct ToolContext { pub session: String, pub caller: Option<String>, pub parent: Option<String> }
    pub struct CommandResult { pub handled: bool, pub prompt: Option<String>, pub context: Option<String> }
    pub struct SessionEvent { pub session: String, #[serde(flatten)] pub kind: EventKind }

    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum EventKind {
        Loaded, Closed, TurnStarted, TurnEnded { turn: u64, status: String },
        DecisionWaiting { decision: u64 }, DecisionAnswered,
        LaunchSettled { started: bool, by: String, #[serde(rename = "boardJoin")] board_join: Option<BoardJoin> },
        Delivered { request: String, outcome: Delivery },
        Ready, NativeWorker { attempt: String, status: Value },
    }

    #[serde(rename_all = "camelCase")]
    pub enum Delivery { Sent, Queued, Blocked, Rejected, Uncertain }
}

wire! {
    #[serde(rename_all = "camelCase")]
    pub struct Spawn {
        pub session: String,
        pub args: Value,
        pub by: String,
        pub board_join: Option<BoardJoin>,
        #[serde(default)] pub native: bool,
    }

    pub struct BoardJoin { pub root: String, pub label: String }

    pub struct Message {
        pub session: String, pub text: String, pub context: Option<String>, pub by: String,
        pub request: Option<String>, #[serde(default)] pub steer: bool,
    }

    #[serde(tag = "method", content = "params", deny_unknown_fields)]
    pub enum HostCall {
        #[serde(rename = "sessions.list")] List {},
        #[serde(rename = "sessions.read")] Read { session: String },
        #[serde(rename = "sessions.ancestors")] Ancestors { session: String },
        #[serde(rename = "sessions.access")] Access { session: String },
        #[serde(rename = "sessions.targets")] Targets { session: String, probe: Option<String> },
        #[serde(rename = "sessions.capacity")] Capacity { session: String, harness: String },
        #[serde(rename = "sessions.spawn")] Spawn(Spawn),
        #[serde(rename = "sessions.recover")] Recover { session: String },
        #[serde(rename = "sessions.send")] Send(Message),
        #[serde(rename = "sessions.interrupt")] Interrupt { session: String, #[serde(default)] close: bool },
        #[serde(rename = "sessions.notice")] Notice(Message),
        #[serde(rename = "sessions.digest")] Digest { session: String, context: String },
        #[serde(rename = "sessions.subscribe")] Subscribe { session: Option<String> },
        #[serde(rename = "storage.kv.get")] Get { key: String },
        #[serde(rename = "storage.kv.set")] Set { key: String, value: Value },
        #[serde(rename = "storage.kv.delete")] Delete { key: String },
        #[serde(rename = "storage.files.read")] FileRead { path: String },
        #[serde(rename = "storage.files.write")] FileWrite { path: String, content: String },
        #[serde(rename = "storage.files.list")] FileList { path: String },
        #[serde(rename = "storage.files.watch")] Watch { path: String },
        #[serde(rename = "ui.pushState")] PushState { tile: String, state: Value },
        #[serde(rename = "approval.request")] Approval { session: String, action: Value },
        #[serde(rename = "approval.answer")] Answer { session: String, decision: u64, answer: Value },
        #[serde(rename = "exec.request")] Exec { session: String, invocation: Value, review: String },
        #[serde(rename = "exec.cancel")] Cancel { request: String },
        #[serde(rename = "storage.mount")] Mount {},
        #[serde(rename = "storage.changed")] Changed { path: String },
        #[serde(rename = "settings.write")] SaveSettings { settings: Value },
        #[serde(rename = "sessions.context")] Context { session: String },
        #[serde(rename = "sessions.agents")] Agents { session: String, source: Option<String> },
        #[serde(rename = "sessions.policy")] Policy { session: String, access: String, paused: Vec<String> },
        #[serde(rename = "sessions.awaiting")] Awaiting { session: String, waiting: bool },
        #[serde(rename = "sessions.admit")] Admit { session: String, request: String, program: bool },
        #[serde(rename = "sessions.withdraw")] Withdraw { request: String },
        #[serde(rename = "sessions.native")] Native { session: String, operation: String, args: Value },
        #[serde(rename = "approval.card")] Card { session: String, request: String, card: Value },
        #[serde(rename = "host.id")] Unique {},
        #[serde(rename = "host.notify")] Notify { message: String },
        #[serde(rename = "log")] Log { message: String },
    }
}

impl HostCall {
    pub fn capability(&self) -> Capability {
        use {Capability::*, HostCall::*};
        match self {
            Context { .. } | Agents { .. } | List {} | Read { .. } | Ancestors { .. } | Access { .. } | Targets { .. } | Capacity { .. } | Subscribe { .. } => SessionsRead,
            Policy { .. } | Admit { program: false, .. } | Withdraw { .. } | Native { .. } | Spawn(_) | Recover { .. } => SessionsSpawn,
            Send(_) | Interrupt { .. } => SessionsSend,
            Awaiting { .. } | Notice(_) | Digest { .. } => SessionsNotice,
            Mount {} | Changed { .. } | SaveSettings { .. } | Get { .. } | Set { .. } | Delete { .. } | FileRead { .. } | FileWrite { .. } | FileList { .. } | Watch { .. } => StorageExtension,
            Card { .. } | Admit { program: true, .. } | Approval { .. } | Answer { .. } | Exec { .. } | Cancel { .. } => ExecGated,
            Unique {} | Notify { .. } | PushState { .. } | Log { .. } => Ui,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Invocation {
    pub executable: std::path::PathBuf,
    pub args: Vec<std::ffi::OsString>,
    pub raw_arg: Option<String>,
    pub cwd: std::path::PathBuf,
    pub env: Vec<(String, String)>,
    pub timeout_ms: u64,
    pub label: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ProcessResult { pub code: Option<i32>, pub stdout: String, pub stderr: String, pub fault: bool }

impl ProcessResult {
    pub fn fault(reason: String) -> Self { Self { code: None, stdout: reason, stderr: String::new(), fault: true } }
}
