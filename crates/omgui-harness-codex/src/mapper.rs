use super::{HARNESS, array_at, canonical, str_at, usage::Meter};
use omgui_rpc::rpc::id_key;
use omgui_codec::ledger::{TurnLedger, approval_options, assistant_attrs, insert_result, record_policy_denial, sync_todos};
use omgui_harness_runtime::insert_root;
use omgui_journal::usage::{USAGE_MODE, UsageMode};
use omgui_harness_api::{Answer, Prompt, SessionState};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{CallStatus, DecisionStatus, Dom, ElementKind as E, JobKind, JobStatus, MessageStatus, Role, TextUpdate, TodoState, TurnStatus, Value, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use omgui_util_api::time::now_ms;
use omgui_util_api::error::{Errc, Result, fail};
use serde_json::{Map, Value as Json, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

type Attrs = Vec<(&'static str, Value)>;

pub(super) const TOKEN_COUNTERS: [(&str, &str, &str); 5] = [
    ("inputTokens", "input_tokens", attr::INPUT_TOKENS),
    ("outputTokens", "output_tokens", attr::OUTPUT_TOKENS),
    ("cachedInputTokens", "cached_input_tokens", attr::CACHE_READ_TOKENS),
    ("cacheWriteInputTokens", "cache_write_input_tokens", attr::CACHE_WRITE_TOKENS),
    ("totalTokens", "total_tokens", attr::TOTAL_TOKENS),
];

pub enum Reply {
    Result { id: Json, result: Json },
    Error { id: Json, code: i64, message: String },
    HostTool { id: Json, tool: String, arguments: Json },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum InterruptSignal {
    #[default]
    None,
    Pending(NodeId),
    Ready { turn: NodeId, turn_id: String },
}

struct Item {
    node: NodeId,
    open: Option<E>,
    has_text: bool,
    result: Option<NodeId>,
    diff: String,
}

enum Pending {
    Approval { session_option: bool },
    Question { group: Arc<str>, question: String },
    Form,
    Url,
    Permissions(Json),
}

struct InputGroup {
    rpc_id: Json,
    waiting: usize,
    answers: Map<String, Json>,
}

type Notification = fn(&mut Mapper, &mut Json, &DomWriter) -> Result<()>;
type Request = fn(&mut Mapper, Json, &mut Json, &DomWriter) -> Result<Option<Reply>>;

const NOTIFICATIONS: &[(&str, Notification)] = &[
    ("turn/started", |m, p, w| m.ensure_turn(p.pointer("/turn/id").and_then(Json::as_str), w).map(drop)),
    ("turn/completed", |m, p, w| m.turn_completed(p.get("turn").unwrap_or(&Json::Null), w)),
    ("item/started", |m, p, w| m.item(p, true, w)),
    ("item/completed", |m, p, w| m.item(p, false, w)),
    ("item/agentMessage/delta", |m, p, w| m.text_delta(p, "agentMessage", w)),
    ("item/plan/delta", |m, p, w| m.text_delta(p, "plan", w)),
    ("item/reasoning/summaryTextDelta", |m, p, w| m.text_delta(p, "reasoning", w)),
    ("item/reasoning/textDelta", |m, p, w| m.text_delta(p, "reasoning", w)),
    ("item/reasoning/summaryPartAdded", Mapper::summary_part),
    ("item/commandExecution/outputDelta", Mapper::output_delta),
    ("item/fileChange/outputDelta", Mapper::output_delta),
    ("turn/plan/updated", Mapper::plan_updated),
    ("thread/tokenUsage/updated", |m, p, _| {
        m.token_usage(p);
        Ok(())
    }),
    ("model/rerouted", |m, p, w| str_at(p, "toModel").map_or(Ok(()), |model| m.set_model(model, w))),
    ("serverRequest/resolved", |m, p, w| p.get("requestId").map_or(Ok(()), |id| m.request_cleared(id, w))),
    ("error", Mapper::error),
];

const REQUESTS: &[(&str, Request)] = &[
    ("item/commandExecution/requestApproval", Mapper::command_approval),
    ("item/fileChange/requestApproval", |m, id, p, w| {
        let diff = str_at(p, "itemId").and_then(|i| m.items.get(i)).map(|i| i.diff.clone()).unwrap_or_default();
        m.approval(id, p, ("Apply patch".into(), diff), Pending::Approval { session_option: true }, w)
    }),
    ("item/permissions/requestApproval", |m, id, p, w| {
        let requested = p.get_mut("permissions").map(Json::take).unwrap_or_default();
        let body = ("Grant permissions".into(), canonical(requested.clone()));
        m.approval(id, p, body, Pending::Permissions(requested), w)
    }),
    ("item/tool/requestUserInput", Mapper::user_input),
    ("mcpServer/elicitation/request", Mapper::elicitation),
    ("item/tool/call", |_, id, p, _| {
        let mut arguments = p.get_mut("arguments").map(Json::take).unwrap_or_else(|| json!({}));
        arguments.sort_all_objects();
        Ok(Some(Reply::HostTool { id, tool: str_at(p, "tool").unwrap_or_default().to_owned(), arguments }))
    }),
];

pub struct Mapper {
    pub(super) ledger: TurnLedger,
    pub(super) model: Option<String>,
    turns: Vec<NodeId>,
    pub(super) turn_id: Option<String>,
    prompted: bool,
    interrupt_requested: bool,
    interrupt_turn: Option<NodeId>,
    unconfirmed_cancels: Vec<(Item, Json)>,
    once_approvals_only: bool,
    retry: Option<NodeId>,
    items: HashMap<String, Item>,
    usage: Option<[Option<i64>; TOKEN_COUNTERS.len()]>,
    meter: Option<Meter>,
    jobs: HashMap<String, NodeId>,
    decisions: HashMap<NodeId, (Json, Pending)>,
    groups: HashMap<Arc<str>, InputGroup>,
}

pub(super) fn compaction(turns: &mut Vec<NodeId>, created: i64) -> Attrs {
    let covers = turns.drain(..).map(Value::from).collect();
    vec![(attr::COVERS, Value::List(covers)), (attr::CREATED, created.into())]
}

pub(super) fn call_status(item: &Json, exit: Option<i64>) -> Option<CallStatus> {
    match str_at(item, "status") {
        Some("failed") => Some(CallStatus::Error),
        Some("declined" | "interrupted") => Some(CallStatus::Cancelled),
        _ if exit.is_some_and(|code| code != 0) => Some(CallStatus::Error),
        _ => None,
    }
}

fn reasoning_text(item: &Json) -> String {
    let parts = ["summary", "content"].into_iter().flat_map(|k| array_at(item, k));
    parts.filter_map(Json::as_str).collect::<Vec<_>>().join("\n\n")
}

fn change_line(change: &Json) -> String {
    let kind = change.get("kind").and_then(|k| str_at(k, "type")).unwrap_or("update");
    format!("{kind} {}", str_at(change, "path").unwrap_or_default())
}

fn content_text(items: Option<&mut Json>) -> String {
    let Some(Json::Array(items)) = items.map(Json::take) else { return String::new() };
    let texts: Vec<&str> = items.iter().filter_map(|i| str_at(i, "text")).collect();
    if texts.len() == items.len() { texts.join("\n") } else { canonical(Json::Array(items)) }
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

impl Mapper {
    pub fn start(config: &SessionConfig, thread_id: &str, model: Option<&str>, w: &DomWriter) -> Result<Self> {
        let session = insert_root(w, HARNESS, config)?;
        w.set(session, attr::NATIVE_ID, thread_id)?;
        w.set_if_some(session, attr::MODEL, model.filter(|m| config.model.as_deref() != Some(*m)))?;
        Ok(Self::new(session, model.map(str::to_owned).or_else(|| config.model.clone())))
    }

    fn new(session: NodeId, model: Option<String>) -> Self {
        let (turns, items, jobs, decisions, groups) = (Vec::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        Self { ledger: TurnLedger::new(session), model, turns, turn_id: None, prompted: false, interrupt_requested: false, interrupt_turn: None, unconfirmed_cancels: Vec::new(), once_approvals_only: false, retry: None, items, usage: None, meter: None, jobs, decisions, groups }
    }

    pub(super) fn set_meter(&mut self, meter: Option<Meter>) {
        self.meter = meter;
    }

    pub(super) fn require_once_approvals(&mut self) {
        self.once_approvals_only = true;
    }

    pub fn attach(dom: &Dom, w: &DomWriter) -> Result<Self> {
        let Some(root) = dom.root().filter(|r| r.kind == E::Session) else { return fail(Errc::Parse, "the DOM has no <session> root") };
        let mut mapper = Self::new(root.id, root.str_attr(attr::MODEL).map(str::to_owned));
        let mut covered = None;
        for child in dom.children(root.id) {
            match child.kind {
                E::Turn => mapper.turns.push(child.id),
                E::Compaction => {
                    if let Some(last) = child.attr(attr::COVERS).and_then(Value::as_list).and_then(<[_]>::last).and_then(Value::as_int) {
                        covered = Some((mapper.turns.len(), last));
                    }
                }
                _ => {}
            }
        }
        if let Some((len, last)) = covered
            && let Some(end) = mapper.turns[..len].iter().position(|t| Value::from(*t).as_int() == Some(last))
        {
            mapper.turns.drain(..=end);
        }
        omgui_codec::ledger::cancel_stale(dom, w)?;
        Ok(mapper)
    }

    pub fn request_interrupt(&mut self) -> Option<(NodeId, Option<String>)> {
        let turn = self.ledger.turn()?.node;
        self.interrupt_requested = true;
        self.interrupt_turn = Some(turn);
        Some((turn, self.turn_id.clone()))
    }

    pub fn interrupt_signal(&self) -> InterruptSignal {
        let Some(turn) = self.interrupt_turn.filter(|_| self.interrupt_requested) else { return InterruptSignal::None };
        if self.ledger.turn().map(|open| open.node) != Some(turn) {
            return InterruptSignal::None;
        }
        self.turn_id.as_ref().map_or(InterruptSignal::Pending(turn), |id| InterruptSignal::Ready { turn, turn_id: id.clone() })
    }

    pub fn steer_turn(&self, turn: NodeId) -> Result<&str> {
        Errc::Busy.reject_if(self.ledger.state() == SessionState::Waiting,
            "Answer the pending decision before steering the current turn.")?;
        Errc::Conflict.reject_if(self.ledger.active() != Some(turn),
            "The selected Codex turn has already ended.")?;
        self.turn_id.as_deref().ok_or_else(|| omgui_util_api::error::err(Errc::Busy, "Codex has not acknowledged the previous prompt."))
    }

    pub fn begin_turn(&mut self, prompt: &Prompt, w: &DomWriter) -> Result<()> {
        Errc::Busy.reject_if(self.ledger.turn().is_some(), "a turn is already running")?;
        self.open_turn(Some(prompt), w).map(drop)
    }

    fn open_turn(&mut self, prompt: Option<&Prompt>, w: &DomWriter) -> Result<NodeId> {
        let node = self.ledger.begin(w, prompt)?;
        w.set(node, attr::STARTED, now_ms())?;
        self.turns.push(node);
        (self.turn_id, self.prompted, self.interrupt_requested, self.interrupt_turn, self.usage) = (None, prompt.is_some(), false, None, None);
        self.items.clear();
        Ok(node)
    }

    pub fn turn_accepted(&mut self, id: &str, w: &DomWriter) -> Result<()> {
        let Some(turn) = self.ledger.turn() else { return Ok(()) };
        if self.turn_id.is_none() {
            w.set(turn.node, attr::ID, id)?;
            self.turn_id = Some(id.to_owned());
        }
        Ok(())
    }

    pub fn turn_rejected(&mut self, message: &str, w: &DomWriter) -> Result<()> {
        self.end_turn(TurnStatus::Error, Some(("error", message)), w)
    }

    pub fn process_exited(&mut self, detail: &str, w: &DomWriter) -> Result<()> {
        self.end_turn(TurnStatus::Error, Some(("exit", detail)), w)?;
        self.ledger.close();
        Ok(())
    }

    pub fn set_model(&mut self, model: &str, w: &DomWriter) -> Result<()> {
        self.model = Some(model.to_owned());
        w.set(self.ledger.session, attr::MODEL, model)
    }

    pub fn handle(&mut self, id: Option<Json>, method: &str, mut params: Json, w: &DomWriter) -> Result<Option<Reply>> {
        if let Some(id) = id {
            return match REQUESTS.iter().find(|(name, _)| *name == method) {
                Some((_, handler)) => handler(self, id, &mut params, w),
                None => Ok(Some(Reply::Error { id, code: omgui_rpc::jsonrpc::METHOD_NOT_FOUND, message: format!("{method} isn't supported") })),
            };
        }
        if self.ledger.state() == SessionState::Closed { return Ok(None) }
        if let Some(meter) = &mut self.meter {
            meter.observe(method, &params, self.model.as_deref());
        }
        if let Some((_, handler)) = NOTIFICATIONS.iter().find(|(name, _)| *name == method) {
            handler(self, &mut params, w)?;
        } else if let (Some(turn), Some(id)) = (self.ledger.turn(), str_at(&params, "turnId"))
            && self.turn_id.as_deref() == Some(id)
        {
            w.ext(turn.node, HARNESS, method, canonical(params))?;
        }
        Ok(None)
    }

    fn matching_turn(&self, id: Option<&str>) -> Option<NodeId> {
        let turn = self.ledger.turn()?;
        self.turn_id.as_deref().zip(id).is_none_or(|(current, incoming)| current == incoming).then_some(turn.node)
    }

    fn ensure_turn(&mut self, turn_id: Option<&str>, w: &DomWriter) -> Result<NodeId> {
        let node = if let Some(node) = self.matching_turn(turn_id) {
            node
        } else {
            self.end_turn(TurnStatus::Done, None, w)?;
            self.open_turn(None, w)?
        };
        if let Some(id) = turn_id {
            self.turn_accepted(id, w)?;
        }
        Ok(node)
    }

    fn error(&mut self, params: &mut Json, w: &DomWriter) -> Result<()> {
        let Some(node) = self.matching_turn(str_at(params, "turnId")) else { return Ok(()) };
        let message = params.get("error").and_then(|e| str_at(e, "message")).unwrap_or_default();
        if params.get("willRetry").and_then(Json::as_bool) == Some(true) {
            if let Some(node) = self.retry {
                w.set_text(node, message)?;
            } else {
                self.retry = Some(w.ext(node, HARNESS, "retry", message)?);
            }
        } else {
            self.clear_retry(w)?;
            w.ext(node, HARNESS, "error", message)?;
        }
        Ok(())
    }

    fn clear_retry(&mut self, w: &DomWriter) -> Result<()> {
        if let Some(node) = self.retry {
            w.remove(node)?;
            self.retry = None;
        }
        Ok(())
    }

    fn message_item(&mut self, turn_id: Option<&str>, id: &str, item_type: &str, w: &DomWriter) -> Result<NodeId> {
        self.clear_retry(w)?;
        if let Some(item) = self.items.get(id) {
            return Ok(item.node);
        }
        let attrs = assistant_attrs(item_type == "reasoning", self.model.as_deref(), Some(id))
            .chain((item_type == "plan").then(|| ("x-codex-item", "plan".into())));
        let parent = self.ensure_turn(turn_id, w)?;
        let node = w.insert(parent, E::Message, attrs, "")?;
        self.track(id, node, Some(E::Message));
        Ok(node)
    }

    fn track(&mut self, id: &str, node: NodeId, open: Option<E>) -> &mut Item {
        self.items.entry(id.to_owned()).insert_entry(Item { node, open, has_text: false, result: None, diff: String::new() }).into_mut()
    }

    fn text_delta(&mut self, params: &Json, item_type: &str, w: &DomWriter) -> Result<()> {
        let (Some(id), Some(delta)) = (str_at(params, "itemId"), str_at(params, "delta")) else { return Ok(()) };
        if !delta.is_empty() {
            let node = self.message_item(str_at(params, "turnId"), id, item_type, w)?;
            w.append(node, delta)?;
            self.items.get_mut(id).expect("tracked message").has_text = true;
        }
        Ok(())
    }

    fn summary_part(&mut self, params: &mut Json, w: &DomWriter) -> Result<()> {
        if let Some(item) = str_at(params, "itemId").and_then(|id| self.items.get(id)).filter(|item| item.has_text) {
            w.append(item.node, "\n\n")?;
        }
        Ok(())
    }

    fn output_delta(&mut self, params: &mut Json, w: &DomWriter) -> Result<()> {
        let (Some(id), Some(delta)) = (str_at(params, "itemId"), str_at(params, "delta")) else { return Ok(()) };
        let Some(item) = self.items.get_mut(id) else { return Ok(()) };
        match item.result {
            Some(result) => w.append(result, delta)?,
            None => item.result = Some(insert_result(w, item.node, delta, None, [])?),
        }
        Ok(())
    }

    fn start_call(&mut self, turn_id: Option<&str>, id: &str, item: &Json, w: &DomWriter) -> Result<()> {
        let s = |key| str_at(item, key).unwrap_or_default();
        let mut diff = String::new();
        let (tool, title, input) = match s("type") {
            "commandExecution" => ("exec_command".into(), Some(s("command").into()), json!({ "command": s("command"), "cwd": item.get("cwd") })),
            "fileChange" => {
                let mut paths = Vec::new();
                for change in array_at(item, "changes") {
                    paths.extend(str_at(change, "path"));
                    diff.push_str(&change_line(change));
                    diff.push('\n');
                    if let Some(patch) = str_at(change, "diff") {
                        diff.push_str(patch);
                        if !patch.ends_with('\n') { diff.push('\n'); }
                    }
                }
                ("apply_patch".into(), Some(format!("Edit {}", paths.join(", "))), json!({ "changes": item.get("changes") }))
            }
            "mcpToolCall" => (format!("mcp__{}__{}", s("server"), s("tool")), Some(format!("{}: {}", s("server"), s("tool"))), item.get("arguments").cloned().unwrap_or_default()),
            "dynamicToolCall" => {
                let tool = str_at(item, "namespace").map_or_else(|| s("tool").to_owned(), |ns| format!("{ns}.{}", s("tool")));
                (tool, None, item.get("arguments").cloned().unwrap_or_default())
            }
            "collabAgentToolCall" => {
                let chars = str_at(item, "tool").unwrap_or("agent").chars();
                let snake = chars.flat_map(|c| [c.is_ascii_uppercase().then_some('_'), Some(c.to_ascii_lowercase())]).flatten().collect();
                let input = json!({ "prompt": item.get("prompt"), "model": item.get("model"), "receiverThreadIds": item.get("receiverThreadIds") });
                (snake, str_at(item, "prompt").map(first_line), input)
            }
            "webSearch" => ("web_search".into(), Some(s("query").into()), json!({ "query": s("query") })),
            "imageView" => ("view_image".into(), Some(s("path").into()), json!({ "path": s("path") })),
            _ => return Ok(()),
        };
        let started = item.get("startedAtMs").and_then(Json::as_i64).unwrap_or_else(now_ms);
        let mut attrs: Attrs = vec![(attr::TOOL, tool.into()), (attr::CALL_ID, id.into()), (attr::STATUS, CallStatus::Running.into()), (attr::STARTED, started.into())];
        attrs.extend(title.map(|t| (attr::TITLE, t.into())));
        let parent = self.ensure_turn(turn_id, w)?;
        self.clear_retry(w)?;
        let node = w.insert(parent, E::Call, attrs, "")?;
        w.insert(node, E::Input, Attrs::new(), canonical(input))?;
        self.track(id, node, Some(E::Call)).diff = diff;
        Ok(())
    }

    fn item(&mut self, params: &mut Json, started: bool, w: &DomWriter) -> Result<()> {
        let Some(item) = params.get_mut("item").map(Json::take) else { return Ok(()) };
        let Some(id) = str_at(&item, "id") else { return Ok(()) };
        let turn_id = str_at(params, "turnId");
        let ty = str_at(&item, "type").unwrap_or_default();
        let text = match ty {
            "userMessage" => return self.user_message(turn_id, id, &item, w),
            "agentMessage" | "plan" => str_at(&item, "text").map(Cow::Borrowed),
            "reasoning" => Some(Cow::Owned(reasoning_text(&item))),
            "contextCompaction" if !started => {
                let attrs = compaction(&mut self.turns, now_ms());
                return w.insert(self.ledger.session, E::Compaction, attrs, "").map(drop);
            }
            _ => {
                if !self.items.contains_key(id) {
                    self.start_call(turn_id, id, &item, w)?;
                }
                if started { return Ok(()) }
                if let Some(entry) = self.items.remove(id) {
                    if self.interrupt_requested && ty == "commandExecution" && str_at(&item, "status") == Some("failed")
                        && item.get("exitCode").and_then(Json::as_i64).is_none()
                    {
                        self.unconfirmed_cancels.push((entry, item));
                        return Ok(());
                    }
                    return self.finish_call(entry, item, w);
                }
                let parent = self.ensure_turn(turn_id, w)?;
                return w.ext(parent, HARNESS, &format!("item:{ty}"), canonical(item)).map(drop);
            }
        };
        let node = self.message_item(turn_id, id, ty, w)?;
        if started {
            let entry = self.items.get_mut(id).expect("tracked message");
            if let Some(text) = text.filter(|s| !s.is_empty() && !entry.has_text) {
                w.append(node, text.into_owned())?;
                entry.has_text = true;
            }
            return Ok(());
        }
        if let Some(text) = text {
            w.reconcile_text(node, TextUpdate::Final(text))?;
        }
        w.set(node, attr::STATUS, MessageStatus::Done)?;
        self.items.remove(id);
        Ok(())
    }

    fn user_message(&mut self, turn_id: Option<&str>, id: &str, item: &Json, w: &DomWriter) -> Result<()> {
        let turn = self.ensure_turn(turn_id, w)?;
        if self.items.contains_key(id) {
            return Ok(());
        }
        let node = if self.prompted {
            turn
        } else {
            self.prompted = true;
            let text = array_at(item, "content").iter().filter_map(|i| str_at(i, "text")).collect::<Vec<_>>().join("\n");
            let attrs = [(attr::ROLE, Role::User.as_str()), (attr::STATUS, MessageStatus::Done.as_str()), (attr::ID, id)];
            w.insert(turn, E::Message, attrs, text)?
        };
        self.track(id, node, None);
        Ok(())
    }

    fn finish_call(&mut self, entry: Item, mut item: Json, w: &DomWriter) -> Result<()> {
        let text = |value: Option<&mut Json>| match value?.take() {
            Json::String(text) => Some(text),
            _ => None,
        };
        let exit_code = item.get("exitCode").and_then(Json::as_i64).filter(|_| str_at(&item, "type") == Some("commandExecution"));
        let (output, status) = match str_at(&item, "type").unwrap_or_default() {
            "commandExecution" => (text(item.get_mut("aggregatedOutput")), CallStatus::Done),
            "fileChange" => (Some(array_at(&item, "changes").iter().map(change_line).collect::<Vec<_>>().join("\n")), CallStatus::Done),
            "mcpToolCall" => match text(item.pointer_mut("/error/message")) {
                Some(message) => (Some(message), CallStatus::Error),
                None => (Some(content_text(item.pointer_mut("/result/content"))), CallStatus::Done),
            },
            "dynamicToolCall" => {
                let failed = item.get("success").and_then(Json::as_bool) == Some(false);
                (Some(content_text(item.get_mut("contentItems"))), if failed { CallStatus::Error } else { CallStatus::Done })
            }
            "collabAgentToolCall" => {
                self.agent_jobs(entry.node, &item, w)?;
                (Some(item.get_mut("agentsStates").map(|v| canonical(v.take())).unwrap_or_default()), CallStatus::Done)
            }
            _ => (None, CallStatus::Done),
        };
        let status = call_status(&item, exit_code).unwrap_or(status);
        let is_error = status == CallStatus::Error;
        let result = match entry.result {
            Some(result) => {
                if let Some(output) = output {
                    w.reconcile_text(result, TextUpdate::Final(output.into()))?;
                }
                w.set(result, attr::IS_ERROR, is_error)?;
                result
            }
            None => insert_result(w, entry.node, output.unwrap_or_default(), Some(is_error), [])?,
        };
        w.set_if_some(result, "x-exit-code", exit_code)?;
        if let Some(duration) = item.get("durationMs").and_then(Json::as_i64) {
            w.insert(entry.node, E::Usage, [(attr::DURATION_MS, duration)], "")?;
        }
        w.set(entry.node, attr::STATUS, status)?;
        w.set(entry.node, attr::ENDED, item.get("completedAtMs").and_then(Json::as_i64).unwrap_or_else(now_ms))
    }

    fn agent_jobs(&mut self, call: NodeId, item: &Json, w: &DomWriter) -> Result<()> {
        let Some(parent) = self.ledger.active() else { return Ok(()) };
        let spawn = str_at(item, "tool") == Some("spawnAgent");
        for thread in array_at(item, "receiverThreadIds").iter().filter_map(Json::as_str) {
            let state = item.get("agentsStates").and_then(|s| s.get(thread)).and_then(|s| str_at(s, "status"));
            let status = match state {
                Some("completed" | "shutdown") => JobStatus::Done,
                Some("errored" | "notFound") => JobStatus::Error,
                Some("interrupted") => JobStatus::Cancelled,
                _ => JobStatus::Running,
            };
            match self.jobs.get(thread).copied() {
                Some(job) if state.is_some() && status != JobStatus::Running => w.close(job, status)?,
                Some(job) if state.is_some() => w.set(job, attr::STATUS, status)?,
                None if spawn => {
                    let mut attrs: Attrs = vec![(attr::KIND, JobKind::Subagent.into()), (attr::STATUS, status.into()), (attr::ID, thread.into())];
                    attrs.extend([(attr::AGENT, thread.into()), (attr::CALL, call.into()), (attr::STARTED, now_ms().into())]);
                    attrs.extend(str_at(item, "prompt").map(|p| (attr::TITLE, first_line(p).into())));
                    self.jobs.insert(thread.to_owned(), w.insert(parent, E::Job, attrs, "")?);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn plan_updated(&mut self, params: &mut Json, w: &DomWriter) -> Result<()> {
        let Some(steps) = params.get("plan").and_then(Json::as_array) else { return Ok(()) };
        sync_todos(w, self.ledger.session, steps.iter().map(|step| {
            let state = match str_at(step, "status") {
                Some("completed") => TodoState::Done,
                Some("inProgress") => TodoState::InProgress,
                _ => TodoState::Pending,
            };
            (str_at(step, "step").unwrap_or_default().to_owned(), [(attr::STATE, Some(state.into()))])
        }))
    }

    fn token_usage(&mut self, params: &Json) {
        let Some(last) = params.pointer("/tokenUsage/last").and_then(Json::as_object) else { return };
        if self.matching_turn(str_at(params, "turnId")).is_none() { return; }
        let sample = TOKEN_COUNTERS.map(|(key, _, _)| last.get(key).and_then(Json::as_i64).filter(|&n| n >= 0));
        if sample.iter().all(Option::is_none) { return; }
        self.usage = Some(self.usage.map_or(sample, |previous| {
            std::array::from_fn(|i| previous[i].zip(sample[i]).and_then(|(a, b)| a.checked_add(b)))
        }));
    }

    fn turn_completed(&mut self, turn: &Json, w: &DomWriter) -> Result<()> {
        let status = match str_at(turn, "status") {
            Some("completed") => TurnStatus::Done,
            Some("interrupted") => TurnStatus::Cancelled,
            Some("failed") => TurnStatus::Error,
            _ => return Ok(()),
        };
        if self.matching_turn(str_at(turn, "id")).is_none() { return Ok(()) }
        let error = turn.get("error").and_then(|e| str_at(e, "message"));
        self.end_turn(status, error.map(|message| ("error", message)), w)
    }

    fn end_turn(&mut self, status: TurnStatus, detail: Option<(&str, &str)>, w: &DomWriter) -> Result<()> {
        let Some(turn) = self.ledger.active() else { return Ok(()) };
        if let Some((kind, message)) = detail {
            w.ext(turn, HARNESS, kind, message)?;
        }
        for (entry, mut item) in std::mem::take(&mut self.unconfirmed_cancels) {
            if status == TurnStatus::Cancelled { item["status"] = "interrupted".into(); }
            self.finish_call(entry, item, w)?;
        }
        self.clear_retry(w)?;
        if let Some(usage) = self.usage.take() {
            let tokens = TOKEN_COUNTERS.into_iter().zip(usage)
                .filter_map(|((_, _, name), value)| Some((name, Value::Int(value?))))
                .chain([(USAGE_MODE, UsageMode::Cumulative.as_str().into())]);
            w.insert(turn, E::Usage, tokens, "")?;
        }
        let open = self.items.values().filter_map(|item| Some((item.node, item.open?)));
        let Some(closed) = self.ledger.end_turn(w, status, open.clone().map(|(node, _)| node), |_| {})? else { return Ok(()) };
        let now = now_ms();
        for (node, kind) in open {
            match kind {
                E::Call => w.set(node, attr::ENDED, now)?,
                _ if status == TurnStatus::Done => w.set(node, attr::STATUS, MessageStatus::Done)?,
                _ => {}
            }
        }
        closed.waiting.into_iter().for_each(|d| self.forget(d));
        (self.turn_id, self.prompted, self.interrupt_requested, self.interrupt_turn) = (None, false, false, None);
        self.items.clear();
        Ok(())
    }

    fn forget(&mut self, decision: NodeId) {
        if let Some((_, Pending::Question { group, .. })) = self.decisions.remove(&decision) {
            self.groups.remove(&group);
        }
    }

    fn request_cleared(&mut self, rpc_id: &Json, w: &DomWriter) -> Result<()> {
        let cleared: Vec<NodeId> = self.decisions.iter().filter(|(_, (id, _))| id == rpc_id).map(|(node, _)| *node).collect();
        for decision in cleared {
            self.forget(decision);
            w.close(decision, DecisionStatus::Cancelled)?;
            self.unwait(decision, w)?;
        }
        Ok(())
    }

    fn unwait(&mut self, decision: NodeId, w: &DomWriter) -> Result<()> {
        let resume = self.ledger.turn().filter(|t| t.waiting == [decision]).map(|t| t.node);
        self.ledger.answered(decision);
        resume.map_or(Ok(()), |turn| w.set(turn, attr::STATUS, TurnStatus::Running))
    }

    fn decide(&mut self, (parent, call): (NodeId, Option<NodeId>), rpc_id: &Json, pending: Pending, mut attrs: Attrs, text: String, w: &DomWriter) -> Result<()> {
        let kind = match pending {
            Pending::Question { .. } => DecisionKind::Question,
            Pending::Form => DecisionKind::Form,
            _ => DecisionKind::Approval,
        };
        attrs.extend([(attr::KIND, kind.into()), (attr::STATUS, DecisionStatus::Waiting.into()), (attr::REQUEST_ID, id_key(rpc_id).into()), (attr::CREATED, now_ms().into())]);
        attrs.extend(call.map(|c| (attr::CALL, c.into())));
        let decision = w.insert(parent, E::Decision, attrs, text)?;
        self.decisions.insert(decision, (rpc_id.clone(), pending));
        if let Some(turn) = self.ledger.turn() {
            if turn.waiting.is_empty() {
                w.set(turn.node, attr::STATUS, TurnStatus::Waiting)?;
            }
            self.ledger.wait(decision);
        }
        Ok(())
    }

    fn decision_target(&mut self, params: &Json, w: &DomWriter) -> Result<(NodeId, Option<NodeId>)> {
        let call = str_at(params, "itemId").and_then(|id| self.items.get(id)).map(|item| item.node);
        let parent = match (call.or_else(|| self.ledger.active()), str_at(params, "turnId")) {
            (Some(node), _) => node,
            (None, Some(id)) => self.ensure_turn(Some(id), w)?,
            (None, None) => self.ledger.session,
        };
        Ok((parent, call))
    }

    pub(super) fn request_denied(&self, id: &Json, method: &str, params: &Json, own_thread: bool, w: &DomWriter) -> Result<()> {
        if own_thread && self.ledger.active().is_some() && self.matching_turn(str_at(params, "turnId")).is_none() { return Ok(()); }
        let call = str_at(params, "itemId").or_else(|| str_at(params, "callId")).filter(|_| own_thread).and_then(|id| self.items.get(id))
            .filter(|item| item.open == Some(E::Call)).map(|item| item.node);
        let title = match method {
            "item/commandExecution/requestApproval" => "Run command",
            "item/fileChange/requestApproval" => "Apply patch",
            "item/permissions/requestApproval" => "Grant permissions",
            "item/tool/call" => str_at(params, "tool").unwrap_or(method),
            _ => str_at(params, "serverName").unwrap_or(method),
        };
        record_policy_denial(w, self.ledger.active().unwrap_or(self.ledger.session), call, id_key(id), title)
    }

    fn approval(&mut self, id: Json, params: &Json, (title, mut body): (String, String), pending: Pending, w: &DomWriter) -> Result<Option<Reply>> {
        let target = self.decision_target(params, w)?;
        let session = !self.once_approvals_only && !matches!(pending, Pending::Approval { session_option: false });
        if let Some(reason) = str_at(params, "reason") {
            if !body.is_empty() {
                body.push_str("\n\n");
            }
            body.push_str(reason);
        }
        let attrs = vec![(attr::TITLE, title.into()), (attr::OPTIONS, approval_options(session))];
        self.decide(target, &id, pending, attrs, body, w).map(|()| None)
    }

    fn command_approval(&mut self, id: Json, params: &mut Json, w: &DomWriter) -> Result<Option<Reply>> {
        let session_option = str_at(params, "kind") != Some("humanCommand");
        let body = match params.get("networkApprovalContext").filter(|c| !c.is_null()) {
            Some(context) => {
                let host = str_at(context, "host").unwrap_or_default();
                (format!("Allow network access to {host}"), host.to_owned())
            }
            None => ("Run command".to_owned(), str_at(params, "command").unwrap_or_default().to_owned()),
        };
        self.approval(id, params, body, Pending::Approval { session_option }, w)
    }

    fn user_input(&mut self, id: Json, params: &mut Json, w: &DomWriter) -> Result<Option<Reply>> {
        let target = self.decision_target(params, w)?;
        let questions = array_at(params, "questions");
        if questions.is_empty() {
            return Ok(Some(Reply::Result { id, result: json!({ "answers": {} }) }));
        }
        let group = Arc::<str>::from(id_key(&id));
        self.groups.insert(group.clone(), InputGroup { rpc_id: id.clone(), waiting: questions.len(), answers: Map::new() });
        for question in questions {
            let options = array_at(question, "options").iter();
            let mut attrs: Attrs = vec![(attr::OPTIONS, Value::List(options.filter_map(|o| str_at(o, "label")).map(Value::from).collect()))];
            attrs.extend(str_at(question, "header").map(|h| (attr::TITLE, h.into())));
            let text = str_at(question, "question").unwrap_or_default().to_owned();
            let pending = Pending::Question { group: group.clone(), question: str_at(question, "id").unwrap_or_default().to_owned() };
            self.decide(target, &id, pending, attrs, text, w)?;
        }
        Ok(None)
    }

    fn elicitation(&mut self, id: Json, params: &mut Json, w: &DomWriter) -> Result<Option<Reply>> {
        let target = self.decision_target(params, w)?;
        let schema = params.get_mut("requestedSchema").map(Json::take);
        let (server, message) = (str_at(params, "serverName").unwrap_or_default(), str_at(params, "message").unwrap_or_default());
        let (pending, detail, body) = match str_at(params, "mode") {
            Some("form" | "openai/form") => (Pending::Form, (attr::FIELDS, schema.map(canonical).unwrap_or_default().into()), message.to_owned()),
            _ => (Pending::Url, (attr::OPTIONS, approval_options(false)), format!("{message}\n\n{}", str_at(params, "url").unwrap_or_default())),
        };
        self.decide(target, &id, pending, vec![(attr::TITLE, server.into()), detail], body, w).map(|()| None)
    }

    pub fn answer(&mut self, decision: NodeId, answer: &Answer, w: &DomWriter) -> Result<Option<Reply>> {
        let unknown_decision = || omgui_util_api::error::err(Errc::NotFound, format!("unknown decision {decision}"));
        let (id, pending) = self.decisions.get_mut(&decision).ok_or_else(unknown_decision)?;
        let mut respond = |result| Some(Reply::Result { id: id.take(), result });
        let first = answer.values.first().map(String::as_str);
        let unknown = || omgui_util_api::error::err(Errc::InvalidArgument, format!("`{}` isn't an answer to this decision", first.unwrap_or_default()));
        let approval = |session: bool| match first {
            Some(answer::ALLOW_ONCE) => Ok("accept"),
            Some(answer::ALLOW_SESSION) if session && !self.once_approvals_only => Ok("acceptForSession"),
            Some(answer::DENY) => Ok("decline"),
            _ => Err(unknown()),
        };
        let reply = match pending {
            Pending::Approval { session_option } => respond(json!({ "decision": approval(*session_option)? })),
            Pending::Permissions(requested) => respond(match approval(true)? {
                "accept" => json!({ "permissions": requested, "scope": "turn" }),
                "acceptForSession" => json!({ "permissions": requested, "scope": "session" }),
                _ => json!({ "permissions": {} }),
            }),
            Pending::Form => respond(match first {
                Some(answer::DENY | answer::REJECT) => json!({ "action": "decline", "content": null }),
                Some(text) => match serde_json::from_str::<Json>(text) {
                    Ok(content @ Json::Object(_)) => json!({ "action": "accept", "content": content }),
                    _ => return fail(Errc::InvalidArgument, "a form answer must be one JSON object"),
                },
                None => return Err(unknown()),
            }),
            Pending::Url => respond(json!({ "action": if approval(false)? == "accept" { "accept" } else { "decline" }, "content": null })),
            Pending::Question { group, question } => {
                let entry = self.groups.get_mut(group).ok_or_else(unknown_decision)?;
                entry.answers.insert(std::mem::take(question), json!({ "answers": answer.values }));
                entry.waiting = entry.waiting.saturating_sub(1);
                if entry.waiting == 0 {
                    self.groups.remove(group).map(|g| Reply::Result {
                        id: g.rpc_id, result: Json::Object(Map::from_iter([("answers".into(), Json::Object(g.answers))])),
                    })
                } else {
                    None
                }
            }
        };
        self.decisions.remove(&decision);
        w.answer(decision, answer.values.clone(), &answer.by, answer.reason.as_deref())?;
        self.unwait(decision, w)?;
        Ok(reply)
    }
}

#[cfg(test)]
#[path = "mapper_tests.rs"]
mod tests;
