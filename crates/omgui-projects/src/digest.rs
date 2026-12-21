use crate::Summarizers;
use crate::sessions::{LiveSessions, blocking, is_excluded, session_project};
use crate::settings::FileSettingsStore;
use omgui_journal::todo::latest_todos;
use omgui_core_api::{CallStatus, Dom, Draft, ElementKind as K, JobStatus, Node, Role, TodoState, Value, attr};
use omgui_core_api::NodeId;
use crate::model::{DigestContent, DigestState, FileNote};
use omgui_util_api::error::{Errc, Error, Result};
use omgui_util_api::text::clip;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

const OWN_PATCHES: &str = "x-own_patches";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Digest {
    pub content: DigestContent,
    pub stale: bool,
}

pub(crate) fn digest_node(dom: &Dom) -> Option<(&Node, DigestState)> {
    let node = dom.root()?.children.iter().rev().filter_map(|id| dom.get(*id)).find(|n| n.kind == K::Digest)?;
    let uint = |name| node.int_attr(name).unwrap_or(0).max(0) as u64;
    let stale = node.bool_attr(attr::STALE) == Some(true) || dom.seq() > uint(attr::SOURCE_SEQ).saturating_add(uint(OWN_PATCHES));
    Some((node, if stale { DigestState::Stale } else { DigestState::Fresh }))
}

pub(crate) fn digest_of(dom: &Dom) -> Option<Digest> {
    let (node, state) = digest_node(dom)?;
    let list = |name: &str| node.attr(name).into_iter().flat_map(Value::str_items);
    let pointers = node.attr(attr::POINTERS).and_then(Value::as_list).unwrap_or_default();
    let content = DigestContent {
        summary: node.text.clone(),
        decisions: list(attr::DECISIONS).map(str::to_owned).collect(),
        files: list(attr::FILES).map(FileNote::parse).collect(),
        open_items: list(attr::OPEN_ITEMS).map(str::to_owned).collect(),
        pointers: pointers.iter().filter_map(Value::as_int).map(|id| NodeId(id.max(0) as u64)).collect(),
    };
    Some(Digest { content, stale: state == DigestState::Stale })
}

pub(crate) fn digest_state(dom: &Dom) -> DigestState {
    digest_node(dom).map_or(DigestState::Missing, |(_, state)| state)
}

pub(crate) fn write_drafts(dom: &Dom, content: DigestContent, model: Option<&str>, created: i64) -> Vec<Draft> {
    let Some(root) = dom.root() else { return Vec::new() };
    let mut drafts: Vec<Draft> = dom.children_of_kind(root.id, K::Digest).map(|d| Draft::remove(d.id)).collect();
    let mut attrs = vec![
        (attr::SOURCE_SEQ, Value::from(dom.seq())),
        (OWN_PATCHES, Value::from(drafts.len() as u64 + 1)),
        (attr::DECISIONS, Value::from(content.decisions)),
        (attr::FILES, Value::List(content.files.iter().map(|file| Value::Str(file.encode())).collect())),
        (attr::OPEN_ITEMS, Value::from(content.open_items)),
        (attr::POINTERS, Value::List(content.pointers.into_iter().map(Value::from).collect())),
        (attr::CREATED, Value::Int(created)),
    ];
    attrs.extend(model.map(|m| (attr::MODEL, Value::from(m))));
    drafts.push(Draft::insert(root.id, K::Digest, attrs, content.summary));
    drafts
}

const MAX_CHARS: usize = 24_000;
const MESSAGE_CHARS: usize = 2_000;
const TOOL_CHARS: usize = 400;
const BRIEF_CHARS: usize = 200;
const FULL_TURNS: usize = 4;

const INSTRUCTIONS: &str = r#"You write the digest of one coding session, so other sessions in the same project know what it did.
Answer with exactly one JSON object and nothing else, in this shape:
{"summary": "two or three sentences on what the session did",
 "decisions": ["each decision that was made, one short line"],
 "files": [{"path": "a file the session read or changed", "note": "one line on what happened to it"}],
 "open_items": ["unfinished todos and unanswered questions"],
 "pointers": ["labels like T3 of the turns the digest is based on"]}
Every key is required; use [] when there is nothing. Pointers must be labels that appear below.
"#;

