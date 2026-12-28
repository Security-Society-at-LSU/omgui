use omgui_journal::editor_files::MessageAttachments;
#[cfg(test)]
use omgui_journal::editor_files::JournalPrompt;
use std::collections::HashMap;

use omgui_journal::todo::current_todos;
use omgui_core_api::{CallStatus, DecisionStatus, Dom, ElementKind, JobKind, JobStatus, MessageStatus, Node, Role, TodoState, TurnStatus, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use omgui_core_api::schema::native_attr;
use omgui_harness_api::DraftAttachments;
use omgui_journal::commands::{COMMANDS_SINCE, newest_advertisement, read_advertisement};
const HARNESS: &str = "omp";
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Map, Value};

use crate::{sent_files, sent_images};
use omgui_session_view::session_activity::{LegacyShells, clip_text, linked_call as explicit_call};

pub fn project(dom: &Dom) -> Value {
    project_transcript(dom, View::Transcript)
}

pub(crate) fn project_local_chat(dom: &Dom, binding: Option<&str>) -> Value {
    project_transcript(dom, View::LocalChat(binding))
}

pub fn project_agent(dom: &Dom) -> Value {
    project_transcript(dom, View::Agent)
}

pub fn preview(dom: &Dom) -> Value {
    project_transcript(dom, View::Preview)
}

#[derive(PartialEq, Eq)]
enum View<'a> { Transcript, LocalChat(Option<&'a str>), Agent, Preview }

enum Row<'a> {
    Message(&'a Node, &'static str),
    Call(&'a Node),
    Job(&'a Node),
    Ready(Value),
}

fn project_transcript(dom: &Dom, mode: View<'_>) -> Value {
    let local = matches!(mode, View::LocalChat(_));
    let live = matches!(mode, View::Transcript | View::LocalChat(Some(_)));
    let mut advertisement = None;
    let root = dom.root();
    let latest_turn = dom.turns().next_back();
    let mut calls = CallLookup::default();
    let mut active_nodes = Vec::new();
    let mut decisions = Vec::new();
    let mut messages = Vec::new();
    let (mut turn, mut trailing) = (Vec::new(), Vec::new());
    let mut last = 0;
    let mut working = false;
    for child in root.into_iter().flat_map(|root| dom.children(root.id)) {
        let is_turn = child.kind == ElementKind::Turn;
        if is_turn { merge_turn(&mut messages, &mut turn, &mut trailing); }
        let active = mode != View::Preview && match child.kind {
            ElementKind::Turn => child.is_open_turn(),
            ElementKind::Job => is_shell(child) && child.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()),
            ElementKind::Message => is_omp_retry(child),
            _ => false,
        };
        working |= active;
        let activity_parent = if is_turn { child.id } else { child.parent };
        for node in dom.descendants(child.id) {
            if live && active && node.parent == activity_parent {
                active_nodes.push(node);
            }
            let row = match node.kind {
                ElementKind::Decision => {
                    if node.id == child.id || is_turn && (node.parent == child.id || dom.get(node.parent)
                        .is_some_and(|parent| parent.kind == ElementKind::Call && parent.parent == child.id))
                    {
                        calls.record(dom, node);
                    }
                    if !matches!(mode, View::Agent | View::Preview) {
                        decisions.extend(crate::decisions::project_card(dom, node, latest_turn.map(|turn| turn.id), live));
                    }
                    continue;
                }
                ElementKind::Message => message(node),
                ElementKind::Call => Some(Row::Call(node)),
                ElementKind::Compaction if local && !node.text.trim().is_empty() =>
                    Some(Row::Ready(row(node, "system", format!("Context compacted\n\n{}", node.text)))),
                ElementKind::Job if !calls.record_shell(dom, node) => Some(Row::Job(node)),
                ElementKind::Ext => {
                    if local && live { advertisement = newest_advertisement(advertisement, node); }
                    project_notice(node).map(Row::Ready)
                }
                _ => None,
            };
            let Some(row) = row else { continue };
            last = last.max(node.created);
            let at = if node.created > 0 { node.created } else { last };
            if is_turn { turn.push((at, row)); } else if turn.is_empty() { messages.push(row); } else { trailing.push((at, row)); }
        }
    }
    merge_turn(&mut messages, &mut turn, &mut trailing);
    let messages = messages.into_iter().filter_map(|row| match row {
        Row::Message(node, role) => project_message(node, role, false),
        Row::Call(node) => Some(project_call(dom, &calls, node)),
        Row::Job(node) => Some(project_job(node)),
        Row::Ready(value) => Some(value),
    });
    if mode == View::Preview { return tail_lines(messages, PREVIEW_LINES); }
    let status = match latest_turn.and_then(|turn| turn.str_attr(attr::STATUS)).and_then(TurnStatus::parse) {
        Some(TurnStatus::Running) => "Running",
        Some(TurnStatus::Waiting) => "Waiting",
        _ if working => "Running",
        Some(TurnStatus::Cancelled) => "Interrupted",
        Some(TurnStatus::Error) => "Error",
        _ => root.and_then(|root| root.str_attr(attr::STATUS)).unwrap_or_default().trim(),
    };
    let mut view = Map::from_iter([
        ("messages".into(), Value::Array(messages.collect())),
        ("status".into(), Value::String(status.to_owned())),
        ("working".into(), Value::Bool(live && working)),
        ("decisions".into(), Value::Array(decisions)),
    ]);
    let todos = current_todos(dom);
    if !todos.is_empty() {
        view.insert("todos".into(), Value::Array(todos.into_iter().map(project_todo).collect()));
    }
    let activity = active_nodes.into_iter().filter_map(|node| live_activity(dom, &calls, node))
        .max_by_key(|&(priority, id, _, _)| (priority, id));
    if let Some((_, _, kind, detail)) = activity {
        let mut activity = serde_json::json!({ "kind": kind });
        if let Some(detail) = detail.and_then(summary_line) {
            let preview = clip_text(detail, 160).unwrap_or_else(|| detail.to_owned());
            activity["detail"] = Value::String(preview);
        }
        view.insert("composerActivity".into(), activity);
    }
    if let Some(root) = root {
        if let (View::LocalChat(Some(binding)), Some(listed)) = (mode, advertisement)
            && let Some(commands) = project_commands(root, listed, binding) {
            view.insert("commands".into(), commands);
        }
        for (name, attr) in [("cwd", attr::CWD), ("mode", attr::MODE)].into_iter().chain(local.then_some(("model", attr::MODEL))) {
            if let Some(value) = root.str_attr(attr) {
                view.insert(name.into(), Value::String(value.to_owned()));
            }
        }
    }
    Value::Object(view)
}

const PREVIEW_LINES: usize = 5;

fn tail_lines(messages: impl DoubleEndedIterator<Item = Value>, mut remaining: usize) -> Value {
    let mut rows = Vec::new();
    let mut messages = messages.rev();
    while remaining > 0 {
        let Some(mut message) = messages.next() else { break };
        let (id, role, activity) = (&message["id"], &message["role"], message.get("activity"));
        let text = message["text"].as_str().unwrap_or_default();
        if role == "tool" && let Some(activity) = activity.filter(|activity| activity.get("preview").is_some() || !text.is_empty()) {
            if activity.get("preview").is_some() { message["text"] = Value::String(String::new()); }
            message.as_object_mut().expect("tool row").retain(|key, _| matches!(key.as_str(), "id" | "role" | "text" | "activity"));
            rows.push(message);
            remaining -= 1;
            continue;
        }
        let content = if text.is_empty() { activity.and_then(|activity| activity["label"].as_str()).unwrap_or_default() } else { text };
        if content.is_empty() {
            continue;
        }
        let mut lines: Vec<_> = content.strip_suffix('\n').unwrap_or(content).rsplit('\n').take(remaining)
            .map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
        remaining -= lines.len();
        lines.reverse();
        let text = lines.join("\n");
        rows.push(serde_json::json!({ "id": id, "role": role, "text": text }));
    }
    rows.reverse();
    Value::Array(rows)
}

fn project_commands(root: &Node, listed: &Node, binding: &str) -> Option<Value> {
    let protocol = match root.str_attr(attr::HARNESS)? {
        HARNESS if binding == HARNESS && root.int_attr(COMMANDS_SINCE)
            .and_then(|id| u64::try_from(id).ok()).is_none_or(|id| id <= listed.id.0) => HARNESS,
        "acp" | "antigravity" => "acp",
        _ => return None,
    };
    let mut commands = read_advertisement(listed, protocol)?;
    commands.retain_mut(|command| {
        let Some(object) = command.as_object_mut() else { return false };
        if !object.get("name").is_some_and(Value::is_string) { return false; }
        object.retain(|key, value| match key.as_str() {
            "name" | "description" => value.is_string(),
            "aliases" if protocol == HARNESS => value.as_array_mut().is_some_and(|aliases| {
                aliases.retain(Value::is_string);
                true
            }),
            _ => false,
        });
        true
    });
    Some(Value::Array(commands))
}

fn project_todo(node: &Node) -> Value {
    let state = node.str_attr(attr::STATE).and_then(TodoState::parse).unwrap_or(TodoState::Pending);
    let mut todo = serde_json::json!({
        "id": node.id.to_string(),
        "text": node.text,
        "state": state.as_str(),
    });
    if let Some(phase) = node.str_attr(attr::PHASE) {
        todo["phase"] = Value::String(phase.to_owned());
    }
    todo
}

fn is_omp_retry(node: &Node) -> bool {
    node.str_attr(attr::ROLE) == Some(Role::System.as_str())
        && node.str_attr(attr::BY) == Some("retry")
        && node.str_attr(attr::STATUS) == Some(MessageStatus::Streaming.as_str())
}

#[derive(Clone, Copy)]
enum ApprovalBlock<'a> {
    Waiting,
    Denied(Option<&'a str>),
    Cancelled,
}

#[derive(Default)]
struct CallLookup<'a> {
    linked: HashMap<NodeId, (NodeId, Option<ApprovalBlock<'a>>)>,
    unlinked: HashMap<NodeId, Vec<&'a Node>>,
    shells: HashMap<NodeId, Vec<&'a Node>>,
    legacy: LegacyShells<'a>,
}

