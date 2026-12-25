pub mod workspace;
pub mod hooks;
pub mod decision;
pub mod library;
pub mod services;
pub mod plan;
pub mod rewind;

use library::Library;
use std::fmt::Write;
use omgui_base_api::Summarize;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_harness_api::{Capabilities, Feature, ModelSelection, ModelSwitch, SessionState};
use omgui_core_api::{Dom, Draft, ElementKind, Node, PatchSink, Value, attr};
use omgui_core_api::NodeId;
use omgui_settings_api::selector::Selector;
use omgui_util_api::error::{Errc, Error, Result, fail};

fn no_session() -> Error {
    omgui_util_api::error::err(Errc::NotFound, "session DOM has no root")
}

fn session_id(dom: &Dom) -> Result<&str> {
    dom.root().and_then(|node| node.str_attr(attr::ID)).ok_or_else(no_session)
}

fn append_context(config: &mut SessionConfig) -> &mut String {
    let context = config.context.get_or_insert_with(String::new);
    if !context.is_empty() { context.push_str("\n\n"); }
    context
}

fn translated_history(dom: &Dom) -> Result<String> {
    let session = dom.root().ok_or_else(no_session)?;
    let mut summaries = std::collections::HashMap::new();
    for node in dom.children_of_kind(session.id, ElementKind::Compaction) {
        let mut ids = node.attr(attr::COVERS).and_then(Value::as_list).unwrap_or_default().iter()
            .filter_map(|id| u64::try_from(id.as_int()?).ok()).map(NodeId).filter(|id| dom.contains(*id));
        if let Some(first) = ids.next() { summaries.insert(first, Some(node.text.as_str())); }
        for id in ids { summaries.entry(id).or_insert(None); }
    }
    let mut history = String::new();
    for node in dom.children(session.id) {
        let summary = summaries.get(&node.id);
        if let Some(Some(text)) = summary {
            let _ = write!(history, "Summary of earlier turns:\n{text}\n\n");
        } else if node.kind == ElementKind::Turn && summary.is_none() {
            push_turn(dom, node, &mut history);
            history.push('\n');
        }
    }
    Ok(history)
}

fn push_denial(node: &Node, out: &mut String) {
    let answered = node.str_attr(attr::STATUS) == Some(omgui_core_api::DecisionStatus::Answered.as_str());
    let denied = node.attr(attr::ANSWER).is_some_and(|value| value.str_items().any(|answer| answer == omgui_core_api::answer::DENY));
    if !answered || !denied || node.str_attr(attr::BY) == Some(decision::TIMEOUT_BY) { return; }
    let title = node.str_attr(attr::TITLE).map(str::trim).filter(|title| !title.is_empty()).unwrap_or("action");
    let _ = writeln!(out, "user denied: {title}");
}

fn push_turn(dom: &Dom, turn: &Node, out: &mut String) {
    for item in dom.children(turn.id) {
        match item.kind {
            ElementKind::Message if !item.is_thinking() => {
                let who = item.str_attr(attr::BY).filter(|by| *by == hooks::ADVISOR).or(item.str_attr(attr::ROLE)).unwrap_or("message");
                let _ = writeln!(out, "{who}: {}", item.text);
            }
            ElementKind::Decision => {
                push_denial(item, out);
            }
            ElementKind::Call => {
                let _ = writeln!(out, "tool {}:", item.str_attr(attr::TOOL).unwrap_or("unknown"));
                for part in dom.children(item.id) {
                    if part.kind == ElementKind::Decision {
                        push_denial(part, out);
                        continue;
                    }
                    let _ = writeln!(out, "{}: {}", part.kind.as_str(), part.text);
                }
            }
            _ => {}
        }
    }
}

const HISTORY_HEADING: &str = "The conversation so far, continued from an earlier session. Treat it as your own \
history and carry on from where it ends:";

async fn start_linked(adapter: &dyn Adapter, library: &Library, mut config: SessionConfig, history: &str, parent: &str, seq: u64) -> Result<Box<dyn HarnessSession>> {
    let _ = write!(append_context(&mut config), "{HISTORY_HEADING}\n\n{history}");
    let sink = library.create(&config.session_id)?.writer;
    let harness = adapter.start(config, sink.clone()).await?;
    sink.commit(Draft::set(NodeId(1), attr::PARENT_SESSION, parent))?;
    sink.commit(Draft::set(NodeId(1), attr::FORKED_AT, Value::from(seq)))?;
    Ok(harness)
}

