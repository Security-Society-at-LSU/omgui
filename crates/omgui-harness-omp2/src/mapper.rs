use super::HARNESS;
use super::wire::{BODY, DomEvent, Frame, Handle, Input, NodeSpec, Op, ROOT, Reply, Snapshot, SnapshotNode, StreamOp, Tag};
use omgui_codec::ledger::TurnLedger;
use omgui_rpc::rpc::id_key;
use omgui_harness_api::{Answer, Prompt};
use omgui_util_api::error::{Errc, Error, Result};
use omgui_core_api::schema::{self, TEXT};
use omgui_core_api::writer::DomWriter;
use omgui_journal::{editor_files::JournalPrompt, todo::is_harness_root_todo};
use omgui_core_api::{Attrs, DecisionKind, DecisionStatus, Dom, Draft, ElementKind as K, IntoAttrs, NodeId, TurnStatus, Value, answer, attr};
use serde_json::Value as Json;
use std::collections::{BTreeMap, HashMap, HashSet};

pub const HANDLE_ATTR: &str = "x-omp2-handle";
const DROPPED: &str = "order";

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Element { Turn, User, Block, Call, Input, Result, Usage, Todo, Job, Subagent, Compaction }
use Element as E;

type Fields = &'static [(&'static str, &'static str)];
struct Mapping { kind: K, props: Fields, defaults: Fields }

impl Element {
    fn mapping(self) -> Mapping {
        use attr::*;
        const JOB: Fields = &[("id", ID), ("status", STATUS), ("label", TITLE), ("agent", AGENT), ("exit", EXIT_CODE)];
        let map = |kind, props: Fields, defaults: Fields| Mapping { kind, props, defaults };
        match self {
            E::Turn => map(K::Turn, &[("id", ID)], &[(STATUS, "running")]),
            E::User => map(K::Message, &[("id", ID), ("text", TEXT), ("author", BY)], &[(ROLE, "user"), (STATUS, "done")]),
            E::Block => map(K::Message, &[("text", TEXT), ("kind", KIND)], &[(ROLE, "assistant"), (STATUS, "streaming")]),
            E::Call => map(K::Call, &[("id", CALL_ID), ("status", STATUS), ("i", TITLE)], &[(STATUS, "running")]),
            E::Input => map(K::Input, &[("text", TEXT)], &[(FORMAT, "json")]),
            E::Result => map(K::Result, &[("text", TEXT), ("truncated", TRUNCATED)], &[]),
            E::Job => map(K::Job, JOB, &[(KIND, "shell")]),
            E::Subagent => map(K::Job, JOB, &[(KIND, "subagent")]),
            E::Todo => map(K::Todo, &[("label", TEXT), ("status", STATE), ("phase", PHASE)], &[]),
            E::Compaction => map(K::Compaction, &[("summary", TEXT), ("tokens-before", TOKENS_BEFORE)], &[]),
            E::Usage => map(K::Usage, &[
                ("tokens-in", INPUT_TOKENS), ("tokens-out", OUTPUT_TOKENS),
                ("cache-read", CACHE_READ_TOKENS), ("cache-write", CACHE_WRITE_TOKENS),
                ("cost-nano-usd", COST), ("duration-ms", DURATION_MS), ("model", MODEL),
            ], &[]),
        }
    }

    fn kind(self) -> K { self.mapping().kind }
}

#[derive(Copy, Clone, PartialEq)]
enum Rule { Flatten, Assistant, Element(Element), Ext }

const ELEMENTS: [(&str, Element); 9] = [("turn", E::Turn), ("user", E::User), ("item", E::Todo), ("job", E::Job), ("subagent", E::Subagent), ("compaction", E::Compaction), ("input", E::Input), ("result", E::Result), ("usage", E::Usage)];

fn lookup<T: Copy>(fields: &[(&str, T)], key: &str) -> Option<T> {
    fields.iter().find(|(name, _)| *name == key).map(|(_, value)| *value)
}

fn rule(tag: &Tag, parent_tag: &Tag, parent: Option<K>) -> Rule {
    let Some(parent) = parent else { return Rule::Ext };
    let element = match (tag.custom, tag.name.as_str()) {
        (true, "assistant-content") if parent == K::Turn && parent_tag.is("assistant") => Some(E::Block),
        (true, _) if parent == K::Turn && parent_tag.is("turn") => Some(E::Call),
        (true, _) => None,
        (_, "meta" | "body" | "todo" | "jobs") => return Rule::Flatten,
        (_, "assistant") => return Rule::Assistant,
        (_, name) => lookup(&ELEMENTS, name),
    };
    element.filter(|e| e.kind().spec().parents.contains(&parent)).map_or(Rule::Ext, Rule::Element)
}