impl<'a> CallLookup<'a> {
    fn record(&mut self, dom: &'a Dom, node: &'a Node) {
        let Some(root) = dom.root() else { return };
        if node.str_attr(attr::KIND) != Some(DecisionKind::Approval.into()) { return; }
        let Some(call) = linked_call(dom, node) else {
            if root.str_attr(attr::HARNESS) == Some("omp")
                && node.attr(attr::OPTIONS).and_then(|options| options.as_list()).is_some_and(|options| {
                    options.iter().any(|option| option.as_str() == Some(answer::DENY))
                        && options.iter().any(|option| matches!(option.as_str(), Some(answer::ALLOW_ONCE | answer::ALLOW_SESSION)))
                })
            {
                self.unlinked.entry(node.parent).or_default().push(node);
            }
            return;
        };
        let entry = self.linked.entry(call.id).or_insert((node.id, None));
        if node.id < entry.0 { return; }
        let choice = node.attr(attr::ANSWER).and_then(|values| values.as_list())
            .and_then(|values| values.first()).and_then(|value| value.as_str());
        let block = match node.str_attr(attr::STATUS).and_then(DecisionStatus::parse) {
            Some(DecisionStatus::Waiting) => Some(ApprovalBlock::Waiting),
            Some(DecisionStatus::Answered) if choice == Some(answer::DENY) => {
                let by = node.str_attr(attr::BY).and_then(|by| {
                    if Some(by) == root.str_attr(attr::NODE) { Some("the session owner") } else { summary_line(by) }
                });
                Some(ApprovalBlock::Denied(by))
            }
            Some(DecisionStatus::Cancelled) if !matches!(choice, Some(answer::ALLOW_ONCE | answer::ALLOW_SESSION)) =>
                Some(ApprovalBlock::Cancelled),
            _ => None,
        };
        *entry = (node.id, block);
    }

    fn block(&self, call: NodeId) -> Option<ApprovalBlock<'a>> {
        self.linked.get(&call).and_then(|&(_, block)| block)
    }

    fn overlaps_unlinked_permission(&self, call: &Node) -> bool {
        let Some(decisions) = self.unlinked.get(&call.parent) else { return false; };
        if self.linked.contains_key(&call.id) || call_operation(call.str_attr(attr::TOOL).unwrap_or_default()).0 != "command" {
            return false;
        }
        let started = call.int_attr(attr::STARTED);
        let ended = call.int_attr(attr::ENDED);
        decisions.iter().any(|decision| call.id < decision.id && (decision.created == 0 ||
            started.is_none_or(|time| time <= decision.created) && ended.is_none_or(|time| time >= decision.created)))
    }

    fn record_shell(&mut self, dom: &'a Dom, job: &'a Node) -> bool {
        if !is_shell(job) { return false; }
        let linked = if job.int_attr(attr::CALL).is_some() { explicit_call(dom, job).is_some() }
            else { dom.get(job.parent).is_some_and(|parent| parent.kind == ElementKind::Call) || self.legacy.mirrors_call(dom, job) };
        if linked { self.shells.entry(job.parent).or_default().push(job); }
        linked
    }

    fn shell_output(&self, dom: &Dom, call: &Node) -> Option<&'a str> {
        let legacy = dom.root().and_then(|root| root.str_attr(attr::HARNESS)) == Some(HARNESS);
        let jobs = [call.id, call.parent].into_iter().filter_map(|id| self.shells.get(&id)).flatten();
        let job = jobs.copied().find(|job| match job.int_attr(attr::CALL) {
            Some(owner) => u64::try_from(owner) == Ok(call.id.0),
            None => job.parent == call.id || legacy && job.str_attr(attr::ID).is_some_and(|id| call.str_attr(attr::CALL_ID) == Some(id)),
        })?;
        (!job.text.is_empty()).then_some(job.text.as_str())
    }

    fn shows_live_call(&self, dom: &Dom, call: &Node) -> bool {
        self.block(call.id).is_none() && (!self.overlaps_unlinked_permission(call) || self.shell_output(dom, call).is_some())
    }
}

fn linked_call<'a>(dom: &'a Dom, node: &Node) -> Option<&'a Node> {
    explicit_call(dom, node).or_else(|| dom.get(node.parent).filter(|n| n.kind == ElementKind::Call))
}

type LiveActivity<'a> = (u8, NodeId, &'static str, Option<&'a str>);

fn live_activity<'a>(dom: &Dom, calls: &CallLookup<'_>, node: &'a Node) -> Option<LiveActivity<'a>> {
    let (priority, kind, detail) = match node.kind {
        ElementKind::Message if is_omp_retry(node) =>
            (3, "retry", Some(node.text.strip_prefix("Retrying ").unwrap_or(&node.text))),
        ElementKind::Ext if node.str_attr(attr::HARNESS) == Some("codex") && node.str_attr(attr::TYPE) == Some("retry") =>
            (3, "retry", Some(node.text.as_str())),
        ElementKind::Call if node.str_attr(attr::STATUS) == Some(CallStatus::Running.as_str())
            && calls.shows_live_call(dom, node) =>
            (2, "tool", node.str_attr(attr::TOOL)),
        ElementKind::Job if node.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()) => {
            let shell = is_shell(node);
            if shell && (!calls.linked.is_empty() || !calls.unlinked.is_empty())
                && linked_call(dom, node).is_some_and(|call| !calls.shows_live_call(dom, call)) {
                return None;
            }
            (2, "tool", Some(if shell { "shell" } else { "agent task" }))
        }
        ElementKind::Message if node.is_thinking() && node.str_attr(attr::STATUS) == Some(MessageStatus::Streaming.as_str()) =>
            (1, "thinking", None),
        _ => return None,
    };
    Some((priority, node.id, kind, detail))
}

fn merge_turn<T>(messages: &mut Vec<T>, turn: &mut Vec<(i64, T)>, trailing: &mut Vec<(i64, T)>) {
    let mut trailing = trailing.drain(..).peekable();
    for (at, row) in turn.drain(..) {
        while let Some((_, row)) = trailing.next_if(|(started, _)| *started < at) { messages.push(row); }
        messages.push(row);
    }
    messages.extend(trailing.map(|(_, row)| row));
}

fn message(node: &Node) -> Option<Row<'_>> {
    let role = match node.str_attr(attr::ROLE).and_then(Role::parse)? {
        _ if node.is_thinking() => "reasoning",
        Role::System if node.str_attr(attr::BY) == Some("irc") => "irc",
        Role::User if node.str_attr(attr::BY) == Some("jam") => "jam",
        Role::User if node.str_attr(attr::BY) == Some("delegate") => Role::System.as_str(),
        role => role.as_str(),
    };
    if node.text.trim().is_empty() {
        project_message(node, role, true).map(Row::Ready)
    } else {
        Some(Row::Message(node, role))
    }
}

fn project_message(node: &Node, role: &str, blank: bool) -> Option<Value> {
    let text = node.text.as_str();
    let status = node.str_attr(attr::STATUS).and_then(MessageStatus::parse);
    let (images, files) = if role == Role::User.as_str() {
        (project_images(node), node.str_attr(attr::APP_CONTEXT).map(sent_files::parse_manifest_files).unwrap_or_default())
    } else {
        Default::default()
    };
    let marker = match status {
        Some(MessageStatus::Error) if role == Role::Assistant.as_str() || blank => Some("Failed"),
        Some(MessageStatus::Cancelled) if role == Role::Assistant.as_str() => Some("[interrupted]"),
        _ => None,
    };
    let text = match marker {
        Some(marker) if blank => marker.to_owned(),
        Some(marker) => format!("{text}\n\n{marker}"),
        None if blank && images.is_empty() && files.is_empty() => return None,
        None => text.to_owned(),
    };
    let mut projected = message_row(node.id.to_string(), role, text, images, files);
    if role == "reasoning" {
        let label = if status == Some(MessageStatus::Streaming) { "Thinking…" } else { "Thought" };
        projected["activity"] = activity("thought", label, status.map(MessageStatus::as_str), None);
    }
    Some(projected)
}

fn project_images(node: &Node) -> Vec<Value> {
    if let Some(keys) = sent_images::keys(node) {
        return keys.iter().enumerate().map(|(index, key)| {
            let key = key.as_str().filter(|key| sent_images::split_key(key).is_some());
            serde_json::json!({ "key": key, "label": format!("Image {}", index + 1) })
        }).collect();
    }
    if node.str_attr(attr::EDITOR_FILES).is_some()
        && let Ok(files) = DraftAttachments::from_message(node)
        && !files.images.is_empty()
    {
        return files.images.into_keys().map(unavailable_image).collect();
    }
    (1..=imported_omp_image_count(node)).map(unavailable_image).collect()
}

fn unavailable_image(ordinal: u32) -> Value {
    serde_json::json!({ "key": null, "label": format!("Image {ordinal}") })
}

