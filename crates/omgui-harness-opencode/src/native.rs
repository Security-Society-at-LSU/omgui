use super::mapper::{EXT_MESSAGE, EXT_PART, HARNESS, Mapper, X_FILE, X_MESSAGE, X_OC, X_PART, int_at, parse_object, str_at};
use omgui_codec::native::{NativeCodec, NativeSession};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{CallStatus, Dom, ElementKind as K, Node, PatchSink, attr};
use std::collections::HashMap;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result, fail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use std::hash::{BuildHasher, Hasher};
use std::path::Path;
use std::sync::Mutex;

pub(super) fn ascending(prefix: &str, now_ms: i64) -> String {
    const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    static CLOCK: Mutex<(i64, u64)> = Mutex::new((0, 0));
    let counter = {
        let mut clock = CLOCK.locked();
        if clock.0 != now_ms {
            *clock = (now_ms, 0);
        }
        clock.1 += 1;
        clock.1
    };
    let value = u64::try_from(now_ms).unwrap_or(0).wrapping_mul(0x1000).wrapping_add(counter) & 0xffff_ffff_ffff;
    let state = std::collections::hash_map::RandomState::new();
    let tail = (0..14u64).map(|i| {
        let mut h = state.build_hasher();
        h.write_u64(value ^ (counter << 16) ^ i);
        char::from(BASE62[usize::try_from(h.finish() % 62).unwrap_or(0)])
    });
    format!("{prefix}_{value:012x}{}", tail.collect::<String>())
}

#[derive(Deserialize, Serialize)]
struct WithParts {
    info: Json,
    #[serde(default)]
    parts: Vec<Json>,
}

#[derive(Deserialize, Serialize)]
struct ExportFile {
    info: Json,
    messages: Vec<WithParts>,
}

pub struct OpenCodeNative;

impl NativeCodec for OpenCodeNative {
    fn import(path: &Path, sink: &dyn PatchSink) -> Result<()> {
        let file: ExportFile = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        let Some(id) = str_at(&file.info, "/id").map(str::to_owned) else { return fail(Errc::Parse, "the session has no id") };
        let Some(created) = int_at(&file.info, "/time/created") else { return fail(Errc::Parse, "the session has no time.created") };
        let w = DomWriter::new(sink);
        let mut mapper = Mapper::start(&w.at(created), &SessionConfig { session_id: id, ..SessionConfig::default() }, file.info)?;
        let mut last = created;
        for message in &file.messages {
            let at = int_at(&message.info, "/time/created").unwrap_or(last);
            mapper.message_updated(&w.at(at), &message.info)?;
            for part in &message.parts {
                let part_at = int_at(part, "/time/start").or_else(|| int_at(part, "/state/time/start")).unwrap_or(at);
                mapper.part_updated(&w.at(part_at), part)?;
            }
            last = int_at(&message.info, "/time/completed").unwrap_or(at).max(last);
        }
        mapper.finish(&w.at(last))
    }

    fn export(dom: &Dom, out: &Path) -> Result<()> {
        Ok(std::fs::write(out, serde_json::to_string_pretty(&export_value(dom)?)?)?)
    }

    fn discover(_home: &Path) -> Vec<NativeSession> {
        Vec::new()
    }
}

fn object(text: &str, node: &Node) -> Result<Json> {
    parse_object(text).map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("node {}: {e}", node.id)))
}

fn oc(node: &Node) -> Result<Json> {
    object(node.str_attr(X_OC).unwrap_or_default(), node)
}