fn dest(e: Element, prop: &str) -> Option<&'static str> { lookup(e.mapping().props, prop) }

fn fixed_attrs(e: Element, tag: &Tag) -> Attrs {
    let mut attrs = e.mapping().defaults.iter().copied().into_attrs();
    if e == E::Call { attrs.insert(attr::TOOL.into(), tag.name.clone().into()); }
    attrs
}

fn stop_status(reason: &str) -> &'static str {
    match reason { "aborted" | "cancelled" => "cancelled", "error" => "error", _ => "done" }
}

fn to_value(v: &Json) -> Option<Value> {
    Some(match v {
        Json::Null => return None,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n.as_i64().map_or_else(|| Value::Float(n.as_f64().unwrap_or(f64::NAN)), Value::Int),
        Json::String(s) => Value::Str(s.clone()),
        other => Value::Str(other.to_string()),
    })
}

fn enum_value(kind: K, raw: &str) -> Option<Value> {
    Some(Value::from(match (kind, raw) {
        (K::Call, "arguments") => "pending",
        (K::Call | K::Job, "ok") | (K::Job | K::Todo, "completed") => "done",
        (K::Call | K::Job, "aborted") | (K::Job, "killed") | (K::Todo, "abandoned") => "cancelled",
        (K::Job, "failed") => "error",
        (K::Call | K::Job, "running" | "error" | "cancelled") | (K::Job, "done")
        | (K::Todo, "pending" | "blocked" | "in_progress") | (K::Message, "text" | "thinking") => raw,
        _ => return None,
    }))
}

fn element_write(e: Element, prop: &str, v: &Json) -> (String, Option<Value>) {
    let Some(name) = dest(e, prop) else { return (x(prop), to_value(v)) };
    let kind = e.kind();
    let mapped = match name {
        _ if v.is_null() => return (name.to_owned(), None),
        TEXT => v.as_str().map(Value::from),
        attr::COST => v.as_f64().map(|nano| Value::Float(nano / 1e9)),
        _ => kind.spec().attr(name).and_then(|spec| {
            if spec.values.is_empty() { to_value(v).filter(|value| value.value_type() == spec.ty) }
            else { enum_value(kind, v.as_str()?) }
        }),
    };
    mapped.map_or_else(|| (x(prop), to_value(v)), |value| (name.to_owned(), Some(value)))
}

fn x(prop: &str) -> String { format!("{}{prop}", schema::EXTENSION_PREFIX) }
fn bad(what: &str) -> Error { omgui_util_api::error::err(Errc::Protocol, format!("malformed omp2 event: {what}")) }
fn unknown(h: Handle) -> Error { omgui_util_api::error::err(Errc::Protocol, format!("omp2 named node {}, which it never inserted", h.0)) }

#[derive(Copy, Clone)]
struct AppParent { origin: Handle, id: NodeId, kind: Option<K> }

#[derive(Copy, Clone)]
enum Target { Unset, Root, Flat(AppParent), Node(NodeId, Option<Element>) }

struct Node { tag: Tag, parent: Option<Handle>, kids: Vec<Handle>, props: Vec<(String, Json)>, content: Option<String>, target: Target }

impl Node {
    fn new(spec: NodeSpec, parent: Option<Handle>) -> Self {
        let props = spec.props.into_iter().map(|(p, v)| (p.0, v)).filter(|(p, _)| p != DROPPED).collect();
        Node { tag: spec.tag, parent, kids: spec.kids, props, content: spec.content, target: Target::Unset }
    }

    fn prop(&self, name: &str) -> Option<&Json> { self.props.iter().find(|(key, _)| key == name).map(|(_, v)| v) }
}