fn imported_omp_image_count(node: &Node) -> u32 {
    #[derive(Deserialize)]
    struct Entry { message: Message }
    #[derive(Deserialize)]
    struct Message { content: Vec<Part> }
    #[derive(Deserialize)]
    struct Part { #[serde(rename = "type")] kind: String }

    let raw = node.str_attr(omgui_core_api::schema::native_attr::OMP_ENTRY).unwrap_or_default();
    if !raw.trim_start().starts_with('{') {
        return 0;
    }
    serde_json::from_str::<Entry>(raw).map_or(0, |entry| {
        entry.message.content.iter().filter(|part| part.kind == "image").count() as u32
    })
}

pub(crate) fn queued(sequence: u64, prompt: &omgui_harness_api::Prompt) -> Value {
    let files = prompt.context.as_deref().map(sent_files::parse_manifest_files).unwrap_or_default();
    let plural = |n| if n == 1 { "" } else { "s" };
    let text = match (prompt.sent_images.len(), files.len()) {
        (0, 0) => prompt.text.clone(),
        _ if !prompt.text.trim().is_empty() => prompt.text.clone(),
        (i, 0) => format!("{i} image attachment{}", plural(i)),
        (0, f) => format!("{f} file attachment{}", plural(f)),
        (i, f) => format!("{i} image{}, {f} file attachment{}", plural(i), plural(f)),
    };
    message_row(crate::queued_row_id(sequence), "queued", text, Vec::new(), files)
}

fn row(node: &Node, role: &str, text: impl Into<String>) -> Value {
    message_row(node.id.to_string(), role, text.into(), Vec::new(), Vec::new())
}

fn message_row(id: String, role: &str, text: String, images: Vec<Value>, files: Vec<sent_files::SentFileSummary>) -> Value {
    let mut fields = Map::from_iter([
        ("id".into(), Value::String(id)),
        ("role".into(), Value::String(role.into())),
        ("text".into(), Value::String(text)),
    ]);
    if !images.is_empty() { fields.insert("images".into(), Value::Array(images)); }
    if !files.is_empty() {
        fields.insert("files".into(), serde_json::to_value(files).unwrap_or_else(|_| Value::Array(Vec::new())));
    }
    Value::Object(fields)
}

fn activity(kind: &str, label: &str, status: Option<&str>, duration_ms: Option<i64>) -> Value {
    serde_json::json!({ "kind": kind, "label": label, "status": status, "durationMs": duration_ms })
}

fn duration(node: &Node, status: Option<&str>) -> Option<i64> {
    if matches!(status, Some("pending" | "running")) { return None; }
    node.int_attr(attr::ENDED)?.checked_sub(node.int_attr(attr::STARTED)?).filter(|ms| *ms >= 0)
}

type Operation<'a> = (&'static str, &'static str, &'a str, Option<&'static str>);

fn call_operation(tool: &str) -> Operation<'_> {
    const OPERATIONS: &[(&[&str], Operation<'static>)] = &[
        (&["read", "read_file", "view"], ("file", "Read", "1 file", None)),
        (&["edit", "multiedit", "apply_patch", "ast_edit"], ("file", "Edited", "1 file", Some("edit"))),
        (&["write", "write_file"], ("file", "Wrote", "1 file", Some("write"))),
        (&["bash", "shell", "exec", "exec_command", "remote_bash"], ("command", "Ran", "1 command", Some("command"))),
        (&["grep", "search"], ("search", "Searched", "1 pattern", None)),
        (&["glob", "find", "ls"], ("search", "Listed", "1 pattern", None)),
        (&["fetch", "webfetch", "web_fetch"], ("file", "Fetched", "1 page", None)),
        (&["websearch", "web_search"], ("search", "Searched the web for", "1 query", None)),
        (&["task", "agent"], ("agent", "Ran", "1 agent call", None)),
    ];
    OPERATIONS.iter().find_map(|&(names, operation)| {
        names.iter().any(|name| tool.eq_ignore_ascii_case(name)).then_some(operation)
    }).unwrap_or(("tool", "", tool, None))
}

fn json_string_prefix(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'"') { return None; }
    let hex = |i| text.get(i..i + 4).and_then(|digits| u16::from_str_radix(digits, 16).ok());
    let mut i = 1;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            b'"' => return serde_json::from_str(&text[..=i]).ok(),
            b'\\' => match bytes.get(i + 1) {
                None => break,
                Some(b'u') => {
                    let Some(unit) = hex(i + 2) else { break };
                    if (0xd800..=0xdbff).contains(&unit) {
                        if bytes.get(i + 6..i + 8) != Some(b"\\u")
                            || !hex(i + 8).is_some_and(|low| (0xdc00..=0xdfff).contains(&low)) { break; }
                        i += 12;
                    } else {
                        i += 6;
                    }
                }
                Some(_) => i += 2,
            },
            _ => i += 1,
        }
    }
    let mut terminated = String::with_capacity(i + 1);
    terminated.push_str(text.get(..i)?);
    terminated.push('"');
    serde_json::from_str(&terminated).ok()
}

fn json_field(text: &str, names: &[&str]) -> Option<String> {
    let mut rest = text.trim_start().strip_prefix('{')?.trim_start();
    loop {
        let mut keys = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        let name = keys.next()?.ok()?;
        rest = rest[keys.byte_offset()..].trim_start().strip_prefix(':')?.trim_start();
        if names.contains(&name.as_str()) && rest.starts_with('"') {
            return json_string_prefix(rest);
        }
        let mut value = serde_json::Deserializer::from_str(rest).into_iter::<IgnoredAny>();
        value.next()?.ok()?;
        rest = rest[value.byte_offset()..].trim_start().strip_prefix(',')?.trim_start();
    }
}

fn preview_input(kind: &str, input: &Node) -> Option<String> {
    let text = input.text.as_str();
    if input.str_attr(attr::FORMAT) == Some("text") { return Some(text.to_owned()); }
    let names: &[&str] = match kind {
        "command" => &["command", "cmd"],
        "write" => &["content"],
        _ => &["input", "_input", "patch", "diff", "new_string", "newText"],
    };
    if text.trim_start().starts_with('"') {
        return json_string_prefix(text.trim_start());
    }
    json_field(text, names)
}