fn fill(v: &mut Json, fields: impl IntoIterator<Item = (&'static str, Json)>) {
    for (ptr, value) in fields {
        let mut cur = &mut *v;
        for key in ptr.split('/').skip(1) {
            if !cur.is_object() {
                *cur = Json::Object(Map::new());
            }
            cur = &mut cur[key];
        }
        *cur = value;
    }
}

fn put(v: &mut Json, ptr: &'static str, value: Json) {
    fill(v, [(ptr, value)]);
}

fn split_model(model: &str) -> (&str, &str) {
    model.split_once('/').unwrap_or(("", model))
}

fn export_value(dom: &Dom) -> Result<ExportFile> {
    let Some(root) = dom.root() else { return fail(Errc::Parse, "the session DOM is empty") };
    let created = root.int_attr(attr::CREATED).unwrap_or(0);
    let session_id = root.str_attr(attr::NATIVE_ID).map_or_else(|| ascending("ses", created), str::to_owned);
    let (title, cwd) = (root.str_attr(attr::TITLE), root.str_attr(attr::CWD));
    let mut info = oc(root)?;
    put(&mut info, "/id", json!(session_id));
    fill(&mut info, title.map(|t| ("/title", json!(t))).into_iter().chain(cwd.map(|c| ("/directory", json!(c)))));
    put(&mut info, "/time/created", json!(created));
    if root.attr(X_OC).is_none() {
        fill(&mut info, [("/slug", json!(session_id)), ("/projectID", json!("global")), ("/version", json!("omgui")), ("/time/updated", json!(created))]);
        fill(&mut info, [("/title", title.is_none()), ("/directory", cwd.is_none())].into_iter().filter(|(_, missing)| *missing).map(|(ptr, _)| (ptr, json!(""))));
    }
    let ctx = Ctx { session_id: &session_id, model: root.str_attr(attr::MODEL).unwrap_or_default(), cwd: cwd.unwrap_or_default() };
    let mut messages = Vec::new();
    for turn in dom.children_of_kind(root.id, K::Turn) {
        ctx.turn(dom, turn, &mut messages)?;
    }
    Ok(ExportFile { info, messages })
}

struct Ctx<'a> {
    session_id: &'a str,
    model: &'a str,
    cwd: &'a str,
}

impl Ctx<'_> {
    fn turn(&self, dom: &Dom, turn: &Node, messages: &mut Vec<WithParts>) -> Result<()> {
        let started = turn.int_attr(attr::STARTED).unwrap_or(0);
        let user_id = turn.str_attr(attr::ID).map_or_else(|| ascending("msg", started), str::to_owned);
        let mut user = oc(turn)?;
        fill(&mut user, [("/id", json!(user_id)), ("/sessionID", json!(self.session_id)), ("/role", json!("user")), ("/time/created", json!(started))]);
        if turn.attr(X_OC).is_none() {
            let (provider, model) = split_model(self.model);
            fill(&mut user, [("/agent", json!("build")), ("/model", json!({ "providerID": provider, "modelID": model }))]);
        }
        let user_at = messages.len();
        let mut owners = HashMap::from([(user_id.clone(), user_at)]);
        messages.push(WithParts { info: user, parts: Vec::new() });
        let mut synthetic = None;
        for node in dom.children(turn.id) {
            let owner = node.str_attr(X_MESSAGE);
            let mut owner_of = || {
                if let Some(index) = owner.and_then(|id| owners.get(id)).copied().or(synthetic) {
                    return index;
                }
                let index = messages.len();
                let id = ascending("msg", started + i64::try_from(node.id.0).unwrap_or(0));
                let info = self.assistant(&id, &user_id, started);
                owners.entry(id).or_insert(index);
                messages.push(WithParts { info, parts: Vec::new() });
                synthetic = Some(index);
                index
            };
            let (message, mut part) = match node.kind {
                K::Ext if node.str_attr(attr::HARNESS) == Some(HARNESS) && node.str_attr(attr::TYPE) == Some(EXT_MESSAGE) => {
                    let Some(id) = owner else {
                        if node.text == "{}" { continue }
                        return fail(Errc::Parse, format!("message ext {} has no x-message", node.id));
                    };
                    let mut info = object(&node.text, node)?;
                    fill(&mut info, [("/id", json!(id)), ("/sessionID", json!(self.session_id))]);
                    owners.entry(id.to_owned()).or_insert(messages.len());
                    messages.push(WithParts { info, parts: Vec::new() });
                    continue;
                }
                K::Ext if node.str_attr(attr::TYPE) == Some(EXT_PART) && node.str_attr(attr::HARNESS) == Some(HARNESS) => {
                    let Some(id) = node.str_attr(X_PART) else { continue };
                    let mut part = object(node.str_attr(X_FILE).unwrap_or(&node.text), node)?;
                    put(&mut part, "/id", json!(id));
                    (owner_of(), part)
                }
                K::Message => {
                    let message = if node.str_attr(attr::ROLE) == Some("user") && owner.is_none() { user_at } else { owner_of() };
                    let thinking = node.is_thinking();
                    let mut part = oc(node)?;
                    let id = node.str_attr(attr::ID).map_or_else(|| ascending("prt", started), str::to_owned);
                    fill(&mut part, [("/id", json!(id)), ("/type", json!(if thinking { "reasoning" } else { "text" })), ("/text", json!(node.text))]);
                    if thinking && node.attr(X_OC).is_none() {
                        put(&mut part, "/time/start", json!(started));
                    }
                    (message, part)
                }
                K::Call => (owner_of(), call(dom, node)?),
                _ => continue,
            };
            fill(&mut part, [("/sessionID", json!(self.session_id)), ("/messageID", messages[message].info["id"].clone())]);
            messages[message].parts.push(part);
        }
        Ok(())
    }

    fn assistant(&self, id: &str, user_id: &str, started: i64) -> Json {
        let (provider, model) = split_model(self.model);
        json!({
            "id": id, "sessionID": self.session_id, "role": "assistant", "time": { "created": started }, "parentID": user_id,
            "modelID": model, "providerID": provider, "mode": "build", "agent": "build", "path": { "cwd": self.cwd, "root": self.cwd },
            "cost": 0, "tokens": { "input": 0, "output": 0, "reasoning": 0, "cache": { "read": 0, "write": 0 } },
        })
    }
}

