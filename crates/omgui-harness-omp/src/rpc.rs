use omgui_rpc::rpc::{self, Framing, Inbound, Result, RpcError, STARTUP_TIMEOUT, StdioRpc};
use omgui_harness_api::{AudioEvent, BtwRecord, CacheWarming, InterruptMode, QueueKind, QueueMode};
use omgui_harness_api::{NativeWorkerConfig, NativeWorkerStatus, unsupported};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use omgui_base_api::delegation::AccessLevel;
use omgui_tools_api::{CallCtx, OutputBlock, ToolOutput, ToolSpec};
use omgui_harness_api::{GoalInfo, GoalOp};
use omgui_util_api::LockExt;
use omgui_workload::{Owner, track_tokio};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};

mod subagents;
pub(super) use subagents::{AgentRunUpdate, task_run_results};

pub(super) fn token_usage(usage: &Value, total: Option<i64>, cost: Option<f64>) -> Vec<(&'static str, omgui_core_api::Value)> {
    use omgui_core_api::attr;
    let counts = [
        (attr::TOTAL_TOKENS, total),
        (attr::INPUT_TOKENS, usage["input"].as_i64()),
        (attr::OUTPUT_TOKENS, usage["output"].as_i64()),
        (attr::CACHE_READ_TOKENS, usage["cacheRead"].as_i64()),
        (attr::CACHE_WRITE_TOKENS, usage["cacheWrite"].as_i64()),
    ];
    let mut attrs: Vec<_> = counts.into_iter().filter_map(|(name, count)| Some((name, count?.into()))).collect();
    attrs.extend(cost.or_else(|| usage["cost"]["total"].as_f64()).map(|cost| (attr::COST, cost.into())));
    attrs
}