pub(crate) fn build_prompt(dom: &Dom) -> Result<(String, Vec<NodeId>)> {
    let root = dom.root();
    let turns: Vec<_> = root.into_iter().flat_map(|r| dom.children_of_kind(r.id, K::Turn)).map(|turn| turn.id).collect();
    let (Some(root), false) = (root, turns.is_empty()) else { return Err(omgui_util_api::error::err(Errc::InvalidArgument, "the session has no turns to digest")) };
    let mut text = String::from("\n# Session\n");
    if let Some(title) = root.str_attr(attr::TITLE) {
        let _ = writeln!(text, "Title: {}", clip(title, BRIEF_CHARS));
    }
    render_open_items(dom, &mut text);
    if let Some(compaction) = dom.children_of_kind(root.id, K::Compaction).filter(|c| c.str_attr(attr::STATUS).is_none_or(|s| s == JobStatus::Done.as_str()) && !c.text.is_empty()).last() {
        let _ = writeln!(text, "\n## Earlier summary\n{}", clip_marked(&compaction.text, MESSAGE_CHARS));
    }
    let mut sections: Vec<String> = Vec::new();
    let mut used = 0;
    for (i, &turn) in turns.iter().enumerate().rev() {
        let section = render_turn(dom, turn, i + 1, turns.len() - i <= FULL_TURNS);
        let room = MAX_CHARS.saturating_sub(used);
        if section.len() > room {
            if sections.is_empty() {
                sections.push(clip_marked(&section, room));
            }
            break;
        }
        used += section.len();
        sections.push(section);
    }
    text.push_str("\n## Turns\n");
    let omitted = turns.len() - sections.len();
    if omitted > 0 {
        let _ = writeln!(text, "[{omitted} earlier turns omitted]");
    }
    sections.iter().rev().for_each(|s| text.push_str(s));
    Ok((text, turns))
}

fn clip_marked(s: &str, max: usize) -> String {
    let kept = clip(s, max);
    if kept.len() == s.len() { s.to_owned() } else { format!("{kept}… [{} more bytes]", s.len() - kept.len()) }
}

fn render_open_items(dom: &Dom, out: &mut String) {
    let todos = latest_todos(dom).into_iter().filter(|node| {
        !matches!(node.str_attr(attr::STATE).and_then(TodoState::parse), Some(TodoState::Done | TodoState::Cancelled))
    });
    let mut items = todos.chain(dom.waiting_decisions()).peekable();
    if items.peek().is_some() {
        out.push_str("\n## Open\n");
    }
    for n in items {
        let (what, text) = if n.kind == K::Todo { ("todo", n.text.as_str()) } else { ("waiting for an answer", n.str_attr(attr::TITLE).unwrap_or(&n.text)) };
        let _ = writeln!(out, "- {what}: {}", clip(text, BRIEF_CHARS));
    }
}

fn render_turn(dom: &Dom, turn: NodeId, label: usize, full: bool) -> String {
    let mut out = format!("\n### T{label}{}\n", if full { "" } else { " (abbreviated)" });
    let message_chars = if full { MESSAGE_CHARS } else { BRIEF_CHARS };
    let mut tools = String::new();
    for node in dom.children(turn) {
        match node.kind {
            K::Message if node.is_thinking() => {}
            K::Message => {
                let who = match node.str_attr(attr::ROLE).and_then(Role::parse) {
                    Some(Role::User) => "User",
                    Some(Role::Assistant) => "Assistant",
                    _ => "System",
                };
                let _ = writeln!(out, "{who}: {}", clip_marked(node.text.trim(), message_chars));
            }
            K::Call => {
                let target = if full { &mut out } else { &mut tools };
                target.push_str(if full { "Tool " } else if target.is_empty() { "Tools: " } else { ", " });
                target.push_str(node.str_attr(attr::TOOL).unwrap_or("tool"));
                if let Some(title) = node.str_attr(attr::TITLE) {
                    let _ = write!(target, " ({})", clip(title, if full { 120 } else { 80 }));
                }
                if full { render_call_details(dom, node, target); }
            }
            K::Decision => render_decision(node, message_chars, &mut out),
            _ => {}
        }
    }
    if !tools.is_empty() {
        let _ = writeln!(out, "{tools}");
    }
    out
}

fn render_call_details(dom: &Dom, call: &Node, out: &mut String) {
    if call.str_attr(attr::STATUS).and_then(CallStatus::parse) == Some(CallStatus::Error) {
        out.push_str(" [error]");
    }
    out.push('\n');
    for child in dom.children(call.id) {
        let part = match child.kind {
            K::Input => "input",
            K::Result => "result",
            K::Decision => {
                render_decision(child, TOOL_CHARS, out);
                continue;
            }
            _ => continue,
        };
        let _ = writeln!(out, "  {part}: {}", clip_marked(child.text.trim(), TOOL_CHARS));
    }
}

fn render_decision(decision: &Node, max: usize, out: &mut String) {
    let kind = decision.str_attr(attr::KIND).unwrap_or("decision");
    let answer: Vec<&str> = decision.attr(attr::ANSWER).map(|a| a.str_items().collect()).unwrap_or_default();
    let what = decision.str_attr(attr::TITLE).unwrap_or(&decision.text);
    let answer = if answer.is_empty() { "unanswered".to_owned() } else { answer.join(", ") };
    let _ = writeln!(out, "Decision ({kind}): {} -> {answer}", clip(what.trim(), max));
}