enum Stream { Text(NodeId), Prop(Handle, String, String), Ignored }
type Replay<'a> = Option<&'a HashMap<(Handle, &'a str), &'a str>>;

fn project(e: Element, prop: &str, value: &Json, h: Handle, replay: Replay<'_>) -> (String, Option<Value>) {
    if let Some(&text) = replay.and_then(|s| s.get(&(h, prop))) && dest(e, prop) == Some(TEXT) {
        return (TEXT.into(), Some(text.into()));
    }
    element_write(e, prop, value)
}

enum Pending { Approval { prompt_id: String, allow_session: bool }, Select { id: Json, options: Vec<String> } }

pub struct Omp2Mapper {
    pub(crate) ledger: TurnLedger<String>,
    high_water: u64,
    tree: HashMap<Handle, Node>,
    back: HashMap<NodeId, (Handle, NodeId)>,
    streams: HashMap<u32, Stream>,
    pending: Option<(NodeId, Option<NodeId>)>,
    turn: Option<NodeId>,
    open: BTreeMap<NodeId, bool>,
    calls: HashMap<String, NodeId>,
    decisions: HashMap<NodeId, Pending>,
}

impl Omp2Mapper {
    pub fn new(root: NodeId) -> Self { Self::with_ledger(TurnLedger::new(root)) }

    fn with_ledger(ledger: TurnLedger<String>) -> Self {
        let (tree, back, streams, calls, decisions) = Default::default();
        Self { ledger, high_water: 0, tree, back, streams, pending: None, turn: None, open: BTreeMap::new(), calls, decisions }
    }

    pub fn from_dom(dom: &Dom) -> Self {
        let mut mapper = Self::with_ledger(TurnLedger::from_dom(dom));
        let root = dom.get(mapper.ledger.session);
        for node in dom.iter() {
            if root.is_some_and(|root| node.kind == K::Todo && node.parent == root.id && !is_harness_root_todo(root, node)) {
                continue;
            }
            if let Some(h) = node.int_attr(HANDLE_ATTR).and_then(|h| u64::try_from(h).ok()) {
                mapper.back.insert(node.id, (Handle(h), node.parent));
            }
            if let (K::Call, Some(call_id)) = (node.kind, node.str_attr(attr::CALL_ID)) {
                mapper.calls.insert(call_id.to_owned(), node.id);
            }
        }
        mapper.turn = dom.children_of_kind(mapper.ledger.session, K::Turn).last().map(|n| n.id);
        mapper
    }

    pub fn begin(&mut self, w: &DomWriter, prompt: &Prompt) -> Result<NodeId> {
        let attrs = Attrs::from([(attr::STATUS.to_owned(), Value::from("running")), (attr::STARTED.to_owned(), Value::Int(w.now()))]);
        let turn = w.commit(Draft::Insert { parent: self.ledger.session, index: self.turn_index(), kind: K::Turn, attrs, text: String::new() })?;
        let user = w.commit(prompt.journal_message(turn, [(attr::ROLE, "user"), (attr::STATUS, "done"), (attr::BY, prompt.by.as_str())])?)?;
        (self.pending, self.turn) = (Some((turn, Some(user))), Some(turn));
        self.ledger.adopt(turn);
        Ok(turn)
    }

    pub fn finish(&mut self, w: &DomWriter, status: TurnStatus) -> Result<()> {
        self.pending = None;
        if self.running_turn().is_none() {
            return Ok(());
        }
        let (message, call) = match status { TurnStatus::Done => ("done", "cancelled"), TurnStatus::Error => ("error", "error"), _ => ("cancelled", "cancelled") };
        for (id, is_call) in std::mem::take(&mut self.open) {
            if is_call { w.close(id, call)? } else { w.set(id, attr::STATUS, message)? }
        }
        self.ledger.end_turn(w, status, |_| {})
    }

    fn running_turn(&mut self) -> Option<NodeId> {
        if self.ledger.turn().is_none() && let Some(turn) = self.turn {
            self.ledger.adopt(turn);
        }
        self.turn
    }

    fn frame(&mut self, w: &DomWriter, frame: Frame) -> Result<()> {
        let (call, mut attrs, text, pending) = match frame {
            Frame::AgentEnd { cancelled, error } => {
                for (decision, _) in std::mem::take(&mut self.decisions) {
                    w.close(decision, DecisionStatus::Cancelled)?;
                    self.ledger.answered(decision);
                }
                if let (Some(error), Some(turn)) = (&error, self.turn) {
                    w.ext(turn, HARNESS, "error", error)?;
                }
                return self.finish(w, if error.is_some() { TurnStatus::Error } else if cancelled { TurnStatus::Cancelled } else { TurnStatus::Done });
            }
            Frame::ToolApprovalRequest { prompt_id, tool_call_id, title, body, scopes, timeout_ms } => {
                let call = tool_call_id.and_then(|c| self.calls.get(&c).copied());
                let allow_session = scopes.as_deref().is_none_or(|scopes| scopes.iter().any(|s| s == "session"));
                let choices = [Some(answer::ALLOW_ONCE), allow_session.then_some(answer::ALLOW_SESSION), Some(answer::DENY)];
                let options = Value::List(choices.into_iter().flatten().map(Value::from).collect());
                let mut attrs = vec![(attr::KIND, DecisionKind::Approval.into()), (attr::OPTIONS, options), (attr::REQUEST_ID, prompt_id.as_str().into())];
                attrs.extend(title.map(|t| (attr::TITLE, t.into())));
                attrs.extend(timeout_ms.map(|t| (attr::TIMEOUT_MS, t.into())));
                (call, attrs, body, Pending::Approval { prompt_id, allow_session })
            }
            Frame::ExtensionUiRequest { id, method, title, options, multi } if method == "select" => {
                let attrs = vec![(attr::KIND, Value::from(DecisionKind::Question)), (attr::REQUEST_ID, id_key(&id).into()), (attr::OPTIONS, options.clone().into()), (attr::MULTI, multi.into())];
                (None, attrs, title, Pending::Select { id, options })
            }
            _ => return Ok(()),
        };
        let turn = self.running_turn();
        attrs.extend(call.map(|c| (attr::CALL, c.into())));
        attrs.extend([(attr::STATUS, DecisionStatus::Waiting.into()), (attr::CREATED, Value::Int(w.now()))]);
        let decision = w.insert(call.or(turn).unwrap_or(self.ledger.session), K::Decision, attrs, text.unwrap_or_default())?;
        self.decisions.insert(decision, pending);
        if let Some(turn) = turn {
            w.set(turn, attr::STATUS, TurnStatus::Waiting)?;
            self.ledger.wait(decision);
        }
        Ok(())
    }

    pub fn input(&mut self, w: &DomWriter, input: Input) -> Result<()> {
        if self.tree.is_empty() && matches!(input, Input::Dom(DomEvent::Patch { .. } | DomEvent::Stream { .. })) {
            if !self.back.is_empty() {
                return Err(bad("a resumed session must start with a snapshot"));
            }
            let node = |h, tag: &str, kids: &[u64]| SnapshotNode { handle: Handle(h), parent: (h > 1).then_some(ROOT), node: NodeSpec { tag: tag.to_owned().into(), props: Vec::new(), kids: kids.iter().copied().map(Handle).collect(), content: None } };
            let nodes = vec![node(1, "session", &[2, 3, 4]), node(2, "meta", &[]), node(3, "body", &[]), node(4, "queues", &[])];
            self.reset(w, Snapshot { high_water: 4, nodes, streams: Vec::new() })?;
        }
        match input {
            Input::Frame(frame) => self.frame(w, frame),
            Input::Dom(DomEvent::Snapshot { data }) => self.reset(w, data),
            Input::Dom(DomEvent::Patch { data }) => data.ops.into_iter().try_for_each(|op| self.op(w, op)),
            Input::Dom(DomEvent::Stream { sid, op, node, prop, text }) => self.stream(w, sid, op, node.zip(prop.map(|p| p.0)), text),
        }
    }

    fn node(&self, h: Handle) -> Result<&Node> { self.tree.get(&h).ok_or_else(|| unknown(h)) }
    fn node_mut(&mut self, h: Handle) -> Result<&mut Node> { self.tree.get_mut(&h).ok_or_else(|| unknown(h)) }
    fn kids(&self, h: Handle) -> &[Handle] { self.tree.get(&h).map_or(&[], |n| &n.kids) }
    fn target(&self, h: Handle) -> Option<Target> { self.tree.get(&h).map(|n| n.target) }

    fn app_nodes(&self, roots: &[Handle], slot: Option<Handle>) -> impl Iterator<Item = Option<NodeId>> + '_ {
        let mut stack: Vec<_> = roots.iter().rev().copied().collect();
        std::iter::from_fn(move || loop {
            let h = stack.pop()?;
            match (slot, self.target(h)) {
                (Some(at), _) if at == h => return Some(None),
                (_, Some(Target::Node(id, _))) => return Some(Some(id)),
                (None, Some(Target::Root)) | (_, Some(Target::Flat(_))) => stack.extend(self.kids(h).iter().rev()),
                _ => {}
            }
        })
    }

    fn app_index(&self, origin: Handle, h: Handle) -> Option<u32> {
        let mut siblings = self.app_nodes(self.kids(origin), Some(h));
        let index = siblings.position(|id| id.is_none())?;
        siblings.flatten().next()?;
        u32::try_from(index).ok()
    }

    fn turn_index(&self) -> Option<u32> {
        let kids = self.kids(ROOT);
        let body = kids.iter().position(|k| *k == BODY)?;
        self.app_nodes(&kids[body + 1..], None).next()?;
        u32::try_from(self.app_nodes(&kids[..=body], None).count()).ok()
    }

    fn under(&self, id: NodeId, set: &HashSet<NodeId>) -> bool {
        std::iter::successors(Some(id), |n| self.back.get(n).map(|(_, p)| *p)).any(|n| set.contains(&n))
    }

    fn forget(&mut self, gone: &HashSet<NodeId>) {
        for id in gone {
            self.back.remove(id);
        }
        self.open.retain(|id, _| !gone.contains(id));
        self.calls.retain(|_, id| !gone.contains(id));
        self.streams.retain(|_, s| !matches!(s, Stream::Text(id) if gone.contains(id)));
        self.turn = self.turn.filter(|t| !gone.contains(t));
    }

    fn detach(&mut self, w: &DomWriter, h: Handle, remove: bool) -> Result<()> {
        let parent = self.node(h)?.parent;
        self.app_nodes(&[h], None).flatten().try_for_each(|id| w.remove(id))?;
        let (mut stack, mut gone) = (vec![h], HashSet::new());
        while let Some(at) = stack.pop() {
            if let Some(node) = self.tree.get_mut(&at) {
                if let Target::Node(id, _) = std::mem::replace(&mut node.target, Target::Unset) {
                    gone.insert(id);
                }
                stack.extend(&node.kids);
                if remove {
                    self.tree.remove(&at);
                }
            }
        }
        self.forget(&gone);
        if let Some(parent) = parent.and_then(|p| self.tree.get_mut(&p)) {
            parent.kids.retain(|k| *k != h);
        }
        Ok(())
    }

    fn op(&mut self, w: &DomWriter, op: Op) -> Result<()> {
        let (h, parent, after, insert) = match op {
            Op::Set(_, h, prop, value) => return self.set_prop(w, h, prop.0, value),
            Op::Rm(_, h) => return self.detach(w, h, true),
            Op::Ins(_, parent, after, spec) => {
                self.node(parent)?;
                self.high_water += 1;
                let h = Handle(self.high_water);
                self.tree.insert(h, Node::new(spec, Some(parent)));
                (h, parent, after, true)
            }
            Op::Mv(_, ROOT, ..) => return Err(bad("cannot move the session root")),
            Op::Mv(_, h, parent, after) => {
                self.node(parent)?;
                self.detach(w, h, false)?;
                self.node_mut(h)?.parent = Some(parent);
                (h, parent, after, false)
            }
        };
        let kids = &mut self.node_mut(parent)?.kids;
        let at = after.and_then(|a| kids.iter().position(|k| *k == a)).map_or(0, |i| i + 1);
        kids.insert(at, h);
        self.materialize(w, h, insert, None)
    }

    fn set_prop(&mut self, w: &DomWriter, h: Handle, prop: String, value: Json) -> Result<()> {
        let node = self.node_mut(h)?;
        if prop == DROPPED {
            return Ok(());
        }
        let at = node.props.iter().position(|(key, _)| *key == prop).unwrap_or(node.props.len());
        match node.props.get_mut(at) {
            Some((_, current)) => *current = value,
            None => node.props.push((prop, value)),
        }
        self.write_props(w, h, Some(at), None)
    }

    fn materialize(&mut self, w: &DomWriter, h: Handle, insert: bool, replay: Replay<'_>) -> Result<()> {
        let node = self.node(h)?;
        let existing = match node.target { Target::Node(id, _) => Some(id), _ => None };
        let (target, restore) = if h == ROOT {
            (existing.map_or(Target::Root, |id| Target::Node(id, None)), true)
        } else {
            let origin = node.parent.ok_or_else(|| bad("a node without a parent"))?;
            let source = self.node(origin)?;
            let app = match source.target {
                Target::Root => AppParent { origin, id: self.ledger.session, kind: Some(K::Session) },
                Target::Node(id, e) => AppParent { origin, id, kind: e.map(Element::kind) },
                Target::Flat(parent) => parent,
                Target::Unset => return Err(unknown(origin)),
            };
            match (existing, rule(&node.tag, &source.tag, app.kind)) {
                (_, Rule::Assistant) => (Target::Flat(app), existing.is_some()),
                (None, Rule::Flatten) => (Target::Flat(app), true),
                (Some(id), Rule::Element(e)) => (Target::Node(id, Some(e)), true),
                (Some(id), _) => (Target::Node(id, None), true),
                (None, rule) => {
                    let element = match rule { Rule::Element(e) => Some(e), _ => None };
                    let (id, e) = self.insert(w, h, app, element, insert, replay)?;
                    self.back.insert(id, (h, app.id));
                    (Target::Node(id, e), false)
                }
            }
        };
        self.node_mut(h)?.target = target;
        if restore {
            self.write_props(w, h, None, replay)?;
        }
        if let Target::Node(id, Some(E::Turn)) = target {
            self.turn = Some(id);
            if self.ledger.turn().is_some_and(|t| t.node != id) {
                self.ledger.adopt(id);
            }
        }
        if let Target::Node(id, Some(E::Call)) = target && let Some(call) = self.tree[&h].prop("id").and_then(Json::as_str) {
            self.calls.insert(call.to_owned(), id);
        }
        self.node(h)?.kids.clone().into_iter().try_for_each(|kid| self.materialize(w, kid, false, replay))
    }

    fn insert(&mut self, w: &DomWriter, h: Handle, app: AppParent, element: Option<Element>, insert: bool, replay: Replay<'_>) -> Result<(NodeId, Option<Element>)> {
        let pending = match (element, &mut self.pending) {
            (Some(E::Turn), Some((turn, _))) if app.id == self.ledger.session => Some(*turn),
            (Some(E::User), Some((turn, user))) if app.id == *turn => user.take(),
            _ => None,
        };
        let node = self.node(h)?;
        if let (Some(id), Some(e)) = (pending.filter(|id| !self.back.contains_key(id)), element) {
            w.set(id, HANDLE_ATTR, h.0)?;
            for (prop, v) in &node.props {
                if !matches!(dest(e, prop), Some(TEXT | attr::BY | attr::STATUS)) {
                    let (name, value) = element_write(e, prop, v);
                    w.commit(Draft::Set { node: id, name, value })?;
                }
            }
            return Ok((id, element));
        }
        let index = if replay.is_none() { self.app_index(app.origin, h) } else { None };
        let commit = |kind, attrs, text| w.commit(Draft::Insert { parent: app.id, index, kind, attrs, text });
        let ext = || {
            let mut attrs = [(attr::HARNESS, HARNESS.into()), (attr::TYPE, node.tag.name.as_str().into()), (HANDLE_ATTR, Value::from(h.0))].into_attrs();
            attrs.extend(node.props.iter().filter_map(|(prop, v)| Some((x(prop), to_value(v)?))));
            commit(K::Ext, attrs, node.content.clone().unwrap_or_default()).map(|id| (id, None))
        };
        let Some(e) = element else { return ext() };
        let mut attrs = fixed_attrs(e, &node.tag);
        if e == E::Todo && app.kind == Some(K::Session) {
            attrs.insert(attr::ORIGIN.to_owned(), "harness".into());
        }
        if matches!(e, E::Turn | E::Call | E::Job | E::Subagent) && replay.is_none() {
            attrs.insert(attr::STARTED.to_owned(), Value::Int(w.now()));
        }
        if e == E::Block {
            let assistant = self.node(node.parent.ok_or_else(|| bad("a block without a parent"))?)?;
            for (prop, name) in [("model", attr::MODEL), ("provider", "x-provider"), ("route", "x-route")] {
                attrs.extend(assistant.prop(prop).and_then(to_value).map(|v| (name.to_owned(), v)));
            }
            if !insert && replay.is_none_or(|streams| !streams.contains_key(&(h, "text"))) {
                attrs.insert(attr::STATUS.to_owned(), assistant.prop("stop-reason").and_then(Json::as_str).map_or("done", stop_status).into());
            }
        }
        attrs.extend(node.props.iter().filter_map(|(prop, value)| {
            let (name, value) = project(e, prop, value, h, replay);
            Some((name, value?))
        }));
        let text = match attrs.remove(TEXT) { Some(Value::Str(s)) => s, _ => node.content.clone().unwrap_or_default() };
        attrs.insert(HANDLE_ATTR.to_owned(), Value::from(h.0));
        if omgui_core::schema::validate_insert(app.kind, e.kind(), attrs.iter().map(|(k, v)| (k.as_str(), v))).is_err() {
            return ext();
        }
        let status = attrs.get(attr::STATUS).and_then(Value::as_str);
        let open = matches!((e, status), (E::Block, Some("streaming")) | (E::Call, Some("pending" | "running")));
        let id = commit(e.kind(), attrs, text)?;
        if open {
            self.open.insert(id, e == E::Call);
        }
        Ok((id, element))
    }

    fn write_props(&mut self, w: &DomWriter, h: Handle, changed: Option<usize>, replay: Replay<'_>) -> Result<()> {
        let tree = &self.tree;
        let node = tree.get(&h).ok_or_else(|| unknown(h))?;
        let children = |element| node.kids.iter().filter_map(move |k| match tree.get(k)?.target {
            Target::Node(id, Some(e)) if e == element => Some(id),
            _ => None,
        });
        let updates = changed.map_or(node.props.as_slice(), |i| std::slice::from_ref(&node.props[i]));
        updates.iter().try_for_each(|(prop, v)| {
            let prop = prop.as_str();
            let set = |node, name| w.commit(Draft::Set { node, name, value: to_value(v) }).map(drop);
            let (id, e) = match node.target {
                Target::Unset => return Err(unknown(h)),
                Target::Root if prop == "name" && matches!(v, Json::String(_) | Json::Null) => return set(self.ledger.session, attr::TITLE.into()),
                Target::Root => return set(self.ledger.session, x(prop)),
                Target::Flat(_) if node.tag.is("assistant") => {
                    if matches!(prop, "text" | "thinking") { return Ok(()) }
                    let status = v.as_str().map_or("done", stop_status);
                    for id in children(E::Block) {
                        if prop == "stop-reason" && (self.open.remove(&id).is_some() || status != "done") {
                            w.set(id, attr::STATUS, status)?;
                        }
                        set(id, if prop == "model" { attr::MODEL.into() } else { x(prop) })?;
                    }
                    return Ok(());
                }
                Target::Flat(parent) => return set(parent.id, x(&format!("{}-{prop}", node.tag.name))),
                Target::Node(id, None) => return set(id, x(prop)),
                Target::Node(id, Some(e)) => (id, e),
            };
            let (name, value) = project(e, prop, v, h, replay);
            if omgui_core::schema::validate_set(e.kind(), &name, value.as_ref()).is_err() {
                return set(id, x(prop));
            }
            if let (attr::STATUS, Some(Value::Str(status))) = (name.as_str(), &value) {
                let terminal = matches!(status.as_str(), "done" | "error" | "cancelled");
                if terminal && replay.is_none() { w.close(id, status.as_str())? } else { w.set(id, attr::STATUS, status.as_str())? }
                if e == E::Call {
                    if terminal { self.open.remove(&id); } else { self.open.insert(id, true); }
                    if status == "error" && let Some(result) = children(E::Result).next() {
                        w.set(result, attr::IS_ERROR, true)?;
                    }
                }
                return Ok(());
            }
            w.commit(Draft::Set { node: id, name, value }).map(drop)
        })
    }

    fn stream(&mut self, w: &DomWriter, sid: u32, op: StreamOp, bound: Option<(Handle, String)>, text: Option<String>) -> Result<()> {
        let missing = || omgui_util_api::error::err(Errc::Protocol, format!("omp2 used stream {sid}, which isn't open"));
        match op {
            StreamOp::Open => {
                let (h, prop) = bound.ok_or_else(|| bad("stream open without node and prop"))?;
                self.open_stream(sid, h, prop, None)?;
            }
            StreamOp::Append => match (self.streams.get_mut(&sid).ok_or_else(missing)?, text.ok_or_else(|| bad("stream append without text"))?) {
                (Stream::Text(id), text) => w.append(*id, text)?,
                (Stream::Prop(_, _, buf), text) => buf.push_str(&text),
                (Stream::Ignored, _) => {}
            },
            StreamOp::Close => match self.streams.remove(&sid).ok_or_else(missing)? {
                Stream::Text(id) if self.open.remove(&id).is_some() => w.set(id, attr::STATUS, "done")?,
                Stream::Prop(h, prop, buf) if self.tree.contains_key(&h) => self.set_prop(w, h, prop, Json::String(buf))?,
                _ => {}
            },
        }
        Ok(())
    }

    fn open_stream(&mut self, sid: u32, h: Handle, prop: String, seed: Option<String>) -> Result<()> {
        let node = self.node(h)?;
        let stream = match node.target {
            Target::Node(id, Some(e)) if dest(e, &prop) == Some(TEXT) => {
                if seed.is_some() && e == E::Block {
                    self.open.insert(id, false);
                }
                Stream::Text(id)
            }
            Target::Node(..) => {
                let text = seed.unwrap_or_else(|| node.prop(&prop).and_then(Json::as_str).unwrap_or_default().to_owned());
                Stream::Prop(h, prop, text)
            }
            Target::Unset => return Err(unknown(h)),
            Target::Root | Target::Flat(_) => Stream::Ignored,
        };
        self.streams.insert(sid, stream);
        Ok(())
    }

    fn reset(&mut self, w: &DomWriter, snapshot: Snapshot) -> Result<()> {
        self.high_water = snapshot.high_water;
        self.tree = snapshot.nodes.into_iter().map(|n| (n.handle, Node::new(n.node, n.parent))).collect();
        if !self.tree.contains_key(&ROOT) {
            return Err(bad("a snapshot without the session root"));
        }
        self.streams.clear();
        self.open.retain(|_, is_call| *is_call);
        let stale: HashSet<_> = self.back.iter().filter(|(_, (h, _))| !self.tree.contains_key(h)).map(|(&id, _)| id).collect();
        if !stale.is_empty() {
            for &id in &stale {
                if !self.under(self.back[&id].1, &stale) {
                    w.remove(id)?;
                }
            }
            self.forget(&self.back.keys().copied().filter(|id| self.under(*id, &stale)).collect());
        }
        for (&id, &(h, _)) in &self.back {
            self.tree.get_mut(&h).ok_or_else(|| unknown(h))?.target = Target::Node(id, None);
        }
        let streams = snapshot.streams.iter().map(|s| ((s.node, s.prop.0.as_str()), s.text.as_str())).collect();
        self.materialize(w, ROOT, false, Some(&streams))?;
        snapshot.streams.into_iter().try_for_each(|s| self.open_stream(s.sid, s.node, s.prop.0, Some(s.text)))
    }

    pub fn answer(&mut self, decision: NodeId, answer: &Answer, w: &DomWriter) -> Result<Reply> {
        let pending = self.decisions.remove(&decision).ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, format!("unknown decision {decision}")))?;
        let (reply, recorded) = match pending {
            Pending::Approval { prompt_id, allow_session } => {
                let (approved, scope, recorded) = match answer.values.first().map(String::as_str) {
                    Some(answer::ALLOW_ONCE) => (true, "once", answer.values.clone()),
                    Some(answer::ALLOW_SESSION) if allow_session => (true, "session", answer.values.clone()),
                    Some(answer::ALLOW_SESSION) => (true, "once", vec![answer::ALLOW_ONCE.into()]),
                    _ => (false, "once", answer.values.clone()),
                };
                (Reply::Approve { prompt_id, approved, scope, reason: answer.reason.clone() }, recorded)
            }
            Pending::Select { id, options } => {
                let (values, typed): (Vec<String>, Vec<String>) = answer.values.iter().cloned().partition(|v| options.contains(v));
                (Reply::ExtensionUiResponse { id, values, custom_input: (!typed.is_empty()).then(|| typed.join("\n")) }, answer.values.clone())
            }
        };
        w.answer(decision, recorded, &answer.by, answer.reason.as_deref())?;
        self.ledger.answered(decision);
        if self.decisions.is_empty() && let Some(turn) = self.turn {
            w.set(turn, attr::STATUS, TurnStatus::Running)?;
        }
        Ok(reply)
    }
}

#[cfg(test)]
#[path = "mapper_tests.rs"]
mod tests;