fn single_patch_path(input: &str) -> Option<&str> {
    let mut target = None;
    let mut lines = input.lines().peekable();
    while let Some(line) = lines.next() {
        let anchor = line.strip_prefix('[').and_then(|line| line.strip_suffix(']'))
            .and_then(|line| line.rsplit_once('#'))
            .filter(|(_, tag)| tag.len() == 4 && tag.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .map(|(path, _)| path);
        let unified = line.strip_prefix("--- ").and_then(|old| {
            let new = (*lines.peek()?).strip_prefix("+++ ")?.split('\t').next()?;
            lines.next();
            let (path, prefix) = if new == "/dev/null" { (old.split('\t').next()?, "a/") } else { (new, "b/") };
            Some(path.strip_prefix(prefix).unwrap_or(path))
        });
        let path = anchor.or(unified).or_else(|| ["*** Add File: ", "*** Update File: ", "*** Delete File: "]
            .into_iter().find_map(|prefix| line.strip_prefix(prefix)));
        let Some(path) = path.filter(|path| !path.is_empty()) else { continue; };
        if target.is_some_and(|target| target != path) { return None; }
        target = Some(path);
    }
    target
}

fn with_preview(mut activity: Value, kind: &str, input: String, output: &str, path: Option<String>, started_at: Option<i64>) -> Value {
    if !input.is_empty() || !output.is_empty() || started_at.is_some() {
        let mut preview = serde_json::json!({ "kind": kind });
        preview["input"] = input.into();
        preview["output"] = output.into();
        if let Some(path) = path { preview["path"] = path.into(); }
        if let Some(started_at) = started_at { preview["startedAt"] = started_at.into(); }
        activity["preview"] = preview;
    }
    activity
}

fn summary_line(text: &str) -> Option<&str> {
    text.trim().lines().next().map(str::trim_end)
}

fn project_call(dom: &Dom, calls: &CallLookup<'_>, call: &Node) -> Value {
    let approval = calls.block(call.id);
    let tool = call.str_attr(attr::TOOL).unwrap_or("tool");
    let mut text = tool.to_owned();
    let title = call.str_attr(attr::TITLE).filter(|title| !title.trim().is_empty() && *title != tool);
    if let Some(title) = title {
        text.push_str(": ");
        text.push_str(title);
    }
    let (kind, verb, count, preview_kind) = call_operation(tool);
    let call_status = call.str_attr(attr::STATUS).and_then(CallStatus::parse);
    let started_at = call.int_attr(attr::STARTED);
    let mut input = None;
    let mut result = None;
    let mut has_error_text = false;
    let mut result_error = false;
    for part in dom.children(call.id) {
        let heading = match part.kind {
            ElementKind::Input if !part.text.trim().is_empty() => {
                input = Some(part);
                "Input"
            }
            ElementKind::Result if approval.is_none() => {
                let error = part.bool_attr(attr::IS_ERROR) == Some(true);
                result_error |= error;
                result = Some(part.str_attr(native_attr::OMP_EDIT_DIFF)
                    .or_else(|| part.str_attr(native_attr::OMP_STYLED_OUTPUT)).unwrap_or(&part.text));
                if part.text.trim().is_empty() { continue; }
                has_error_text |= error;
                if error { "Error" } else { "Result" }
            }
            _ => continue,
        };
        text.push_str("\n\n");
        text.push_str(heading);
        text.push_str(":\n");
        text.push_str(&part.text);
    }
    let recorded = result.or_else(|| (!call.text.is_empty()).then_some(call.text.as_str()));
    let overlaps_permission = calls.overlaps_unlinked_permission(call);
    let job_output = (approval.is_none() && kind == "command" && (overlaps_permission || recorded.is_none_or(str::is_empty)))
        .then(|| calls.shell_output(dom, call)).flatten();
    let recorded_output = recorded.filter(|output| !output.is_empty()).or(job_output).unwrap_or_default();
    let uncertain = overlaps_permission && call_status != Some(CallStatus::Done)
        && job_output.is_none() && !(result.is_some() && !result_error);
    let before_execution = approval.is_some() || uncertain || kind == "command" && (
        call_status == Some(CallStatus::Pending)
            || call_status == Some(CallStatus::Cancelled) && started_at.is_none() && recorded_output.is_empty()
    );
    let status = match approval {
        Some(ApprovalBlock::Waiting) => Some("awaiting-approval"),
        Some(ApprovalBlock::Denied(by)) => {
            text.push_str("\n\nDenied");
            if let Some(by) = by {
                text.push_str(" by ");
                text.push_str(by);
            }
            text.push_str(" — not run");
            Some("denied")
        }
        Some(ApprovalBlock::Cancelled) => {
            text.push_str("\n\n[interrupted]");
            Some(CallStatus::Cancelled.as_str())
        }
        None => {
            match call_status {
                Some(CallStatus::Error) if !has_error_text => text.push_str("\n\nFailed"),
                Some(CallStatus::Cancelled) => text.push_str("\n\n[interrupted]"),
                _ => {}
            }
            if uncertain && call_status == Some(CallStatus::Running) { Some("pending") }
            else if !before_execution && result_error { Some("error") }
            else { call_status.map(CallStatus::as_str) }
        }
    };
    let denied = status == Some("denied");
    let input_kind = preview_kind.filter(|kind| !denied || *kind == "command");
    let preview_input = input.zip(input_kind).map_or_else(String::new, |(part, kind)| {
        preview_input(kind, part).unwrap_or_else(|| {
            if kind == "command" || call_status == Some(CallStatus::Pending) { String::new() } else { part.text.clone() }
        })
    });
    let command = if kind == "command" { summary_line(&preview_input) } else { None };
    let file = if matches!(preview_kind, Some("write" | "edit")) {
        input.and_then(|input| json_field(&input.text, &["path", "file_path"]))
    } else { None };
    let target = title.or(file.as_deref()).and_then(summary_line);
    let label = if before_execution {
        let (noun, target) = if kind == "command" { ("Command", command.or(target)) } else { (tool, target) };
        target.map_or_else(|| noun.to_owned(), |target| format!("{noun}: {target}"))
    } else {
        let target = target.or(command).unwrap_or(count);
        if verb.is_empty() { target.to_owned() } else { format!("{verb} {target}") }
    };
    let mut projected = row(call, "tool", text);
    let duration_ms = if before_execution { None } else { duration(call, status) };
    let meta = activity(kind, &label, status, duration_ms);
    projected["activity"] = if let Some(preview_kind) = preview_kind.filter(|_| !denied) {
        let output = if before_execution { "" } else { recorded_output };
        let started_at = started_at.filter(|_| !before_execution && status != Some("pending"));
        let path = file.or_else(|| if preview_kind == "edit" {
            single_patch_path(&preview_input).map(str::to_owned)
        } else { None });
        with_preview(meta, preview_kind, preview_input, output, path, started_at)
    } else { meta };
    if !before_execution && let Some(full_output) = omgui_session_view::session_activity::full_output_ref(dom, call) {
        projected["activity"]["fullOutput"] = serde_json::json!(full_output);
    }
    projected
}

fn is_shell(node: &Node) -> bool { node.str_attr(attr::KIND).and_then(JobKind::parse) == Some(JobKind::Shell) }

fn project_job(job: &Node) -> Value {
    let name = [attr::TITLE, attr::AGENT, attr::COMMAND].into_iter().find_map(|attr| job.str_attr(attr).filter(|text| !text.trim().is_empty()))
        .or_else(|| job.str_attr(attr::KIND)).unwrap_or("job");
    let status = job.str_attr(attr::STATUS).and_then(JobStatus::parse);
    let marker = match status {
        Some(JobStatus::Error) => " (Failed)",
        Some(JobStatus::Cancelled) => " (Interrupted)",
        Some(JobStatus::Running) => " (Running)",
        _ => "",
    };
    let text = if job.text.trim().is_empty() || job.text == name {
        format!("{name}{marker}")
    } else {
        format!("{name}{marker}\n\n{}", job.text)
    };
    let shell = is_shell(job);
    let (kind, noun) = if shell { ("command", "Shell") } else { ("agent", "Agent") };
    let label = summary_line(name).filter(|name| Some(*name) != job.str_attr(attr::KIND))
        .map_or_else(|| format!("{noun} job"), |name| format!("{noun}: {name}"));
    let status = status.map(JobStatus::as_str);
    let mut projected = row(job, "tool", text);
    let meta = activity(kind, &label, status, duration(job, status));
    projected["activity"] = if shell {
        let output = job.str_attr(native_attr::OMP_STYLED_OUTPUT).unwrap_or(&job.text);
        with_preview(meta, "command", job.str_attr(attr::COMMAND).unwrap_or_default().to_owned(), output, None, job.int_attr(attr::STARTED))
    } else { meta };
    projected
}

fn project_notice(node: &Node) -> Option<Value> {
    let (kind, raw) = omgui_session_view::activity_timeline::session_notice(node, true)?;
    let field = match kind {
        "error" => {
            let detail = raw.trim();
            return (!detail.is_empty()).then(|| row(node, "system", format!("Session error: {detail}")));
        }
        "command_output" => "text",
        "open_url" => "url",
        _ => "message",
    };
    let data: Value = serde_json::from_str(raw).ok()?;
    let text = data.get(field)?.as_str()?.trim();
    (!text.is_empty()).then(|| row(node, "system", text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core_api::writer::DomWriter;
    use omgui_core::MemorySink;
    use omgui_core_api::{Draft, Value as Attr};
    use crate::fixtures::{call, message as chat};
    use omgui_harness::testing::Transcript;
    use serde_json::json;

    fn session_fixture(harness: &str) -> (MemorySink, NodeId) {
        let sink = MemorySink::new();
        let root = crate::fixtures::session(&DomWriter::new(&sink).at(1), "local", harness, "fixture");
        (sink, root)
    }

    fn turn_fixture(harness: &str, status: TurnStatus) -> (MemorySink, NodeId, NodeId) {
        let sink = MemorySink::new();
        let (root, turn) = crate::fixtures::turn(&DomWriter::new(&sink).at(1), "local", harness, "fixture", status);
        (sink, root, turn)
    }

    #[test]
    fn distinguishes_irc_by_source_not_by_message_text() {
        let (sink, root) = session_fixture("omp");
        let w = DomWriter::new(&sink).at(1);
        let text = "[pool Team → Team-1]\n\n[Team#1] Inspect the project";
        let irc = w.insert(root, ElementKind::Message, [(attr::ROLE, "system"), (attr::BY, "irc")], text).unwrap();
        let notice = chat(w, root, Role::System, text);
        let pings = "Jam board pings:\n- #main p1 @worker mentioned you: Build finished";
        let jam = w.insert(root, ElementKind::Message, [(attr::ROLE, "user"), (attr::BY, "jam")], pings).unwrap();
        let delegate = w.insert(root, ElementKind::Message, [(attr::ROLE, "user"), (attr::BY, "delegate")], "Child finished").unwrap();
        assert_eq!(sink.with_dom(project)["messages"], json!([
            {"id":irc.to_string(), "role":"irc", "text":text},
            {"id":notice.to_string(), "role":"system", "text":text},
            {"id":jam.to_string(), "role":"jam", "text":pings},
            {"id":delegate.to_string(), "role":"system", "text":"Child finished"}
        ]));
    }

    #[test]
    fn root_jobs_take_their_place_inside_a_long_running_turn() {
        let (sink, root) = session_fixture("omp");
        let at = |ts| DomWriter::new(&sink).at(ts);
        let turn = at(2).insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "").unwrap();
        let start = chat(at(3), turn, Role::Assistant, "Starting workers");
        let worker = at(4).insert(root, ElementKind::Job, [(attr::KIND, Attr::from("subagent")), (attr::TITLE, "worker".into()), (attr::STATUS, JobStatus::Running.into())], "").unwrap();
        let question = chat(at(5), turn, Role::User, "Are you there?");
        let reply = chat(at(6), turn, Role::Assistant, "Yes");
        let ids: Vec<_> = sink.with_dom(project)["messages"].as_array().unwrap().iter().map(|row| row["id"].clone()).collect();
        assert_eq!(ids, [start, worker, question, reply].map(|id| json!(id.to_string())));
        let preview = sink.with_dom(preview);
        assert!(preview.as_array().unwrap().iter().map(|row| &row["id"]).eq(&ids));
    }

    #[test]
    fn legacy_shell_links_match_only_sibling_omp_calls() {
        for harness in ["omp", "omp2"] {
            let (sink, root, turn) = turn_fixture(harness, TurnStatus::Done);
            let w = DomWriter::new(&sink).at(1);
            call(w, turn, "bash", [(attr::CALL_ID, "cmd".into())]);
            let job = |parent| w.insert(parent, ElementKind::Job, [(attr::KIND, "shell"), (attr::ID, "cmd")], "out").unwrap();
            let first = job(turn);
            let next = job(w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "").unwrap());
            let view = sink.with_dom(project);
            let rows = view["messages"].as_array().unwrap();
            assert_eq!(rows.iter().any(|row| row["id"] == first.to_string()), harness != "omp");
            assert_eq!(rows.last().unwrap()["id"], next.to_string());
            assert_eq!(rows[0]["activity"]["preview"]["output"].as_str(), (harness == "omp").then_some("out"));
        }
    }

    #[test]
    fn exposes_reported_harness_failures_but_not_unrelated_extensions() {
        let (sink, _, turn) = turn_fixture("codex", TurnStatus::Error);
        let w = DomWriter::new(&sink).at(1);
        let failure = w.ext(turn, "codex", "error", "Quota exceeded; try again tomorrow").unwrap();
        w.ext(turn, "codex", "debug", "private frame").unwrap();
        w.ext(turn, "codex", "error", "  ").unwrap();
        assert_eq!(sink.with_dom(project)["messages"], json!([
            {"id":failure.to_string(), "role":"system", "text":"Session error: Quota exceeded; try again tomorrow"}
        ]));
    }

    #[test]
    fn activity_chat_anchor_names_each_recorded_compaction_summary() {
        let (sink, root) = session_fixture("omp");
        let w = DomWriter::new(&sink).at(1);
        let compact = |text: &str| w.insert(root, ElementKind::Compaction, std::iter::empty::<(&str, Attr)>(), text).unwrap();
        let first = compact("First summary");
        let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "").unwrap();
        let message = chat(w, turn, Role::User, "Continue");
        compact(" ");
        let second = compact("Second summary");
        assert_eq!(sink.with_dom(project)["messages"], json!([
            {"id": message.to_string(), "role": "user", "text": "Continue"},
        ]));
        assert_eq!(sink.with_dom(preview), sink.with_dom(project)["messages"]);
        assert_eq!(sink.with_dom(|dom| project_local_chat(dom, Some(HARNESS)))["messages"], json!([
            {"id": first.to_string(), "role": "system", "text": "Context compacted\n\nFirst summary"},
            {"id": message.to_string(), "role": "user", "text": "Continue"},
            {"id": second.to_string(), "role": "system", "text": "Context compacted\n\nSecond summary"},
        ]));
    }

    fn failed_inspection(w: DomWriter<'_>, turn: NodeId) -> NodeId {
        let call = call(w, turn, "bash", [(attr::STATUS, "error".into())]);
        w.insert(call, ElementKind::Input, [(attr::FORMAT, "text")], "inspect").unwrap();
        w.insert(call, ElementKind::Result, [(attr::IS_ERROR, true)], "permission denied").unwrap();
        call
    }

    #[test]
    fn projects_journal_order_and_in_place_stream_updates() {
        let (sink, root, turn) = turn_fixture("omp", TurnStatus::Running);
        let w = DomWriter::new(&sink).at(1);
        let user = chat(w, turn, Role::User, "Check the result");
        let thought = w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant"), (attr::KIND, "thinking")], "I should inspect it.").unwrap();
        let call = failed_inspection(w, turn);
        w.insert(turn, ElementKind::Job, [(attr::KIND, Attr::from("shell")), (attr::CALL, call.into())], "permission denied").unwrap();
        let assistant = w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant"), (attr::STATUS, "streaming")], "").unwrap();
        let mut notice = Draft::insert(root, ElementKind::Message, [(attr::ROLE, Role::System)], "Restored session");
        if let Draft::Insert { index, .. } = &mut notice { *index = Some(0); }
        let notice = w.commit(notice).unwrap();
        let before = sink.with_dom(project);
        assert_eq!(before, json!({
            "messages": [
                {"id":notice.to_string(), "role":"system", "text":"Restored session"},
                {"id":user.to_string(), "role":"user", "text":"Check the result"},
                {"id":thought.to_string(), "role":"reasoning", "text":"I should inspect it.",
                    "activity":{"kind":"thought","label":"Thought","status":null,"durationMs":null}},
                {"id":call.to_string(), "role":"tool", "text":"bash\n\nInput:\ninspect\n\nError:\npermission denied",
                    "activity":{"kind":"command","label":"Ran inspect","status":"error","durationMs":null,
                                "preview":{"kind":"command","input":"inspect","output":"permission denied"}}},
            ],
            "status": "Running", "working": true, "decisions": [],
        }));

        w.append(assistant, "Partial ").unwrap();
        w.append(assistant, "answer\n").unwrap();
        let live = sink.with_dom(project);
        assert_eq!(live["messages"][4], json!({"id":assistant.to_string(), "role":"assistant", "text":"Partial answer\n"}));

        w.set(assistant, attr::STATUS, MessageStatus::Error).unwrap();
        w.set(turn, attr::STATUS, TurnStatus::Error).unwrap();
        let error = w.ext(root, "omp", "prompt_error", r#"{"message":"Provider rejected the request","provider":"internal detail"}"#).unwrap();
        w.ext(root, "omp", "commands", r#"{"commands":["hidden"]}"#).unwrap();
        let finished = sink.with_dom(project);
        assert_eq!(finished["status"], "Error");
        assert_eq!(finished["working"], false);
        assert_eq!(finished["messages"][4], json!({"id":assistant.to_string(), "role":"assistant", "text":"Partial answer\n\n\nFailed"}));
        assert_eq!(&finished["messages"].as_array().unwrap()[5..], &[json!({"id":error.to_string(), "role":"system", "text":"Provider rejected the request"})]);
    }

    #[test]
    fn activity_summary_uses_journal_status_and_timing_not_payload_text() {
        let (sink, _, turn) = turn_fixture("omp", TurnStatus::Running);
        let w = DomWriter::new(&sink).at(1);
        let read = call(w, turn, "read", []);
        w.set(read, attr::STARTED, 20i64).unwrap();
        w.set(read, attr::STATUS, CallStatus::Running).unwrap();
        w.insert(read, ElementKind::Result, [(attr::IS_ERROR, false)], "Error:\n[interrupted]").unwrap();
        let command = call(w, turn, "bash", []);
        w.insert(command, ElementKind::Input, [(attr::FORMAT, "json")], r#"{"cmd":"wc -l orchard.txt\npwd"}"#).unwrap();
        w.insert(command, ElementKind::Result, [(attr::IS_ERROR, true)], "").unwrap();
        let live = sink.with_dom(project);
        assert_eq!(live["messages"][0]["activity"], json!({"kind":"file","label":"Read 1 file","status":"running","durationMs":null}));
        assert_eq!(live["messages"][1]["activity"], json!({
            "kind":"command","label":"Ran wc -l orchard.txt","status":"error","durationMs":null,
            "preview":{"kind":"command","input":"wc -l orchard.txt\npwd","output":""}
        }));
        w.set(read, attr::ENDED, 24i64).unwrap();
        w.set(read, attr::STATUS, CallStatus::Done).unwrap();
        let done = sink.with_dom(project);
        assert_eq!(done["messages"][0]["activity"], json!({"kind":"file","label":"Read 1 file","status":"done","durationMs":4}));
        assert_eq!(done["messages"][0]["text"], "read\n\nResult:\nError:\n[interrupted]");
    }

    #[test]
    fn omp_task_batch_labels_the_call_and_keeps_same_type_jobs_separate() {
        let (sink, _, turn) = turn_fixture("omp", TurnStatus::Done);
        let w = DomWriter::new(&sink).at(1);
        let call = call(w, turn, "task", [(attr::STATUS, CallStatus::Done.into())]);
        let input = r#"{"agent":"builder","tasks":[{"id":"build-a","task":"Build A"},{"id":"build-b","task":"Build B"}]}"#;
        w.insert(call, ElementKind::Input, [(attr::FORMAT, "json")], input).unwrap();
        w.insert(call, ElementKind::Result, [(attr::IS_ERROR, false)], "Batch finished.").unwrap();
        let [first, second] = [("build-a", JobStatus::Done), ("build-b", JobStatus::Error)].map(|(id, status)| {
            w.insert(turn, ElementKind::Job, [
                (attr::KIND, Attr::from(JobKind::Subagent)), (attr::CALL, call.into()), (attr::ID, id.into()),
                (attr::AGENT, "builder".into()), (attr::STATUS, status.into()),
            ], "").unwrap()
        });
        assert_eq!(sink.with_dom(project)["messages"], json!([
            {"id":call.to_string(), "role":"tool", "text":format!("task\n\nInput:\n{input}\n\nResult:\nBatch finished."),
                "activity":{"kind":"agent","label":"Ran 1 agent call","status":"done","durationMs":null}},
            {"id":first.to_string(), "role":"tool", "text":"builder",
                "activity":{"kind":"agent","label":"Agent: builder","status":"done","durationMs":null}},
            {"id":second.to_string(), "role":"tool", "text":"builder (Failed)",
                "activity":{"kind":"agent","label":"Agent: builder","status":"error","durationMs":null}},
        ]));

        w.set(call, attr::TITLE, "Build modules").unwrap();
        assert_eq!(sink.with_dom(project)["messages"][0]["activity"]["label"], "Ran Build modules");
    }

    fn omp_preview_fixture() -> (MemorySink, impl Transcript) {
        let (sink, root) = session_fixture("omp");
        (sink, omgui_app_node::omp_transcript(root))
    }

    fn omp_frame(sink: &MemorySink, mapper: &mut impl Transcript, at: i64, frame: Value) -> Value {
        mapper.frame(frame, &DomWriter::new(sink).at(at));
        let transcript = sink.with_dom(project);
        assert_eq!(sink.with_dom(preview), tail(transcript["messages"].clone()));
        transcript
    }

    fn visible_commands(dom: &Dom, binding: Option<&str>) -> Option<Value> {
        project_local_chat(dom, binding).get("commands").cloned()
    }

    #[test]
    fn newest_advertisement_wins_even_when_nested_before_an_older_root_update() {
        use omgui_journal::commands::{COMMANDS, latest_acp_commands};

        let (sink, root, turn) = turn_fixture("antigravity", TurnStatus::Running);
        let writer = DomWriter::new(&sink);
        writer.ext(root, "acp", COMMANDS, json!({"commands":[{"name":"old"}]})).unwrap();
        writer.ext(turn, "acp", COMMANDS, json!({"commands":[
            {"name":"new","description":"Present","input":{"hint":"file"},"aliases":["private"],"extra":true}
        ]})).unwrap();
        sink.with_dom(|dom| {
            assert_eq!(latest_acp_commands(dom), Some(vec![json!({
                "name":"new","description":"Present","input":{"hint":"file"}
            })]));
            assert_eq!(visible_commands(dom, Some("antigravity")), Some(json!([{"name":"new","description":"Present"}])));
            assert_eq!(visible_commands(dom, None), None);
            assert!(project(dom).get("commands").is_none());
            assert!(project_agent(dom).get("commands").is_none());
        });
        writer.ext(turn, "omp", COMMANDS, json!({"commands":[{"name":"foreign"}]})).unwrap();
        assert_eq!(sink.with_dom(|dom| visible_commands(dom, Some("antigravity"))), None);
    }

    #[test]
    fn projects_updates_from_both_omp_command_wire_shapes() {
        let (sink, mut mapper) = omp_preview_fixture();
        let commands = |harness| sink.with_dom(|dom| visible_commands(dom, harness));
        let first = json!([
            {"name":"skill:Docs/write","description":"Write docs","aliases":["Write","write-docs"]},
            {"name":"resume"}, {"name":"branch"}
        ]);
        omp_frame(&sink, &mut mapper, 2, json!({"type":"available_commands_update","commands":first}));
        assert_eq!(commands(Some(HARNESS)), Some(first));
        assert_eq!(commands(None), None, "history is not a live command source");
        assert_eq!(commands(Some("acp")), None);

        omp_frame(&sink, &mut mapper, 3, json!({"type":"available_commands_update","availableCommands":[
            {"name":"/MiXeD","description":7,"aliases":["Raw",7],"internal":true},
            {"aliases":["alias-without-a-name"]}
        ]}));
        assert_eq!(commands(Some(HARNESS)), Some(json!([{"name":"/MiXeD","aliases":["Raw"]}])));
        omp_frame(&sink, &mut mapper, 4, json!({"type":"available_commands_update","availableCommands":[{"name":"new"}]}));
        assert_eq!(commands(Some(HARNESS)), Some(json!([{"name":"new"}])));
        omp_frame(&sink, &mut mapper, 5, json!({"type":"available_commands_update","availableCommands":[]}));
        assert_eq!(commands(Some(HARNESS)), Some(json!([])));
    }

    #[test]
    fn does_not_project_stale_or_foreign_omp_command_advertisements() {
        let (sink, mut mapper) = omp_preview_fixture();
        let writer = DomWriter::new(&sink);
        let commands = || sink.with_dom(|dom| visible_commands(dom, Some(HARNESS)));
        let frame = json!({"type":"available_commands_update","commands":[{"name":"old"}]});
        omp_frame(&sink, &mut mapper, 2, frame.clone());
        assert_eq!(commands(), Some(json!([{"name":"old"}])));

        let (root, since) = sink.with_dom(|dom| (dom.root().unwrap().id, dom.next_id()));
        writer.set(root, COMMANDS_SINCE, since).unwrap();
        assert_eq!(commands(), None, "a rebound session must advertise again");
        omp_frame(&sink, &mut omgui_app_node::omp_transcript(root), 3, frame);
        assert_eq!(commands(), Some(json!([{"name":"old"}])));

        use omgui_journal::commands::COMMANDS;
        writer.ext(root, "acp", COMMANDS, json!({"commands":[{"name":"foreign"}]})).unwrap();
        assert_eq!(commands(), None, "a foreign update cannot revive the prior list");
        writer.ext(root, HARNESS, COMMANDS, "{not json").unwrap();
        assert_eq!(commands(), None, "a malformed update invalidates the inventory");
        writer.set(root, attr::HARNESS, "acp").unwrap();
        writer.ext(root, HARNESS, COMMANDS, json!({"commands":[{"name":"wrong-root"}]})).unwrap();
        assert_eq!(commands(), None);
    }

    #[test]
    fn projects_commands_advertised_by_an_acp_session() {
        for harness in ["acp", "antigravity"] {
            let (sink, root) = session_fixture(harness);
            let writer = DomWriter::new(&sink);
            let commands = |binding: &str| sink.with_dom(|dom| visible_commands(dom, Some(binding)));
            assert_eq!(commands("antigravity"), None, "{harness}: nothing is advertised yet");

            writer.ext(root, "acp", "available_commands_update", json!({"availableCommands":[
                {"name":"modern-web-guidance","description":"Modern web guidance","input":{"hint":"url"}},
                {"name":"chrome-extensions"},
                {"description":"an advertisement without a name"}
            ]})).unwrap();
            assert_eq!(commands("antigravity"), Some(json!([
                {"name":"modern-web-guidance","description":"Modern web guidance"},
                {"name":"chrome-extensions"}
            ])), "{harness}");
            assert_eq!(commands("acp"), commands("antigravity"), "{harness}");
            assert_eq!(sink.with_dom(|dom| visible_commands(dom, None)), None, "{harness}: history is not a live command source");

            writer.ext(root, "acp", "available_commands_update", json!({"availableCommands":[{"name":"chrome-extensions"}]})).unwrap();
            assert_eq!(commands("antigravity"), Some(json!([{"name":"chrome-extensions"}])), "{harness}: a later update replaces the list");
            writer.ext(root, "acp", "available_commands_update", json!({"availableCommands":[]})).unwrap();
            assert_eq!(commands("antigravity"), Some(json!([])), "{harness}: an empty advertisement clears the list");
            writer.ext(root, "acp", "available_commands_update", "{not json").unwrap();
            assert_eq!(commands("antigravity"), None, "{harness}: a malformed update invalidates the inventory");
        }

        let (sink, root) = session_fixture("claude");
        let writer = DomWriter::new(&sink);
        writer.ext(root, "acp", "available_commands_update", json!({"availableCommands":[{"name":"resume"}]})).unwrap();
        assert_eq!(sink.with_dom(|dom| visible_commands(dom, Some("claude"))), None, "a protocol without ACP advertisements reads nothing");
    }

    fn preview_frames() -> impl FnMut(i64, Value) -> Value {
        let (sink, mut mapper) = omp_preview_fixture();
        move |at, value| omp_frame(&sink, &mut mapper, at, value)
    }

    fn start_bash(id: &str, command: &str) -> Value {
        json!({"type":"tool_execution_start","toolCallId":id,"toolName":"bash","args":{"command":command}})
    }

    fn partial_output(id: &str, name: &str, text: &str) -> Value {
        json!({"type":"tool_execution_update","toolCallId":id,"toolName":name,
            "partialResult":{"content":[{"type":"text","text":text}]}
        })
    }

    fn rejected_bash() -> Value {
        json!({
            "type":"tool_execution_end","toolCallId":"cmd","isError":true,
            "result":{"content":[{"type":"text","text":"The tool call was rejected."}]}
        })
    }

    fn executed_command(command: &str, status: &str, output: &str, start: i64, duration: Option<i64>) -> Value {
        json!({
            "kind":"command","label":format!("Ran {command}"),"status":status,"durationMs":duration,
            "preview":{"kind":"command","input":command,"output":output,"startedAt":start}
        })
    }

    fn pending_tool(index: u32, id: &str, name: &str) -> Value {
        tool_block(index, "toolcall_start", json!({
            "block":{"id":id,"name":name,"arguments":{},"type":"toolCall"}
        }))
    }

    fn tool_delta(index: u32, text: &str) -> Value {
        tool_block(index, "toolcall_delta", json!({"delta":text}))
    }

    fn tool_block(index: u32, kind: &str, fields: Value) -> Value {
        let mut event = fields;
        event["type"] = kind.into();
        event["contentIndex"] = index.into();
        json!({"type":"message_update","messageId":"m1","message":{"role":"assistant"},"assistantMessageEvent":event})
    }

    #[test]
    fn omp_live_preview_streams_command_snapshots_on_the_call_and_settles_with_real_duration() {
        let mut frame = preview_frames();
        let pending = frame(10, pending_tool(0, "cmd", "bash"));
        let id = &pending["messages"][0]["id"];
        let started = frame(250, start_bash("cmd", "printf 'one\\ntwo\\n'"));
        assert_eq!(&started["messages"][0]["id"], id);
        assert_eq!(started["messages"][0]["activity"], executed_command("printf 'one\\ntwo\\n'", "running", "", 250, None));
        for (at, output) in [(400, "one\n"), (900, "one\ntwo\n")] {
            let tick = frame(at, partial_output("cmd", "bash", output));
            assert_eq!(tick["messages"].as_array().unwrap().len(), 1);
            assert_eq!(tick["messages"][0]["activity"]["preview"]["output"], output);
            assert_eq!(tick["messages"][0]["activity"]["preview"]["startedAt"], 250);
        }
        let finished = frame(1_250, json!({"type":"tool_execution_end","toolCallId":"cmd","toolName":"bash",
            "result":{"content":[{"type":"text","text":"two\n"}]}
        }));
        assert_eq!(&finished["messages"][0]["id"], id);
        assert_eq!(finished["messages"][0]["activity"]["durationMs"], 1_000);
        assert_eq!(finished["messages"][0]["activity"]["status"], "done");
        assert_eq!(finished["messages"][0]["activity"]["preview"]["output"], "two\n");
    }

    fn omp_bash_approval(sink: &MemorySink, mapper: &mut impl Transcript) -> Value {
        omp_frame(sink, mapper, 100, start_bash("cmd", "pwd"));
        omp_frame(sink, mapper, 120, json!({
            "type":"extension_ui_request","id":"approval","method":"select",
            "title":"Allow tool: bash\nArguments: {\"command\":\"pwd\"}",
            "options":["Approve Once","Deny"]
        }))
    }

    fn answer_omp_approval(sink: &MemorySink, mapper: &mut impl Transcript, waiting: &Value, choice: &str, by: &str) -> Value {
        let id = NodeId(waiting["decisions"][0]["id"].as_str().unwrap().parse().unwrap());
        let reply = omgui_harness_api::Answer { values: vec![choice.into()], by: by.into(), reason: None };
        mapper.answer(id, &reply, &DomWriter::new(sink).at(200));
        sink.with_dom(project)
    }

    fn unstarted_command(command: &str, status: &str) -> Value {
        json!({
            "kind":"command","label":format!("Command: {command}"),"status":status,"durationMs":null,
            "preview":{"kind":"command","input":command,"output":""}
        })
    }

    #[test]
    fn omp_approval_waits_without_an_execution_clock_and_denial_survives_tool_end() {
        const OWNER_NODE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        for (by, display) in [("reviewer", "reviewer"), (OWNER_NODE, "the session owner")] {
            let (sink, mut mapper) = omp_preview_fixture();
            let root = sink.with_dom(|dom| dom.root().unwrap().id);
            DomWriter::new(&sink).at(1).set(root, attr::NODE, OWNER_NODE).unwrap();
            let waiting = omp_bash_approval(&sink, &mut mapper);
            assert_eq!(waiting["messages"][0]["activity"], unstarted_command("pwd", "awaiting-approval"));
            assert!(waiting.get("composerActivity").is_none());

            let denied = answer_omp_approval(&sink, &mut mapper, &waiting, answer::DENY, by);
            assert_eq!(sink.with_dom(preview), tail(denied["messages"].clone()));
            assert_eq!(denied["decisions"], json!([]));
            assert!(denied.get("composerActivity").is_none());
            assert_eq!(denied["messages"][0]["id"], waiting["messages"][0]["id"]);
            assert_eq!(denied["messages"][0]["activity"], json!({
                "kind":"command","label":"Command: pwd","status":"denied","durationMs":null
            }));
            let detail = denied["messages"][0]["text"].as_str().unwrap();
            assert!(detail.ends_with(format!("Denied by {display} — not run").as_str()));
            assert!(!detail.contains(OWNER_NODE));

            let settled = omp_frame(&sink, &mut mapper, 450, rejected_bash());
            assert_eq!(settled["messages"], denied["messages"]);
        }
    }

    #[test]
    fn omp_allowed_command_projects_its_actual_output_and_timing() {
        let (sink, mut mapper) = omp_preview_fixture();
        let waiting = omp_bash_approval(&sink, &mut mapper);
        let allowed = answer_omp_approval(&sink, &mut mapper, &waiting, answer::ALLOW_ONCE, "reviewer");
        assert_eq!(allowed["messages"][0]["activity"]["status"], "running");
        let settled = omp_frame(&sink, &mut mapper, 450, json!({
            "type":"tool_execution_end","toolCallId":"cmd",
            "result":{"content":[{"type":"text","text":"/workspace\n"}]}
        }));
        assert_eq!(settled["messages"][0]["activity"], executed_command("pwd", "done", "/workspace\n", 100, Some(350)));
    }

    #[test]
    fn latest_linked_approval_and_not_tool_text_determines_which_call_was_denied() {
        let (sink, _, turn) = turn_fixture("omp", TurnStatus::Running);
        let w = DomWriter::new(&sink).at(1);
        let make_call = || {
            let call = call(w, turn, "bash", [(attr::STATUS, CallStatus::Running.into()), (attr::STARTED, 20i64.into())]);
            w.insert(call, ElementKind::Input, [(attr::FORMAT, "text")], "cat notes.txt").unwrap();
            call
        };
        let approved = make_call();
        let unassociated = make_call();
        let denied_attrs = [
            (attr::KIND, Attr::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Answered.into()),
            (attr::ANSWER, vec![answer::DENY.to_owned()].into()), (attr::TITLE, "Allow tool: bash".into()),
        ];
        w.insert(turn, ElementKind::Decision, denied_attrs.clone().into_iter().chain([(attr::CALL, approved.into())]), "").unwrap();
        w.insert(turn, ElementKind::Decision, denied_attrs, "").unwrap();
        let latest = w.insert(approved, ElementKind::Decision, [
            (attr::KIND, Attr::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Waiting.into()),
        ], "").unwrap();
        let waiting = sink.with_dom(project);
        assert_eq!(waiting["messages"][0]["activity"]["status"], "awaiting-approval");
        assert_eq!(waiting["messages"][1]["activity"]["status"], "running");

        w.at(25).answer(latest, vec![answer::ALLOW_ONCE.to_owned()], "reviewer", None).unwrap();
        for call in [approved, unassociated] {
            w.at(50).close(call, CallStatus::Error).unwrap();
            w.insert(call, ElementKind::Result, [(attr::IS_ERROR, true)], "permission denied").unwrap();
        }
        let failed = sink.with_dom(project);
        for (index, call) in [approved, unassociated].into_iter().enumerate() {
            let row = &failed["messages"][index];
            assert_eq!(row["id"], call.to_string());
            assert_eq!(row["activity"], executed_command("cat notes.txt", "error", "permission denied", 20, Some(30)));
        }
    }

    #[test]
    fn omp_ambiguous_approval_keeps_unconfirmed_calls_neutral() {
        let (sink, mut mapper) = omp_preview_fixture();
        omp_frame(&sink, &mut mapper, 80, start_bash("confirmed", "pwd -P"));
        let waiting = omp_bash_approval(&sink, &mut mapper);
        assert_eq!(waiting["decisions"].as_array().unwrap().len(), 1);
        assert!(waiting.get("composerActivity").is_none());
        for (index, command) in ["pwd -P", "pwd"].into_iter().enumerate() {
            assert_eq!(waiting["messages"][index]["activity"], unstarted_command(command, "pending"));
        }
        answer_omp_approval(&sink, &mut mapper, &waiting, answer::DENY, "reviewer");
        let failed = omp_frame(&sink, &mut mapper, 250, rejected_bash());
        assert_eq!(failed["messages"][1]["activity"], unstarted_command("pwd", "error"));
        assert!(!failed["messages"][1]["text"].as_str().unwrap().contains("reviewer"));
        let ran = omp_frame(&sink, &mut mapper, 400, partial_output("confirmed", "bash", "/work\n"));
        assert_eq!(ran["messages"][0]["activity"], executed_command("pwd -P", "running", "/work\n", 80, None));
    }

    #[test]
    fn omp2_cancelled_command_without_start_time_keeps_recorded_output() {
        let (sink, _, turn) = turn_fixture("omp2", TurnStatus::Cancelled);
        let w = DomWriter::new(&sink).at(1);
        let call = call(w, turn, "bash", [(attr::STATUS, CallStatus::Cancelled.into())]);
        w.insert(call, ElementKind::Input, [(attr::FORMAT, "text")], "printf ok").unwrap();
        w.insert(call, ElementKind::Result, [(attr::IS_ERROR, false)], "ok").unwrap();
        assert_eq!(sink.with_dom(project)["messages"][0]["activity"], json!({
            "kind":"command","label":"Ran printf ok","status":"cancelled","durationMs":null,
            "preview":{"kind":"command","input":"printf ok","output":"ok"}
        }));
    }

    #[test]
    fn omp_interruption_before_approval_or_execution_does_not_claim_commands_ran() {
        let (sink, mut mapper) = omp_preview_fixture();
        omp_bash_approval(&sink, &mut mapper);
        omp_frame(&sink, &mut mapper, 130, pending_tool(0, "unfinished", "bash"));
        let pending = omp_frame(&sink, &mut mapper, 140, tool_delta(0, "{\"command\":\"p"));
        assert_eq!(pending["messages"][1]["activity"], unstarted_command("p", "pending"));

        let cancelled = omp_frame(&sink, &mut mapper, 150, json!({
            "type":"prompt_result","agentInvoked":true,"status":"aborted"
        }));
        assert_eq!(cancelled["decisions"], json!([]));
        for (index, command) in ["pwd", "p"].into_iter().enumerate() {
            assert_eq!(cancelled["messages"][index]["activity"], unstarted_command(command, "cancelled"));
        }
    }

    #[test]
    fn omp_live_preview_decodes_incomplete_write_arguments_without_starting_the_clock() {
        let mut frame = preview_frames();
        frame(10, tool_block(0, "toolcall_start", json!({
            "partial":{"content":[{"id":"write","name":"write","arguments":{},"type":"toolCall"}]}
        })));
        let pending = frame(20, tool_delta(0, r#"{"path":"notes.txt","content":"draft\uD83D"#));
        assert_eq!(pending["messages"][0]["activity"], json!({
            "kind":"file","label":"Wrote notes.txt","status":"pending","durationMs":null,
            "preview":{"kind":"write","input":"draft","output":"","path":"notes.txt"}
        }));
        let next = frame(30, tool_delta(0, r#"\uDE80\nrow"#));
        assert_eq!(next["messages"][0]["activity"]["preview"]["input"], "draft🚀\nrow");
        let finalized = frame(40, tool_block(0, "toolcall_end", json!({
            "toolCall":{"id":"write","name":"write","arguments":{"path":"notes.txt","content":"ready 🚀\n"},"type":"toolCall"}
        })));
        assert_eq!(finalized["messages"][0]["activity"]["preview"]["input"], "ready 🚀\n");
        assert!(finalized["messages"][0]["activity"]["preview"].get("startedAt").is_none());
        frame(80, json!({"type":"tool_execution_start","toolCallId":"write","toolName":"write",
            "intent":"Save the notes","args":{"path":"notes.txt","content":"ready 🚀\n"}
        }));
        let writing = frame(90, partial_output("write", "write", "Writing 11 bytes to notes.txt..."));
        assert_eq!(writing["messages"][0]["activity"]["label"], "Wrote Save the notes");
        assert_eq!(&writing["messages"][0]["id"], &pending["messages"][0]["id"]);
        assert_eq!(writing["messages"][0]["activity"]["preview"], json!({
            "kind":"write","input":"ready 🚀\n","output":"Writing 11 bytes to notes.txt...","path":"notes.txt","startedAt":80
        }));
    }

    #[test]
    fn omp_live_preview_shows_edit_diff_frames_and_stops_abandoned_pending_calls() {
        let mut frame = preview_frames();
        frame(10, tool_block(0, "toolcall_start", json!({
            "block":{"id":"edit","name":"edit","arguments":{},"type":"toolCall","customWireName":"apply_patch"}
        })));
        let input = "[notes.txt#ABCD]\nPUT 1.=1:\n+new\n";
        frame(20, tool_delta(0, input));
        let updating = frame(25, json!({"type":"tool_stream_update","toolCallId":"edit","toolName":"edit",
            "update":{"streaming":true,"files":[{"path":"notes.txt","diff":"-old\n+new"}]}
        }));
        assert_eq!(updating["messages"][0]["activity"]["preview"], json!({
            "kind":"edit","input":input,"output":"-old\n+new","path":"notes.txt"
        }));
        frame(30, tool_block(0, "toolcall_end", json!({
            "toolCall":{"id":"edit","name":"edit","arguments":{"input":input},"type":"toolCall"}
        })));
        frame(40, json!({"type":"tool_execution_start","toolCallId":"edit","toolName":"edit","args":{"input":input}}));
        let result = frame(50, json!({"type":"tool_execution_end","toolCallId":"edit","toolName":"edit",
            "result":{"content":[{"type":"text","text":"Patched notes.txt"}],"details":{"diff":"@@ -1 +1 @@\n-old\n+new"}}
        }));
        assert_eq!(result["messages"][0]["activity"]["preview"]["output"], "@@ -1 +1 @@\n-old\n+new");
        assert!(result["messages"][0]["text"].as_str().unwrap().contains("Patched notes.txt"));
        frame(60, pending_tool(1, "second", "edit"));
        frame(70, tool_delta(1, r#""+different\nline"#));
        let stopped = frame(80, json!({"type":"prompt_result","agentInvoked":true,"status":"aborted"}));
        assert_eq!(stopped["messages"][1]["activity"]["status"], "cancelled");
        assert_eq!(stopped["messages"][1]["activity"]["durationMs"], Value::Null);
        assert_eq!(stopped["messages"][1]["activity"]["preview"], json!({
            "kind":"edit","input":"+different\nline","output":""
        }));
    }

    #[test]
    fn patch_header_only_names_a_single_target() {
        assert_eq!(single_patch_path("[src/notes#draft.tsx#ABCD]\nPUT >2:\n+new\n[src/notes#draft.tsx#CAFE]"),
            Some("src/notes#draft.tsx"));
        assert_eq!(single_patch_path("--- a/src/old.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-old"), Some("src/old.ts"));
        assert_eq!(single_patch_path("*** Add File: src/new.ts\n+new\n[docs/notes.md#ABCD]\nREM"), None);
    }

    #[test]
    fn projects_current_todos_in_dom_order() {
        let (sink, root, turn) = turn_fixture("claude-code", TurnStatus::Done);
        let w = DomWriter::new(&sink).at(1);
        w.insert(turn, ElementKind::Todo, [(attr::STATE, TodoState::Done)], "Historical todo").unwrap();
        w.insert(root, ElementKind::Todo, [(attr::ORIGIN, "app")], "Application plan").unwrap();
        assert!(sink.with_dom(project).get("todos").is_none());

        w.insert(turn, ElementKind::Todo, [(attr::TODO_SERIES, "task-a")], "Old task revision").unwrap();
        let pending = w.insert(root, ElementKind::Todo, [(attr::ORIGIN, "harness")], "Pending").unwrap();
        let active = w.insert(root, ElementKind::Todo, [
            (attr::ORIGIN, Attr::from("harness")), (attr::STATE, TodoState::InProgress.into()), (attr::PHASE, "Build phase".into()),
        ], "In progress").unwrap();
        let blocked = w.insert(turn, ElementKind::Todo, [
            (attr::TODO_SERIES, Attr::from("task-b")), (attr::STATE, TodoState::Blocked.into()),
        ], "Blocked").unwrap();
        let next = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "").unwrap();
        let done = w.insert(next, ElementKind::Todo, [
            (attr::TODO_SERIES, Attr::from("task-a")), (attr::STATE, TodoState::Done.into()),
        ], "Revised task").unwrap();
        let cancelled = w.insert(root, ElementKind::Todo, [
            (attr::ORIGIN, Attr::from("harness")), (attr::STATE, TodoState::Cancelled.into()),
        ], "Cancelled").unwrap();

        let view = sink.with_dom(project);
        assert_eq!(view["todos"], json!([
            {"id":blocked.to_string(), "text":"Blocked", "state":"blocked"},
            {"id":pending.to_string(), "text":"Pending", "state":"pending"},
            {"id":active.to_string(), "text":"In progress", "state":"in_progress", "phase":"Build phase"},
            {"id":done.to_string(), "text":"Revised task", "state":"done"},
            {"id":cancelled.to_string(), "text":"Cancelled", "state":"cancelled"},
        ]));
        assert_eq!(view["messages"], json!([]));
    }

    fn retry(w: DomWriter<'_>, parent: NodeId, text: &str) -> NodeId {
        w.insert(parent, ElementKind::Message, [
            (attr::ROLE, Attr::from(Role::System)), (attr::BY, "retry".into()), (attr::STATUS, MessageStatus::Streaming.into()),
        ], text).unwrap()
    }

    #[test]
    fn composer_activity_tracks_active_turn_signals_without_reusing_history() {
        let (sink, root, turn) = turn_fixture("omp", TurnStatus::Running);
        let w = DomWriter::new(&sink).at(1);
        chat(w, turn, Role::Assistant, "Retrying in 5s");
        let thought = w.insert(turn, ElementKind::Message, [
            (attr::ROLE, Attr::from(Role::Assistant)), (attr::KIND, "thinking".into()), (attr::STATUS, MessageStatus::Streaming.into()),
        ], "").unwrap();
        call(w, turn, "bash", [(attr::STATUS, "pending".into())]);
        let activity = || sink.with_dom(project)["composerActivity"].clone();
        assert_eq!(activity(), json!({"kind":"thinking"}));

        let tool = call(w, turn, "read", [(attr::STATUS, "running".into())]);
        assert_eq!(activity(), json!({"kind":"tool", "detail":"read"}));

        let retry = retry(w, turn, "Retrying (2/3) in 1s: HTTP 503");
        assert_eq!(activity(), json!({"kind":"retry","detail":"(2/3) in 1s: HTTP 503"}));
        w.set(retry, attr::STATUS, MessageStatus::Done).unwrap();
        assert_eq!(activity(), json!({"kind":"tool", "detail":"read"}));
        w.set(tool, attr::STATUS, CallStatus::Error).unwrap();
        assert_eq!(activity(), json!({"kind":"thinking"}));

        w.set(turn, attr::STATUS, TurnStatus::Cancelled).unwrap();
        w.append(thought, "Unfinished thought").unwrap();
        let next = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "").unwrap();
        assert!(activity().is_null());

        let retry = w.ext(next, "codex", "retry", "Connection reset\nUnderlying diagnostics").unwrap();
        assert_eq!(activity(), json!({"kind":"retry","detail":"Connection reset"}));
        w.remove(retry).unwrap();
        assert!(activity().is_null());
    }

    #[test]
    fn root_retry_is_visible_until_the_harness_settles_it() {
        let (sink, root) = session_fixture("omp");
        let w = DomWriter::new(&sink).at(1);
        let retry = retry(w, root, "Retrying (1/3) in 1s: Unavailable");
        let view = sink.with_dom(project);
        assert_eq!(view["working"], true);
        assert_eq!(view["composerActivity"], json!({"kind":"retry","detail":"(1/3) in 1s: Unavailable"}));

        w.set(retry, attr::STATUS, MessageStatus::Done).unwrap();
        let view = sink.with_dom(project);
        assert_eq!(view["working"], false);
        assert!(view.get("composerActivity").is_none());
    }

    #[test]
    fn historical_images_keep_their_labels_without_exposing_paths() {
        let (sink, _, turn) = turn_fixture("omp", TurnStatus::Done);
        let w = DomWriter::new(&sink).at(1);
        let legacy = omgui_harness_api::Prompt {
            editor_files: DraftAttachments { images: [(7, "/private/image.png".into())].into(), ..Default::default() },
            ..Default::default()
        };
        let user = w.commit(legacy.journal_message(turn, [(attr::ROLE, Role::User)]).unwrap()).unwrap();
        let literal = chat(w, turn, Role::User, "Type [Image #8] literally");
        let imported = w.insert(turn, ElementKind::Message, [
            (attr::ROLE, Attr::from(Role::User.as_str())),
            (omgui_core_api::schema::native_attr::OMP_ENTRY,
                r#"{"message":{"content":[{"type":"image","data":"private"},{"type":"image","url":"https://example.invalid/"}]}}"#.into()),
        ], "").unwrap();
        let messages = sink.with_dom(project)["messages"].take();
        assert_eq!(sink.with_dom(preview), tail(messages.clone()));
        assert_eq!(messages, json!([
            {"id":user.to_string(), "role":"user", "text":"", "images":[{"key":null,"label":"Image 7"}]},
            {"id":literal.to_string(), "role":"user", "text":"Type [Image #8] literally"},
            {"id":imported.to_string(), "role":"user", "text":"", "images":[{"key":null,"label":"Image 1"},{"key":null,"label":"Image 2"}]},
        ]));
    }

    #[test]
    fn empty_journal_has_no_live_state() {
        assert_eq!(project(&Dom::new()), json!({"messages": [], "status": "", "working": false, "decisions": []}));
    }

    fn tail(messages: Value) -> Value {
        let Value::Array(messages) = messages else { unreachable!() };
        tail_lines(messages.into_iter(), PREVIEW_LINES)
    }

    #[test]
    fn preview_keeps_the_last_five_lines_across_messages_in_reading_order() {
        assert_eq!(tail(json!([
            {"id":"1", "role":"user", "text":"old\r\none\r\ntwo\r\n", "images":[{"key":null, "label":"Image 1"}]},
            {"id":"2", "role":"assistant", "text":"three\n\nfive\n"},
            {"id":"3", "role":"assistant", "text":""},
        ])), json!([
            {"id":"1", "role":"user", "text":"one\ntwo"},
            {"id":"2", "role":"assistant", "text":"three\n\nfive"},
        ]));
        assert_eq!(tail(json!([{"id":"1", "role":"assistant", "text":"old\n1\n2\n3\n4\r\n5\r"}])),
            json!([{"id":"1", "role":"assistant", "text":"1\n2\n3\n4\n5"}]));
        assert_eq!(tail(json!([{"id":"1", "role":"assistant", "text":"\n"}])), json!([{"id":"1", "role":"assistant", "text":""}]));
        assert_eq!(tail(json!([])), json!([]));
    }

    #[test]
    fn preview_labels_textless_activity_and_keeps_tool_disclosures_on_one_line() {
        assert_eq!(tail(json!([
            {"id":"1", "role":"user", "text":"Check the build"},
            {"id":"2", "role":"tool", "text":"", "activity":{"kind":"command", "label":"npm run build", "status":"running", "durationMs":null}},
            {"id":"3", "role":"reasoning", "text":"", "activity":{"kind":"thought", "label":"Thought", "status":null, "durationMs":null}},
        ])), json!([
            {"id":"1", "role":"user", "text":"Check the build"},
            {"id":"2", "role":"tool", "text":"npm run build"},
            {"id":"3", "role":"reasoning", "text":"Thought"},
        ]));
        let search = json!({"id":"search", "role":"tool", "text":"one\ntwo\nthree\nfour\nfive\nsix",
            "activity":{"kind":"search", "label":"Search files", "status":"streaming", "durationMs":null}});
        assert_eq!(tail(json!([{"id":"before", "role":"assistant", "text":"old\nkeep\nthese\nfour\nlines"}, search])),
            json!([{"id":"before", "role":"assistant", "text":"keep\nthese\nfour\nlines"}, search]));
    }

    #[test]
    fn preview_keeps_command_edit_and_write_disclosures_inspectable() {
        let tools: Vec<Value> = [
            json!({"kind":"command", "input":"npm test", "output":"running\nok"}),
            json!({"kind":"edit", "path":"main.ts", "input":"-old\n+new", "output":"Patched main.ts"}),
            json!({"kind":"write", "path":"log.txt", "input":"one\ntwo", "output":"Saved log.txt"}),
        ].into_iter().map(|preview| {
            let kind = preview["kind"].as_str().unwrap().to_owned();
            json!({"id":kind, "role":"tool", "text":format!("{}\n{}", preview["input"].as_str().unwrap(), preview["output"].as_str().unwrap()),
                "activity":{"kind":if kind == "command" { "command" } else { "file" }, "label":kind, "status":"done", "durationMs":10,
                    "fullOutput":{"session":"s", "call":"1"}, "preview":preview}})
        }).collect();
        let mut messages = vec![json!({"id":"before", "role":"assistant", "text":"old\nkeep this"})];
        messages.extend(tools.iter().cloned());
        messages.push(json!({"id":"after", "role":"assistant", "text":"Done"}));
        let mut expected = vec![json!({"id":"before", "role":"assistant", "text":"keep this"})];
        expected.extend(tools.into_iter().map(|mut tool| { tool["text"] = json!(""); tool }));
        expected.push(json!({"id":"after", "role":"assistant", "text":"Done"}));
        assert_eq!(tail(Value::Array(messages)), Value::Array(expected));
    }

    #[test]
    fn preview_carries_only_the_tail_of_a_journal() {
        let (sink, _, turn) = turn_fixture("omp", TurnStatus::Running);
        let w = DomWriter::new(&sink).at(1);
        let user = chat(w, turn, Role::User, "earlier line\n".repeat(200));
        let call = failed_inspection(w, turn);
        let answer = chat(w, turn, Role::Assistant, "It failed.\r\nRetrying\n");
        let (full, preview) = sink.with_dom(|dom| (project(dom), preview(dom)));
        assert_eq!(preview, tail(full["messages"].clone()));
        assert_eq!(preview, json!([
            {"id":user.to_string(), "role":"user", "text":"earlier line\nearlier line"},
            {"id":call.to_string(), "role":"tool", "text":"", "activity":{"kind":"command", "label":"Ran inspect", "status":"error", "durationMs":null,
                "preview":{"kind":"command", "input":"inspect", "output":"permission denied"}}},
            {"id":answer.to_string(), "role":"assistant", "text":"It failed.\nRetrying"},
        ]));
        let (full, preview) = (full.to_string().len(), preview.to_string().len());
        eprintln!("transcript payload: full {full} bytes, preview {preview} bytes");
        assert!(preview * 10 < full, "preview {preview} bytes, full transcript {full} bytes");
    }

    #[test]
    fn omp_bash_styled_output_drives_transcript_preview_while_preserving_plain_text() {
        let (sink, mut mapper) = omp_preview_fixture();
        let plain = "GREEN\nRED\n\nCommand exited with code 9";
        let styled = "\x1b[32mGREEN\x1b[0m\n\x1b[31mRED\x1b[0m\n\nCommand exited with code 9";
        omp_frame(&sink, &mut mapper, 10, start_bash("cmd", "printf colors"));
        let live = omp_frame(&sink, &mut mapper, 20, json!({
            "type": "tool_execution_update",
            "toolCallId": "cmd",
            "toolName": "bash",
            "partialResult": {
                "content": [{"type": "text", "text": "GREEN\n"}],
                "details": {"trace": {"history": [{"kind": "Output", "fd": 1, "text": "\x1b[32mGREEN\x1b[0m\n"}]}}
            }
        }));
        assert_eq!(live["messages"][0]["activity"]["preview"]["output"], "GREEN\n");
        let done = omp_frame(&sink, &mut mapper, 30, json!({
            "type": "tool_execution_end",
            "toolCallId": "cmd",
            "toolName": "bash",
            "isError": true,
            "result": {
                "content": [{"type": "text", "text": plain}],
                "details": {"trace": {"history": [
                    {"kind": "Output", "fd": 1, "text": "\x1b[32mGREEN\x1b[0m\n"},
                    {"kind": "Output", "fd": 2, "text": "\x1b[31mRED\x1b[0m\n"}
                ]}}
            }
        }));
        assert_eq!(done["messages"][0]["activity"]["preview"]["output"], styled);
        assert_eq!(done["messages"][0]["text"], format!("bash\n\nInput:\n{{\"command\":\"printf colors\"}}\n\nError:\n{plain}"));
        let preview_view = sink.with_dom(preview);
        assert_eq!(preview_view[0]["activity"]["preview"]["output"], styled);
    }

    #[test]
    fn standalone_shell_job_uses_styled_output_for_preview_and_plain_for_text() {
        let (sink, root) = session_fixture("omp");
        let w = DomWriter::new(&sink).at(1);
        let plain = "ok";
        let styled = "\x1b[32mok\x1b[0m";
        let job = w.insert(root, ElementKind::Job, [
            (attr::KIND, Attr::from(JobKind::Shell)),
            (attr::COMMAND, "echo ok".into()),
            (attr::STATUS, JobStatus::Done.into()),
            (native_attr::OMP_STYLED_OUTPUT, styled.into()),
        ], plain).unwrap();
        let rows = sink.with_dom(project)["messages"].take();
        assert_eq!(rows[0]["id"], job.to_string());
        assert_eq!(rows[0]["text"], "echo ok\n\nok");
        assert_eq!(rows[0]["activity"]["preview"]["output"], styled);
    }
}