pub(crate) fn parse_answer(text: &str, labels: &[NodeId]) -> Result<DigestContent> {
    let bad = |why: &str| omgui_util_api::error::err(Errc::Parse, format!("invalid digest answer: {why}"));
    let json = match (text.find('{'), text.rfind('}')) {
        (Some(start), Some(end)) if start < end => &text[start..=end],
        _ => return Err(bad("no JSON object in the answer")),
    };
    let answer: DigestContent<Vec<String>> = serde_json::from_str(json).map_err(|e| bad(&e.to_string()))?;
    let summary = answer.summary.trim();
    if summary.is_empty() {
        return Err(bad("empty summary"));
    }
    let lines = |items: Vec<String>| items.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
    let mut files = Vec::new();
    for file in answer.files {
        let path = file.path.trim();
        if path.is_empty() {
            return Err(bad("a file entry has an empty path"));
        }
        files.push(FileNote { path: path.to_owned(), note: file.note.trim().to_owned() });
    }
    let mut pointers = Vec::new();
    for label in &answer.pointers {
        let label = label.trim();
        let index = label.strip_prefix(['T', 't']).and_then(|n| n.parse::<usize>().ok());
        let id = index.and_then(|n| labels.get(n.checked_sub(1)?)).copied();
        let id = id.ok_or_else(|| bad(&format!("pointer `{label}` names no turn")))?;
        if !pointers.contains(&id) {
            pointers.push(id);
        }
    }
    Ok(DigestContent { summary: summary.to_owned(), decisions: lines(answer.decisions), files, open_items: lines(answer.open_items), pointers })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RebuildOutcome {
    Rebuilt { session: String, source_seq: u64 },
    Skipped { session: String },
    Failed { session: String, error: String },
}

pub(crate) fn spawn_rebuilds(
    sessions: LiveSessions,
    settings: FileSettingsStore,
    summarizers: Summarizers,
    debounce: Duration,
) -> (mpsc::UnboundedSender<String>, mpsc::UnboundedReceiver<RebuildOutcome>) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (out, out_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut due: BTreeMap<String, Instant> = BTreeMap::new();
        let mut open = true;
        while open || !due.is_empty() {
            let wake = if open { due.values().min().copied() } else { Some(Instant::now()) };
            tokio::select! {
                message = rx.recv(), if open => match message {
                    Some(session) => {
                        due.insert(session, Instant::now() + debounce);
                    }
                    None => open = false,
                },
                () = tokio::time::sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => {
                    let now = Instant::now();
                    for (session, _) in due.extract_if(.., |_, at| !open || *at <= now) {
                        let _ = out.send(handle(&sessions, &settings, &summarizers, session).await);
                    }
                }
            }
        }
    });
    (tx, out_rx)
}

async fn handle(sessions: &LiveSessions, settings: &FileSettingsStore, summarizers: &Summarizers, session: String) -> RebuildOutcome {
    let (s, id) = (sessions.clone(), session.clone());
    let dom = match blocking(move || s.get(&id)).await {
        Ok(dom) => dom,
        Err(e) => return RebuildOutcome::Failed { session, error: e.to_string() },
    };
    let has_turns = dom.root().is_some_and(|root| dom.children_of_kind(root.id, K::Turn).next().is_some());
    if is_excluded(&dom) || !has_turns || digest_state(&dom) == DigestState::Fresh {
        return RebuildOutcome::Skipped { session };
    }
    let rebuilt = async {
        let model = session_project(&dom).map(|project| settings.load(project)).transpose()?.and_then(|s| s.digest_model);
        let (prompt, labels) = build_prompt(&dom)?;
        let (summarize, model) = summarizers(model.as_deref());
        let answer = summarize(INSTRUCTIONS.to_owned(), prompt).await.map_err(|e| omgui_util_api::error::err(e.code, format!("summarizer failed: {e}")))?;
        let content = parse_answer(&answer, &labels)?;
        for draft in write_drafts(&dom, content, model.as_deref(), omgui_util_api::time::now_ms()) {
            sessions.library.commit(&session, draft)?;
        }
        Ok::<_, Error>(dom.seq())
    };
    match rebuilt.await {
        Ok(source_seq) => RebuildOutcome::Rebuilt { session, source_seq },
        Err(error) => {
            let mut error = error.to_string();
            let stale = digest_node(&dom).filter(|(node, _)| node.bool_attr(attr::STALE) != Some(true)).map(|(node, _)| Draft::set(node.id, attr::STALE, true));
            if let Some(Err(e)) = stale.map(|draft| sessions.library.commit(&session, draft)) {
                error = format!("{error}; flagging the old digest stale failed: {e}");
            }
            tracing::warn!(%session, %error, "digest rebuild failed");
            RebuildOutcome::Failed { session, error }
        }
    }
}