pub async fn fork(adapter: &dyn Adapter, library: &Library, source: &Dom, config: SessionConfig) -> Result<Box<dyn HarnessSession>> {
    let (old_id, seq) = (session_id(source)?, source.seq());
    if !adapter.capabilities().has(Feature::Fork) {
        return start_linked(adapter, library, config, &translated_history(source)?, old_id, seq).await;
    }
    let writer = library.fork_with(old_id, seq, &config.session_id, |dom| adapter.prepare_fork(dom))?.writer;
    let dom = writer.with_dom(|dom| dom.root().map(|_| dom.clone())).ok_or_else(no_session)?;
    adapter.fork(config, &dom, writer).await
}

pub struct Compaction<'a> {
    pub running: &'a dyn HarnessSession,
    pub source: &'a Dom,
    pub source_sink: &'a dyn PatchSink,
    pub next: SessionConfig,
    pub smol_model: &'a str,
    pub instructions: Option<&'a str>,
}

fn compaction_prompt(history: &str, instructions: Option<&str>) -> String {
    let mut prompt = String::from(
        "Summarize the conversation below so a new agent session can continue it without the original \
         messages. Keep the user's goals and constraints, decisions made and why, files and commands that \
         matter, the current state of the work and what remains to do. Write plain prose and short lists, \
         no preamble.\n",
    );
    if let Some(instructions) = instructions.map(str::trim).filter(|i| !i.is_empty()) {
        let _ = writeln!(prompt, "\nAlso follow these instructions: {instructions}");
    }
    let _ = writeln!(prompt, "\n<conversation>\n{history}</conversation>\n\nNow write the summary of the conversation above. Do not answer or continue it.");
    prompt
}

pub async fn compact(adapter: &dyn Adapter, library: &Library, summarize: &Summarize, request: Compaction<'_>) -> Result<Option<Box<dyn HarnessSession>>> {
    let Compaction { running, source, source_sink, next, smol_model, instructions } = request;
    Errc::Busy.reject_if(running.state() != SessionState::Idle, "session is not idle")?;
    if adapter.capabilities().has(Feature::Compaction) {
        running.compact(instructions.map(str::to_owned)).await?;
        return Ok(None);
    }
    let summary = summarize(String::new(), compaction_prompt(&translated_history(source)?, instructions)).await?;
    let summary = summary.trim();
    Errc::Protocol.reject_if(summary.is_empty(), "the model returned an empty summary")?;
    let session = source.root().ok_or_else(no_session)?;
    let covers = source.turns().map(|turn| Value::from(turn.id)).collect();
    let attrs = [(attr::COVERS, Value::List(covers)), (attr::MODEL, Value::from(smol_model)), (attr::CREATED, Value::Int(omgui_util_api::time::now_ms()))];
    source_sink.commit(Draft::insert(session.id, ElementKind::Compaction, attrs, summary))?;
    let harness = start_linked(adapter, library, next, summary, session_id(source)?, source.seq()).await?;
    running.shutdown().await?;
    Ok(Some(harness))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleSelected {
    pub model: String,
    pub effort_error: Option<String>,
}

pub fn model_of(candidate: &Selector) -> Result<&str> {
    candidate.model_name().ok_or_else(|| omgui_util_api::error::err(Errc::InvalidArgument, format!("role alias {candidate} cannot be selected as a model")))
}

pub async fn select_role(session: &dyn HarnessSession, capabilities: &Capabilities, sink: &dyn PatchSink, root: NodeId, role: &str, candidates: &[Selector]) -> Result<RoleSelected> {
    match capabilities.model_switch {
        ModelSwitch::Never => return fail(Errc::Unsupported, "the harness does not allow model changes at this point"),
        ModelSwitch::PerTurn if session.state() != SessionState::Idle => return fail(Errc::Busy, "session is not idle"),
        _ => {}
    }
    let mut last = omgui_util_api::error::err(Errc::NotFound, format!("no model is assigned to the {role} role"));
    for selector in candidates {
        let model = match model_of(selector) {
            Ok(model) => model,
            Err(error) => {
                last = error;
                continue;
            }
        };
        if let Err(error) = session.set_model(ModelSelection { model: model.to_owned(), role: Some(role.to_owned()) }).await {
            last = error;
            continue;
        }
        sink.commit(Draft::set(root, attr::MODEL, model))?;
        sink.commit(Draft::set(root, attr::MODEL_ROLE, role))?;
        let mut effort_error = None;
        if let Some(effort) = selector.thinking() {
            match session.set_effort(effort.to_owned()).await {
                Ok(()) => _ = sink.commit(Draft::set(root, attr::EFFORT, effort))?,
                Err(error) => effort_error = Some(format!("{effort} thinking wasn't applied: {error}")),
            }
        }
        return Ok(RoleSelected { model: model.to_owned(), effort_error });
    }
    Err(last)
}