fn call(dom: &Dom, node: &Node) -> Result<Json> {
    let mut part = oc(node)?;
    let started = node.int_attr(attr::STARTED);
    let id = node.str_attr(X_PART).map_or_else(|| ascending("prt", started.unwrap_or(0)), str::to_owned);
    let status = str_at(&part, "/state/status").map_or_else(
        || match node.str_attr(attr::STATUS).and_then(CallStatus::parse) {
            Some(CallStatus::Pending) => "pending".to_owned(),
            Some(CallStatus::Running) => "running".to_owned(),
            Some(CallStatus::Error | CallStatus::Cancelled) => "error".to_owned(),
            _ => "completed".to_owned(),
        },
        str::to_owned,
    );
    let call_id = node.str_attr(attr::CALL_ID).unwrap_or(&id).to_owned();
    fill(&mut part, [("/id", json!(id)), ("/type", json!("tool")), ("/callID", json!(call_id)), ("/tool", json!(node.str_attr(attr::TOOL).unwrap_or(""))), ("/state/status", json!(status))]);
    let text = |kind| dom.children_of_kind(node.id, kind).next().map_or("", |n| n.text.as_str());
    let input = text(K::Input);
    match status.as_str() {
        "pending" => put(&mut part, "/state/raw", json!(input)),
        _ => put(&mut part, "/state/input", parse_object(input).unwrap_or_else(|_| json!({ "raw": input }))),
    }
    if let Some(title) = node.str_attr(attr::TITLE) {
        put(&mut part, "/state/title", json!(title));
    }
    match status.as_str() {
        "completed" => put(&mut part, "/state/output", json!(text(K::Result))),
        "error" => put(&mut part, "/state/error", json!(text(K::Result))),
        _ => {}
    }
    if node.attr(X_OC).is_none() {
        let start = started.unwrap_or(0);
        match status.as_str() {
            "pending" => put(&mut part, "/state/input", Json::Object(Map::new())),
            "running" => put(&mut part, "/state/time/start", json!(start)),
            _ => fill(&mut part, [("/state/time/start", json!(start)), ("/state/time/end", json!(node.int_attr(attr::ENDED).unwrap_or(start)))]),
        }
        if status == "completed" {
            if node.str_attr(attr::TITLE).is_none() {
                put(&mut part, "/state/title", json!(""));
            }
            put(&mut part, "/state/metadata", Json::Object(Map::new()));
        }
    }
    Ok(part)
}