const MIN_PROTOCOL: u32 = 1;
const MAX_PROTOCOL: u32 = 2;
const EVENT_CAPACITY: usize = 1024;
const AUDIO_CAPACITY: usize = 256;
const DEFAULT_REASSEMBLY_LIMIT: u64 = 64 * 1024 * 1024;
const PROMPT_ID_PREFIX: &str = "prompt-";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename = "image", rename_all = "camelCase")]
pub struct ImageContent {
    pub data: String,
    pub mime_type: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Command {
    Prompt {
        message: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageContent>,
        #[serde(skip_serializing_if = "Option::is_none")]
        streaming_behavior: Option<&'static str>,
    },
    Steer { message: String },
    RemoveQueuedMessage { message: String, queue: QueueKind },
    PromoteQueuedMessage { message: String },
    Abort,
    NewSession,
    AbortAndRestoreQueue,
    NegotiateProtocol { protocol_version: u32 },
    GetState,
    GetEntries,
    GetSubagents,
    GetSubagentMessages { subagent_id: String, from_byte: u64 },
    SteerSubagent { subagent_id: String, message: String },
    SetAskDialog { enabled: bool },
    SetHostTools { tools: Vec<Value> },
    SetSubagentSubscription { level: &'static str },
    SetEventFilter { events: Option<Vec<String>>, message_updates: &'static str },
    SetModel {
        provider: String,
        model_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
    GetAvailableModels,
    SetThinkingLevel { level: String },
    SetSessionName { name: String },
    ClearContext,
    CancelSubagent { subagent_id: String },
    SetFastMode { enabled: bool },
    SetSlowMode { enabled: bool },
    SetAutoCompaction { enabled: bool },
    SetAutoRetry { enabled: bool },
    SetCacheWarming { mode: CacheWarming },
    SetSteeringMode { mode: QueueMode },
    SetFollowUpMode { mode: QueueMode },
    SetInterruptMode { mode: InterruptMode },
    Bash {
        command: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        exclude_from_context: Option<bool>,
    },
    AbortBash,
    Compact {
        #[serde(skip_serializing_if = "Option::is_none")]
        custom_instructions: Option<String>,
    },
    Fork {
        #[serde(skip_serializing_if = "Option::is_none")]
        entry_id: Option<String>,
    },
    GetLoginProviders,
    Login { provider_id: String },
    GetLogoutAccounts { provider_id: String },
    Logout { provider_id: String, credential_id: i64 },
    NavigateTree { entry_id: String },
    GetTree,
    GetSessionStats,
    Goal { #[serde(flatten)] op: GoalOp },
    Handoff { #[serde(skip_serializing_if = "Option::is_none")] custom_instructions: Option<String> },
    ExportHtml { #[serde(skip_serializing_if = "Option::is_none")] output_path: Option<String> },
    LiveStart {
        #[serde(skip_serializing_if = "Option::is_none")]
        voice: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    LiveConnect {
        sdp_offer: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        voice: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    LiveStop,
    LiveMute {
        #[serde(skip_serializing_if = "Option::is_none")]
        muted: Option<bool>,
    },
    GetModelPicker {
        #[serde(skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    DictationStart { capture_id: String },
    DictationStop,
    Btw {
        question: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        record_id: Option<String>,
    },
    BtwCancel {
        #[serde(skip_serializing_if = "Option::is_none")]
        record_id: Option<String>,
    },
    GetBtwHistory,
    PredictWord { text: String, cursor: u32 },
    PredictWordFeedback { text: String, cursor: u32, suggestion: String, accepted: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MessageQueues<T> {
    pub steering: Vec<T>,
    pub follow_up: Vec<T>,
}

pub type QueuedMessages = MessageQueues<String>;
pub type RestoredQueue = MessageQueues<RestoredMessage>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct RemoveQueuedResult {
    pub removed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct PromoteQueuedResult {
    pub promoted: bool,
}

#[derive(Deserialize)]
pub struct BtwResult {
    pub record: BtwRecord,
}

pub use CancellationResult as BtwCancelResult;

#[derive(Deserialize)]
pub struct BtwHistory {
    #[serde(default)]
    pub records: Vec<BtwRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ready {
    pub protocol_version: Option<u32>,
    pub supported_protocol_versions: Option<Vec<u32>>,
    pub supports_bash_exclude_from_context: Option<bool>,
}

impl Ready {
    pub fn offered_versions(&self) -> Vec<u32> {
        match &self.supported_protocol_versions {
            Some(versions) if !versions.is_empty() => versions.clone(),
            _ => vec![self.protocol_version.unwrap_or(1)],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptAck {
    pub agent_invoked: Option<bool>,
}

pub(super) fn prompt_response(frame: &Value) -> Option<(&str, Result<PromptAck>)> {
    let id = frame["id"].as_str().filter(|id| id.starts_with(PROMPT_ID_PREFIX))?;
    (frame["type"] == "response").then(|| (id, rpc::v1_result(frame).and_then(rpc::decode)))
}

#[derive(Default, Deserialize)]
pub struct RestoredMessage {
    pub text: String,
}

pub type ModelInfo = omgui_account_api::rpc::ModelInfo<Map<String, Value>>;

#[derive(Deserialize)]
pub(crate) struct Models {
    #[serde(default)]
    pub models: Vec<ModelInfo>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionResult {
    pub summary: String,
    pub tokens_before: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    pub model: Option<ModelInfo>,
    #[serde(default)]
    pub is_streaming: bool,
    pub is_settled: Option<bool>,
    pub session_file: Option<String>,
    #[serde(default)]
    pub session_id: String,
    pub queued_messages: Option<QueuedMessages>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SessionState {
    pub(super) fn configured_effort(&self) -> Option<&str> {
        self.extra.get("configuredThinkingLevel").or_else(|| self.extra.get("thinkingLevel"))
            .and_then(Value::as_str)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct CancellationResult {
    pub cancelled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcModelPickerRow {
    pub provider: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub thinking: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RpcModelPickerResult {
    pub rows: Vec<RpcModelPickerRow>,
    pub total: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct WordPrediction {
    pub suffix: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BashResult {
    pub output: String,
    pub exit_code: Option<i32>,
    pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum AssistantEvent {
    TextStart { content_index: u32 },
    TextDelta { content_index: u32, delta: String },
    TextEnd { content_index: u32, content: String },
    ThinkingStart { content_index: u32 },
    ThinkingDelta { content_index: u32, delta: String },
    ThinkingEnd { content_index: u32, content: String, block: Option<Value>, partial: Option<Value> },
    ToolcallStart { content_index: u32, block: Option<Value>, partial: Option<Value> },
    ToolcallDelta { content_index: u32, delta: String },
    ToolcallEnd { content_index: u32, tool_call: Value },
    Done,
    Error,
    #[serde(other)]
    Other,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptStatus {
    Completed,
    Aborted,
    Error,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptError {
    pub message: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    #[serde(default)]
    pub retryable: bool,
    pub code: Option<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubagentStatus {
    Started,
    Completed,
    Failed,
    Aborted,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentLifecycle {
    pub id: String,
    pub agent: String,
    pub description: Option<String>,
    pub status: SubagentStatus,
    pub session_file: Option<String>,
    pub index: Option<i64>,
    pub parent_tool_call_id: Option<String>,
    agent_source: Option<String>,
    detached: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentProgress {
    pub index: Option<i64>,
    pub parent_tool_call_id: Option<String>,
    #[serde(default)]
    pub progress: Value,
    pub session_file: Option<String>,
    pub(super) agent: Option<String>,
    agent_source: Option<String>,
    task: Option<String>,
    assignment: Option<String>,
    detached: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Event {
    AgentStart,
    TurnStart,
    MessageStart { #[serde(default)] message: Value, message_id: Option<String> },
    MessageUpdate {
        #[serde(rename = "message", default, deserialize_with = "role")]
        role: String,
        #[serde(rename = "assistantMessageEvent")]
        event: AssistantEvent,
        message_id: Option<String>,
    },
    MessageEnd { #[serde(default)] message: Value, message_id: Option<String> },
    ToolExecutionStart { tool_call_id: String, tool_name: String, args: Option<Value>, intent: Option<String> },
    ToolExecutionUpdate { tool_call_id: String, args: Option<Value>, partial_result: Option<Value> },
    ToolStreamUpdate { tool_call_id: String, update: Option<Value> },
    ToolExecutionEnd { tool_call_id: String, result: Option<Value>, #[serde(default)] is_error: bool },
    AutoCompactionStart { reason: String, action: String },
    ManualCompactionStart { mode: Option<String> },
    #[serde(rename = "auto_compaction_end", alias = "manual_compaction_end")]
    CompactionEnd { result: Option<CompactionResult>, #[serde(default)] aborted: bool, #[serde(default)] skipped: bool, error_message: Option<String> },
    AutoRetryStart { attempt: u32, max_attempts: u32, delay_ms: u64, #[serde(default)] error_message: String },
    AutoRetryEnd { #[serde(default)] success: bool, attempt: u32, final_error: Option<String> },
    RetryFallbackApplied { from: String, to: String, role: String, reason: Option<String> },
    RetryFallbackSucceeded { model: String, role: String },
    TtsrTriggered { #[serde(default)] rules: Vec<Value> },
    IrcMessage { #[serde(default)] message: Value },
    ExtensionError { extension_path: String, event: String, error: String },
    ConfigWarningsChanged,
    ThinkingLevelChanged { thinking_level: Option<String> },
    TodoReminder,
    TodoAutoClear,
    Notice { #[serde(default)] level: String, #[serde(default)] message: String, source: Option<String> },
    PromptResult { id: Option<String>, #[serde(default)] agent_invoked: bool, status: PromptStatus, error: Option<PromptError> },
    SessionSettled,
    #[serde(deserialize_with = "payload")]
    SubagentLifecycle(SubagentLifecycle),
    #[serde(deserialize_with = "payload")]
    SubagentProgress(SubagentProgress),
    ConfigUpdate { model: Option<ModelInfo>, thinking_level: Option<String> },
    SessionInfoUpdate { title: Option<String>, #[serde(default)] session_id: String },
    AdvisorCostChanged,
    GoalUpdated { goal: Option<GoalInfo> },
    QueueUpdate { #[serde(default)] steering: Vec<String>, #[serde(default)] follow_up: Vec<String> },
    DictationState { capture_id: String, state: String },
    DictationTranscript { capture_id: String, text: String },
    DictationEnd { capture_id: String, text: String, error: Option<String> },
    BtwRecord { record: BtwRecord },
    BtwDelta { record_id: String, delta: String },
    #[serde(skip)]
    Unknown(Value),
}

fn role<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    struct Message {
        #[serde(default)]
        role: String,
    }
    Message::deserialize(d).map(|m| m.role)
}

fn payload<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    #[derive(Deserialize)]
    struct Payload<T> {
        payload: T,
    }
    Payload::deserialize(d).map(|p| p.payload)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AskQuestion {
    pub id: String,
    pub question: String,
    pub header: Option<String>,
    #[serde(default)]
    pub options: Vec<AskOption>,
    #[serde(default)]
    pub multi: bool,
    pub recommended: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AskOption {
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SelectOptionDetail {
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "method", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiRequest {
    Select { id: String, title: String, options: Vec<String>, #[serde(default)] option_details: Vec<SelectOptionDetail>, initial_index: Option<usize>, selection_marker: Option<String>, #[serde(default)] checked_indices: Vec<usize>, markable_count: Option<usize>, timeout: Option<u64> },
    Confirm { id: String, title: String, #[serde(default)] message: String, timeout: Option<u64> },
    Input { id: String, title: String, placeholder: Option<String>, timeout: Option<u64>, #[serde(default)] secret: bool },
    Editor { id: String, title: String, prefill: Option<String> },
    Ask { id: String, questions: Vec<AskQuestion>, timeout: Option<u64> },
    Form { id: String, html: String, timeout: Option<u64> },
    Cancel { id: String, target_id: String },
    Notify { id: String, message: String, notify_type: Option<String> },
    SetStatus { id: String, status_key: String, status_text: Option<String> },
    SetWidget { id: String, widget_key: String, widget_lines: Option<Vec<String>>, widget_placement: Option<String> },
    SetTitle { id: String, title: String },
    #[serde(rename = "set_editor_text")]
    SetEditorText { id: String, text: String },
    #[serde(rename = "open_url")]
    OpenUrl { id: String, url: String, launch_url: Option<String>, instructions: Option<String> },
}

impl UiRequest {
    pub fn id(&self) -> &str {
        use UiRequest::*;
        match self {
            Select { id, .. } | Confirm { id, .. } | Input { id, .. } | Editor { id, .. } | Ask { id, .. } | Form { id, .. } | Cancel { id, .. } | Notify { id, .. } | SetStatus { id, .. } | SetWidget { id, .. } | SetTitle { id, .. } | SetEditorText { id, .. } | OpenUrl { id, .. } => id,
        }
    }

    pub fn is_dialog(&self) -> bool {
        matches!(self, UiRequest::Select { .. } | UiRequest::Confirm { .. } | UiRequest::Input { .. } | UiRequest::Editor { .. } | UiRequest::Ask { .. } | UiRequest::Form { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskAnswer {
    pub id: String,
    pub selected_options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_input: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiResponse {
    Value { id: String, value: String },
    Confirmed { id: String, confirmed: bool },
    Cancelled { id: String },
    TimedOut { id: String },
    Answers { id: String, answers: Vec<AskAnswer> },
    Data { id: String, data: serde_json::Map<String, Value> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Event(Event),
    Ui(UiRequest),
    Audio(Option<AudioEvent>),
    Exited { status: Option<ExitStatus>, stderr: String },
}

impl Incoming {
    pub fn from_json(frame: Value) -> Self {
        if frame["type"] == "extension_ui_request" {
            return UiRequest::deserialize(&frame).map_or_else(|_| Incoming::Event(Event::Unknown(frame)), Incoming::Ui);
        }
        if frame["type"].as_str().is_some_and(|kind| kind.starts_with("live_")) {
            return Incoming::Audio(AudioEvent::deserialize(frame).ok());
        }
        Incoming::Event(Event::deserialize(&frame).unwrap_or(Event::Unknown(frame)))
    }
}

pub type Events = mpsc::Receiver<Incoming>;

pub use crate::platform::SpawnOptions;
use crate::platform::Launcher;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostTool<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
    load_mode: &'static str,
}

impl<'a> From<&'a ToolSpec> for HostTool<'a> {
    fn from(tool: &'a ToolSpec) -> Self {
        Self { name: &tool.name, description: &tool.description, parameters: &tool.input_schema, load_mode: "essential" }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkerRequest {
    #[serde(rename = "type")]
    pub command: &'static str,
    pub attempt_id: String,
    #[serde(flatten)]
    pub start: Option<StartWorker>,
}

#[derive(Serialize)]
pub(crate) struct StartWorker {
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    access: &'static str,
    #[serde(serialize_with = "serialize_tools")]
    pub tools: Vec<ToolSpec>,
}

fn serialize_tools<S: serde::Serializer>(tools: &[ToolSpec], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(tools.iter().map(HostTool::from))
}

fn resume_stderr(events: &mpsc::Sender<Incoming>) -> impl FnMut(&[u8]) -> bool + Send + 'static {
    let mut notify = Some(events.downgrade());
    move |line| {
        if notify.is_none() { return false; }
        let line = line.trim_ascii();
        let line = line.strip_prefix(b"\x1b[33m").unwrap_or(line);
        let Some(rest) = line.strip_prefix(b"Previous session ended while ") else { return true };
        let count = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if count == 0 || !(rest[count..].starts_with(b" tool call remained pending: ")
            || rest[count..].starts_with(b" tool calls remained pending: ")) { return true; }
        if let Some(events) = notify.take().and_then(|events| events.upgrade()) {
            let notice = Incoming::Event(Event::Notice {
                level: "warning".into(), source: Some("recovery".into()),
                message: "OMP reported pending tool calls from the previous session. They may have run without recording results. OMGUI did not resubmit them. Check the transcript and any changes before retrying.".into(),
            });
            if let Err(mpsc::error::TrySendError::Full(notice)) = events.try_send(notice) {
                tokio::spawn(async move { let _ = events.send(notice).await; });
            }
        }
        false
    }
}

struct OmpInbound {
    audio: broadcast::Sender<AudioEvent>,
    events: mpsc::Sender<Incoming>,
    ready: Mutex<Option<oneshot::Sender<Ready>>>,
    tools: Vec<ToolSpec>,
    ctx: CallCtx,
    resume_hold: Option<Arc<AtomicBool>>,
    launcher_exited: Mutex<Option<oneshot::Sender<()>>>,
}

#[async_trait]
impl Inbound for OmpInbound {
    fn reject_request(&self, method: &str) -> Option<RpcError> {
        (method == "host_tool_call" && self.resume_hold.as_ref().is_some_and(|hold| hold.load(Ordering::Acquire)))
            .then(|| RpcError::Protocol("OMGUI will not run a host tool while reopening a session. Check the prior result before starting new work.".into()))
    }

    async fn on_request(&self, method: &str, mut params: Value) -> Result<Value> {
        if method != "host_tool_call" {
            return Err(RpcError::Protocol("this host serves no URI schemes".to_owned()));
        }
        if params.get("jamAttemptId").is_some() {
            return Err(RpcError::Protocol("jam worker calls are only accepted on the private launcher channel".into()));
        }
        let args = params.as_object_mut().and_then(|obj| obj.remove("arguments")).unwrap_or_else(|| json!({}));
        let name = params["toolName"].as_str().unwrap_or_default();
        let output = omgui_tools::call(&self.tools, self.ctx.clone(), name, args).await
            .unwrap_or_else(|e| ToolOutput::error(e.message));
        Ok(host_tool_result(&params["id"], output))
    }

    async fn on_notification(&self, method: &str, params: Value) {
        let incoming = match method {
            "ready" => {
                if let Some(tx) = self.ready.locked().take() {
                    let _ = tx.send(Ready::deserialize(params).unwrap_or_default());
                }
                return;
            }
            "response" => Incoming::Event(Event::Unknown(params)),
            _ => Incoming::from_json(params),
        };
        if let Incoming::Audio(event) = incoming {
            if let Some(event) = event { let _ = self.audio.send(event); }
            return;
        }
        let _ = self.events.send(incoming).await;
    }

    async fn on_closed(&self, status: Option<ExitStatus>, stderr: &str) {
        if let Some(exited) = self.launcher_exited.locked().take() {
            let _ = exited.send(());
        }
        let _ = self.audio.send(AudioEvent::Closed);
        let _ = self.events.send(Incoming::Exited { status, stderr: stderr.to_owned() }).await;
    }
}

pub(crate) fn host_tool_result(id: &Value, output: ToolOutput) -> Value {
    let content: Vec<Value> = output.blocks.into_iter().map(|block| match block {
        OutputBlock::Text(text) => json!({"type": "text", "text": text}),
        OutputBlock::Image { mime, data } => json!(ImageContent { data: STANDARD.encode(data), mime_type: mime }),
    }).collect();
    let mut frame = json!({"type": "host_tool_result", "id": id, "result": {}});
    frame["result"]["content"] = Value::Array(content);
    if output.is_error {
        frame["isError"] = Value::Bool(true);
    }
    frame
}

pub struct RpcClient {
    rpc: StdioRpc,
    ready: Ready,
    audio: broadcast::Sender<AudioEvent>,
    resume_hold: Option<Arc<AtomicBool>>,
    launcher: Option<Launcher>,
}

pub struct StartFailure {
    pub stage: &'static str,
    pub error: RpcError,
}

impl RpcClient {
    pub async fn spawn(opts: SpawnOptions) -> Result<(Arc<Self>, Events)> {
        Self::start(opts).await.map_err(|failure| failure.error)
    }

    pub async fn start(opts: SpawnOptions) -> Result<(Arc<Self>, Events), StartFailure> {
        let fail = |stage, error| StartFailure { stage, error };
        let (events, rx) = mpsc::channel(EVENT_CAPACITY);
        let (ready_tx, ready_rx) = oneshot::channel();
        let audio = broadcast::Sender::new(AUDIO_CAPACITY);
        let (command, launcher_exited, private) = opts.command();
        let resume_hold = (!opts.host_tools.is_empty() && opts.args.iter().any(|arg| arg == "--resume"))
            .then(|| Arc::new(AtomicBool::new(true)));
        let keep_stderr = resume_stderr(&events);
        let owner = if opts.ctx.session_id.is_empty() { Owner::Job("OMP RPC".into()) } else { Owner::Session(opts.ctx.session_id.clone()) };
        let inbound = OmpInbound {
            audio: audio.clone(), events, ready: Mutex::new(Some(ready_tx)), tools: opts.host_tools, ctx: opts.ctx,
            resume_hold: resume_hold.clone(),
            launcher_exited: Mutex::new(launcher_exited),
        };
        let command = track_tokio(command, owner).map_err(|error| fail("spawn", RpcError::Io(error)))?;
        let (rpc, _) = StdioRpc::spawn_filtered(command, OmpFrames::default(), |_| Arc::new(inbound), keep_stderr)
            .map_err(|error| fail("spawn", error))?;
        let ready = tokio::select! {
            biased;
            Ok(ready) = ready_rx => ready,
            error = rpc.closed() => return Err(fail("ready", error)),
            () = tokio::time::sleep(opts.ready_timeout) => {
                rpc.kill();
                return Err(fail("ready", RpcError::StartTimeout(opts.ready_timeout)));
            }
        };
        let offered = ready.offered_versions();
        let Some(chosen) = offered.iter().copied().filter(|v| (MIN_PROTOCOL..=MAX_PROTOCOL).contains(v)).max() else {
            rpc.kill();
            return Err(fail("negotiate", RpcError::Version { offered, min: MIN_PROTOCOL, max: MAX_PROTOCOL }));
        };
        let launcher = private.await;
        let client = Arc::new(Self { rpc, ready, audio, resume_hold, launcher });
        if chosen >= 2 && opts.negotiate {
            let request = client.request::<Value>(Command::NegotiateProtocol { protocol_version: chosen });
            tokio::time::timeout(STARTUP_TIMEOUT, request).await
                .unwrap_or(Err(RpcError::StartTimeout(STARTUP_TIMEOUT)))
                .map_err(|error| fail("negotiate", error))?;
        }
        Ok((client, rx))
    }

    pub fn audio_events(&self) -> broadcast::Receiver<AudioEvent> {
        self.audio.subscribe()
    }

    pub fn ready(&self) -> &Ready {
        &self.ready
    }

    pub(super) fn native_worker_access(&self) -> &'static [AccessLevel] {
        if !self.has_exited() && self.launcher.as_ref().is_some_and(Launcher::is_open) {
            return &[AccessLevel::ReadOnly];
        }
        &[]
    }

    fn launcher(&self) -> omgui_util_api::error::Result<&Launcher> {
        self.launcher.as_ref().filter(|launcher| launcher.is_open()).ok_or_else(|| unsupported(super::HARNESS, "native jam workers"))
    }

    pub(super) async fn start_native_worker(&self, config: NativeWorkerConfig, tools: Vec<ToolSpec>) -> omgui_util_api::error::Result<NativeWorkerStatus> {
        if !self.native_worker_access().contains(&config.access) {
            return Err(unsupported(super::HARNESS, "native jam workers at this access level"));
        }
        let NativeWorkerConfig { attempt_id, prompt, model, effort, .. } = config;
        let start = StartWorker { prompt, model, effort, access: "read-only", tools };
        self.launcher()?.request(WorkerRequest { command: "start_jam_worker", attempt_id, start: Some(start) }).await
    }

    pub(super) async fn native_worker_status(&self, attempt_id: &str) -> omgui_util_api::error::Result<NativeWorkerStatus> {
        self.launcher()?.request(WorkerRequest { command: "get_jam_worker", attempt_id: attempt_id.into(), start: None }).await
    }

    pub(super) async fn cancel_native_worker(&self, attempt_id: &str) -> omgui_util_api::error::Result<NativeWorkerStatus> {
        self.launcher()?.request(WorkerRequest { command: "cancel_jam_worker", attempt_id: attempt_id.into(), start: None }).await
    }

    pub fn has_exited(&self) -> bool {
        self.rpc.has_exited()
    }

    pub(super) fn disconnect_reason(&self) -> Option<String> { self.rpc.disconnect_reason() }

    pub fn reserve_id(&self) -> String {
        format!("c{}", self.rpc.next_id())
    }

    pub(super) fn reserve_prompt_id(&self) -> String {
        format!("{PROMPT_ID_PREFIX}{}", self.rpc.next_id())
    }

    fn frame(&self, command: Command) -> Result<Value> {
        let frame = serde_json::to_value(&command)?;
        if let Some(hold) = &self.resume_hold
            && matches!(command, Command::Prompt { .. } | Command::Steer { .. } | Command::LiveStart { .. }
                | Command::LiveConnect { .. } | Command::Goal { op: GoalOp::Create { .. } | GoalOp::Resume })
        {
            hold.store(false, Ordering::Release);
        }
        Ok(frame)
    }

    pub(super) fn send_prompt_as(&self, id: &str, message: String, images: Vec<ImageContent>, streaming_behavior: Option<&'static str>) -> Result<()> {
        let mut frame = self.frame(Command::Prompt { message, images, streaming_behavior })?;
        frame["id"] = id.into();
        self.rpc.send(&frame)
    }

    pub async fn request_as<T: DeserializeOwned>(&self, id: String, command: Command) -> Result<T> {
        rpc::decode(self.begin_request_as(id, command)?.await?)
    }

    pub(super) fn begin_request_as(&self, id: String, command: Command) -> Result<impl Future<Output = Result<Value>> + use<>> {
        let frame = self.frame(command)?;
        let method = frame["type"].as_str().unwrap_or_default().to_owned();
        self.rpc.begin_request_as(Value::String(id), &method, frame)
    }

    pub async fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        self.request_as(self.reserve_id(), command).await
    }

    pub fn send(&self, command: Command) -> Result<()> {
        self.rpc.send(&self.frame(command)?)
    }

    pub fn respond_ui(&self, response: &UiResponse) -> Result<()> {
        let (id, key, value) = match response {
            UiResponse::Value { id, value } => (id, "value", json!(value)),
            UiResponse::Confirmed { id, confirmed } => (id, "confirmed", json!(confirmed)),
            UiResponse::Cancelled { id } | UiResponse::TimedOut { id } => (id, "cancelled", json!(true)),
            UiResponse::Answers { id, answers } => (id, "answers", json!(answers)),
            UiResponse::Data { id, data } => (id, "data", json!(data)),
        };
        let mut frame = json!({"type": "extension_ui_response", "id": id});
        frame[key] = value;
        if matches!(response, UiResponse::TimedOut { .. }) { frame["timedOut"] = json!(true); }
        self.rpc.send(&frame)
    }

    pub fn kill(&self) {
        if let Some(launcher) = &self.launcher { launcher.close(); }
        self.rpc.kill();
    }

    pub async fn shutdown(&self, grace: Duration) -> Option<ExitStatus> {
        if let Some(launcher) = &self.launcher { launcher.close(); }
        self.rpc.shutdown(grace).await
    }
}

pub struct OmpFrames(Mutex<Chunks>);

struct Chunks {
    max_bytes: u64,
    open: Option<(Chunk, Vec<u8>)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Chunk {
    chunk_id: String,
    index: u32,
    count: u32,
    byte_length: u64,
    data: String,
}

impl Default for OmpFrames {
    fn default() -> Self {
        Self(Mutex::new(Chunks { max_bytes: DEFAULT_REASSEMBLY_LIMIT, open: None }))
    }
}

impl Chunks {
    fn push(&mut self, msg: Value) -> Result<Option<Value>, String> {
        let open = self.open.take();
        let mut chunk = Chunk::deserialize(msg).map_err(|e| e.to_string())?;
        let mut bytes = match open {
            Some((last, bytes)) if last.chunk_id == chunk.chunk_id && last.index + 1 == chunk.index
                && last.count == chunk.count && last.byte_length == chunk.byte_length => bytes,
            None if chunk.index == 0 && chunk.count > 0 => {
                let capacity = usize::try_from(chunk.byte_length).ok().filter(|_| chunk.byte_length <= self.max_bytes)
                    .ok_or_else(|| format!("chunk sequence declares {} bytes, over the limit", chunk.byte_length))?;
                Vec::with_capacity(capacity)
            }
            _ => return Err(format!("chunk {} of `{}` arrived out of order", chunk.index, chunk.chunk_id)),
        };
        STANDARD.decode_vec(std::mem::take(&mut chunk.data).as_bytes(), &mut bytes).map_err(|_| "chunk data isn't valid base64".to_owned())?;
        let (got, last) = (bytes.len() as u64, chunk.index + 1 == chunk.count);
        if got > chunk.byte_length || (last && got != chunk.byte_length) {
            return Err(format!("chunk sequence `{}` decoded to {got} bytes, declared {}", chunk.chunk_id, chunk.byte_length));
        }
        if last {
            return serde_json::from_slice(&bytes).map(Some).map_err(|e| e.to_string());
        }
        self.open = Some((chunk, bytes));
        Ok(None)
    }
}

impl Framing for OmpFrames {
    fn request(&self, id: &Value, method: &str, params: Value) -> Value {
        rpc::v1_command(id, method, params)
    }

    fn response(&self, id: Value, method: &str, result: Result<Value>) -> Value {
        result.unwrap_or_else(|err| match method {
            "host_uri_request" => json!({"type": "host_uri_result", "id": id, "isError": true, "error": err.to_string()}),
            _ => host_tool_result(&id, ToolOutput::error(err.to_string())),
        })
    }

    fn classify(&self, mut msg: Value, is_pending: &dyn Fn(&str) -> bool) -> Option<rpc::Incoming> {
        let mut chunks = self.0.locked();
        if msg["type"] == "rpc_chunk" {
            msg = chunks.push(msg).inspect_err(|err| tracing::warn!(%err, "dropped an invalid chunk sequence")).ok()??;
            if msg["type"] == "rpc_chunk" {
                tracing::warn!("a reassembled frame was itself a chunk");
                return None;
            }
        } else if let Some((chunk, _)) = chunks.open.take() {
            tracing::warn!(chunk_id = %chunk.chunk_id, "dropped a chunk sequence another frame interrupted");
        }
        let kind = msg["type"].as_str().unwrap_or_default();
        if kind == "ready" && let Some(limit) = msg["maxReassembledFrameBytes"].as_u64() {
            chunks.max_bytes = limit;
        }
        drop(chunks);
        if kind == "response" && let Some(id) = msg["id"].as_str()
            && (!id.starts_with(PROMPT_ID_PREFIX) || is_pending(id))
        {
            return Some(rpc::Incoming::Response { id: id.to_owned(), result: rpc::v1_result(&msg) });
        }
        Some(match kind {
            "host_tool_call" | "host_uri_request" => rpc::Incoming::Request { id: msg["id"].clone(), method: kind.to_owned(), params: msg },
            "host_tool_cancel" | "host_uri_cancel" => rpc::Incoming::Cancel { id: msg["targetId"].clone() },
            _ => rpc::Incoming::Notification { method: kind.to_owned(), params: msg },
        })
    }
}

#[tokio::test]
async fn host_call_cancellation_matches_the_wire_id_type() {
    use rpc::Wire;

    let mut wire = Wire::new(OmpFrames::default());
    let cancel_string = br#"{"type":"host_tool_cancel","targetId":"1"}"#;

    tokio::time::timeout(Duration::from_secs(3), async {
        let (release_numeric, numeric_done) = wire.hold(br#"{"type":"host_tool_call","id":1,"label":"numeric"}"#).await;
        drop(wire.dispatch(cancel_string).await);
        let (release_string, string_done) = wire.hold(br#"{"type":"host_tool_call","id":"1","label":"string"}"#).await;
        drop(wire.dispatch(cancel_string).await);
        let _ = string_done.await;
        assert!(release_string.send(()).is_err(), "the matching string call must be cancelled");
        assert!(matches!(wire.peer.try_recv(), Err(mpsc::error::TryRecvError::Empty)));

        release_numeric.send(()).expect("cancelling the string ID must leave the numeric call running");
        let _ = numeric_done.await;
        let numeric: Value = serde_json::from_slice(&wire.peer.try_recv().expect("the numeric ID must still reply")).unwrap();
        assert_eq!(numeric, json!({"type":"host_tool_result","id":1,"result":"numeric"}));
        assert!(matches!(wire.peer.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    }).await.expect("the cancelled and surviving wire calls should settle");
}
