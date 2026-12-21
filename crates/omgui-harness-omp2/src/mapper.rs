use omgui_journal::editor_files::JournalPrompt;
use super::HARNESS;
use super::wire::{BODY, DomEvent, Frame, Handle, Input, NodeSpec, Op, ROOT, Reply, Snapshot, SnapshotNode, StreamOp, Tag};
use omgui_codec::ledger::TurnLedger;
use omgui_rpc::rpc::id_key;
use omgui_harness_api::{Answer, Prompt};
use omgui_util_api::error::{Errc, Error, Result};
use omgui_core_api::schema::{self, TEXT};
use omgui_core_api::writer::DomWriter;
use omgui_journal::todo::is_harness_root_todo;
use omgui_core_api::{Attrs, DecisionStatus, Dom, Draft, ElementKind as K, IntoAttrs, TurnStatus, Value, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use serde_json::Value as Json;
use std::collections::{BTreeMap, HashMap, HashSet};

pub const HANDLE_ATTR: &str = "x-omp2-handle";
const DROPPED: &str = "order";

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Element { Turn, User, Block, Call, Input, Result, Usage, Todo, Job, Subagent, Compaction }
use Element as E;

impl Element {
    fn kind(self) -> K {
        match self {
            E::Turn => K::Turn, E::User | E::Block => K::Message, E::Call => K::Call, E::Input => K::Input, E::Result => K::Result,
            E::Usage => K::Usage, E::Todo => K::Todo, E::Job | E::Subagent => K::Job, E::Compaction => K::Compaction,
        }
    }
}

#[derive(Copy, Clone, PartialEq)]
enum Rule { Flatten, Assistant, Element(Element), Ext }

const ELEMENTS: [(&str, Element); 9] = [("turn", E::Turn), ("user", E::User), ("item", E::Todo), ("job", E::Job), ("subagent", E::Subagent), ("compaction", E::Compaction), ("input", E::Input), ("result", E::Result), ("usage", E::Usage)];

fn rule(tag: &Tag, parent_tag: &Tag, parent: Option<K>) -> Rule {
    let Some(parent) = parent else { return Rule::Ext };
    let element = match (tag.custom, tag.name.as_str()) {
        (true, "assistant-content") if parent == K::Turn && parent_tag.is("assistant") => E::Block,
        (true, _) if parent == K::Turn && parent_tag.is("turn") => E::Call,
        (true, _) => return Rule::Ext,
        (_, "meta" | "body" | "todo" | "jobs") => return Rule::Flatten,
        (_, "assistant") => return Rule::Assistant,
        (_, name) => match ELEMENTS.iter().find(|(n, _)| *n == name) {
            Some((_, e)) => *e,
            None => return Rule::Ext,
        },
    };
    if element.kind().spec().parents.contains(&parent) { Rule::Element(element) } else { Rule::Ext }
}

fn dest(e: Element, prop: &str) -> Option<&'static str> {
    Some(match (e, prop) {
        (E::Turn | E::User | E::Job | E::Subagent, "id") => attr::ID,
        (E::User | E::Block | E::Input | E::Result, "text") | (E::Todo, "label") | (E::Compaction, "summary") => TEXT,
        (E::User, "author") => attr::BY,
        (E::Block, "kind") => attr::KIND,
        (E::Call, "id") => attr::CALL_ID,
        (E::Call | E::Job | E::Subagent, "status") => attr::STATUS,
        (E::Call, "i") | (E::Job | E::Subagent, "label") => attr::TITLE,
        (E::Job | E::Subagent, "agent") => attr::AGENT,
        (E::Job | E::Subagent, "exit") => attr::EXIT_CODE,
        (E::Result, "truncated") => attr::TRUNCATED,
        (E::Usage, "tokens-in") => attr::INPUT_TOKENS,
        (E::Usage, "tokens-out") => attr::OUTPUT_TOKENS,
        (E::Usage, "cache-read") => attr::CACHE_READ_TOKENS,
        (E::Usage, "cache-write") => attr::CACHE_WRITE_TOKENS,
        (E::Usage, "cost-nano-usd") => attr::COST,
        (E::Usage, "duration-ms") => attr::DURATION_MS,
        (E::Usage, "model") => attr::MODEL,
        (E::Todo, "status") => attr::STATE,
        (E::Todo, "phase") => attr::PHASE,
        (E::Compaction, "tokens-before") => attr::TOKENS_BEFORE,
        _ => return None,
    })
}

fn fixed_attrs(e: Element, tag: &Tag) -> Attrs {
    let fixed: &[(&str, &str)] = match e {
        E::Turn => &[(attr::STATUS, "running")],
        E::User => &[(attr::ROLE, "user"), (attr::STATUS, "done")],
        E::Block => &[(attr::ROLE, "assistant"), (attr::STATUS, "streaming")],
        E::Call => &[(attr::TOOL, tag.name.as_str()), (attr::STATUS, "running")],
        E::Input => &[(attr::FORMAT, "json")],
        E::Job => &[(attr::KIND, "shell")],
        E::Subagent => &[(attr::KIND, "subagent")],
        _ => &[],
    };
    fixed.iter().copied().into_attrs()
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

enum Pending { Approval { prompt_id: String, allow_session: bool }, Select { id: Json, options: Vec<String> } }

pub struct Omp2Mapper {
    pub(crate) ledger: TurnLedger<String>,
    high_water: u64,
    tree: HashMap<Handle, Node>,
    ids: HashMap<Handle, NodeId>,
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
        let (tree, ids, back, streams, calls, decisions) = Default::default();
        Self { ledger, high_water: 0, tree, ids, back, streams, pending: None, turn: None, open: BTreeMap::new(), calls, decisions }
    }

    pub fn from_dom(dom: &Dom) -> Self {
        let mut mapper = Self::with_ledger(TurnLedger::from_dom(dom));
        let root = dom.get(mapper.ledger.session);
        for node in dom.iter() {
            if root.is_some_and(|root| node.kind == K::Todo && node.parent == root.id && !is_harness_root_todo(root, node)) {
                continue;
            }
            if let Some(h) = node.int_attr(HANDLE_ATTR).and_then(|h| u64::try_from(h).ok()) {
                mapper.bind(Handle(h), node.id, node.parent);
            }
            if let (K::Call, Some(call_id)) = (node.kind, node.str_attr(attr::CALL_ID)) {
                mapper.calls.insert(call_id.to_owned(), node.id);
            }
        }
        mapper.turn = dom.root().and_then(|root| dom.children_of_kind(root.id, K::Turn).last().map(|n| n.id));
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

    fn turn_seen(&mut self, id: NodeId) {
        self.turn = Some(id);
        if self.ledger.turn().is_some_and(|t| t.node != id) {
            self.ledger.adopt(id);
        }
    }

    fn frame(&mut self, w: &DomWriter, frame: Frame) -> Result<()> {
        match frame {
            Frame::AgentEnd { cancelled, error } => {
                for (decision, _) in std::mem::take(&mut self.decisions) {
                    w.close(decision, DecisionStatus::Cancelled)?;
                    self.ledger.answered(decision);
                }
                if let (Some(error), Some(turn)) = (&error, self.turn) {
                    w.ext(turn, HARNESS, "error", error)?;
                }
                self.finish(w, if error.is_some() { TurnStatus::Error } else if cancelled { TurnStatus::Cancelled } else { TurnStatus::Done })
            }
            Frame::ToolApprovalRequest { prompt_id, tool_call_id, title, body, scopes, timeout_ms } => {
                let call = tool_call_id.and_then(|c| self.calls.get(&c).copied());
                let allow_session = scopes.as_deref().is_none_or(|scopes| scopes.iter().any(|s| s == "session"));
                let options: Vec<Value> = [Some(answer::ALLOW_ONCE), allow_session.then_some(answer::ALLOW_SESSION), Some(answer::DENY)]
                    .into_iter()
                    .flatten()
                    .map(Value::from)
                    .collect();
                let mut attrs = vec![
                    (attr::KIND, Value::from(DecisionKind::Approval)),
                    (attr::OPTIONS, Value::List(options)),
                    (attr::REQUEST_ID, prompt_id.as_str().into()),
                ];
                attrs.extend(call.map(|c| (attr::CALL, c.into())).into_iter().chain(title.map(|t| (attr::TITLE, t.into()))).chain(timeout_ms.map(|t| (attr::TIMEOUT_MS, t.into()))));
                self.decide(w, call, attrs, body.unwrap_or_default(), Pending::Approval { prompt_id, allow_session })
            }
            Frame::ExtensionUiRequest { id, method, title, options, multi } if method == "select" => {
                let attrs = vec![(attr::KIND, Value::from(DecisionKind::Question)), (attr::REQUEST_ID, id_key(&id).into()), (attr::OPTIONS, options.clone().into()), (attr::MULTI, multi.into())];
                self.decide(w, None, attrs, title.unwrap_or_default(), Pending::Select { id, options })
            }
            _ => Ok(()),
        }
    }

    fn decide(&mut self, w: &DomWriter, call: Option<NodeId>, mut attrs: Vec<(&str, Value)>, text: String, pending: Pending) -> Result<()> {
        let turn = self.running_turn();
        attrs.extend([(attr::STATUS, DecisionStatus::Waiting.into()), (attr::CREATED, Value::Int(w.now()))]);
        let decision = w.insert(call.or(turn).unwrap_or(self.ledger.session), K::Decision, attrs, text)?;
        self.decisions.insert(decision, pending);
        if let Some(turn) = turn {
            w.set(turn, attr::STATUS, TurnStatus::Waiting)?;
            self.ledger.wait(decision);
        }
        Ok(())
    }

    fn dom(&mut self, w: &DomWriter, event: DomEvent) -> Result<()> {
        if self.tree.is_empty() && !matches!(event, DomEvent::Snapshot { .. }) {
            if !self.ids.is_empty() {
                return Err(bad("a resumed session must start with a snapshot"));
            }
            let node = |h, tag: &str, kids: &[u64]| SnapshotNode { handle: Handle(h), parent: (h > 1).then_some(ROOT), node: NodeSpec { tag: tag.to_owned().into(), props: Vec::new(), kids: kids.iter().copied().map(Handle).collect(), content: None } };
            let nodes = vec![node(1, "session", &[2, 3, 4]), node(2, "meta", &[]), node(3, "body", &[]), node(4, "queues", &[])];
            self.reset(w, Snapshot { high_water: 4, nodes, streams: Vec::new() })?;
        }
        match event {
            DomEvent::Patch { data } => data.ops.into_iter().try_for_each(|op| self.op(w, op)),
            DomEvent::Stream { sid, op, node, prop, text } => self.stream(w, sid, op, node.zip(prop.map(|p| p.0)), text),
            DomEvent::Snapshot { data } => self.reset(w, data),
        }
    }

    fn node(&self, h: Handle) -> Result<&Node> { self.tree.get(&h).ok_or_else(|| unknown(h)) }
    fn node_mut(&mut self, h: Handle) -> Result<&mut Node> { self.tree.get_mut(&h).ok_or_else(|| unknown(h)) }
    fn kids(&self, h: Handle) -> &[Handle] { self.tree.get(&h).map_or(&[], |n| &n.kids) }
    fn target(&self, h: Handle) -> Option<Target> { self.tree.get(&h).map(|n| n.target) }

    fn bind(&mut self, h: Handle, id: NodeId, parent: NodeId) {
        self.ids.insert(h, id);
        self.back.insert(id, (h, parent));
    }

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

    fn app_index(&self, origin: Handle, h: Handle, replay: Replay<'_>) -> Option<u32> {
        if replay.is_some() {
            return None;
        }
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
        self.open.retain(|id, _| !gone.contains(id));
        self.calls.retain(|_, id| !gone.contains(id));
        self.streams.retain(|_, s| !matches!(s, Stream::Text(id) if gone.contains(id)));
        self.turn = self.turn.filter(|t| !gone.contains(t));
    }

    fn detach(&mut self, w: &DomWriter, h: Handle, new_parent: Option<Handle>) -> Result<()> {
        let parent = self.node(h)?.parent;
        if let Some(to) = new_parent {
            self.node(to)?;
        }
        self.app_nodes(&[h], None).flatten().try_for_each(|id| w.remove(id))?;
        let (mut stack, mut gone) = (vec![h], HashSet::new());
        while let Some(at) = stack.pop() {
            gone.extend(self.ids.remove(&at).inspect(|id| { self.back.remove(id); }));
            if let Some(node) = self.tree.get_mut(&at) {
                gone.extend(match node.target { Target::Node(id, _) => Some(id), _ => None });
                node.target = Target::Unset;
                stack.extend(&node.kids);
                if new_parent.is_none() {
                    self.tree.remove(&at);
                } else if at == h {
                    node.parent = new_parent;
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
        let (h, parent, after, visit) = match op {
            Op::Set(_, h, prop, value) => return self.set_prop(w, h, prop.0, value),
            Op::Rm(_, h) => return self.detach(w, h, None),
            Op::Ins(_, parent, after, spec) => {
                self.node(parent)?;
                self.high_water += 1;
                let h = Handle(self.high_water);
                self.tree.insert(h, Node::new(spec, Some(parent)));
                (h, parent, after, Visit::Insert)
            }
            Op::Mv(_, h, parent, after) => {
                self.detach(w, h, Some(parent))?;
                (h, parent, after, Visit::Move)
            }
        };
        let kids = &mut self.node_mut(parent)?.kids;
        let at = after.and_then(|a| kids.iter().position(|k| *k == a)).map_or(0, |i| i + 1);
        kids.insert(at, h);
        self.materialize(w, h, visit, None)
    }

    fn set_prop(&mut self, w: &DomWriter, h: Handle, prop: String, value: Json) -> Result<()> {
        let node = self.node_mut(h)?;
        if prop == DROPPED {
            return Ok(());
        }
        match node.props.iter_mut().find(|(key, _)| *key == prop) {
            Some((_, current)) => current.clone_from(&value),
            None => node.props.push((prop.clone(), value.clone())),
        }
        self.on_set(w, h, &prop, &value, true)
    }

    fn materialize(&mut self, w: &DomWriter, h: Handle, visit: Visit, replay: Replay<'_>) -> Result<()> {
        let existing = self.ids.get(&h).copied().filter(|_| visit == Visit::Reconcile);
        let node = self.node(h)?;
        if h == ROOT && (node.parent.is_none() || (visit == Visit::Reconcile && existing.is_none())) {
            self.restore(w, h, replay, existing.map_or(Target::Root, |id| Target::Node(id, None)))?;
        } else {
            let wire_parent = node.parent.ok_or_else(|| bad("a node without a parent"))?;
            let source = self.node(wire_parent)?;
            let parent = match source.target {
                Target::Root => AppParent { origin: wire_parent, id: self.ledger.session, kind: Some(K::Session) },
                Target::Node(id, e) => AppParent { origin: wire_parent, id, kind: e.map(Element::kind) },
                Target::Flat(parent) => parent,
                Target::Unset => return Err(unknown(wire_parent)),
            };
            match (existing, rule(&node.tag, &source.tag, parent.kind)) {
                (Some(id), Rule::Element(e)) => self.restore(w, h, replay, Target::Node(id, Some(e)))?,
                (Some(_), Rule::Assistant) | (None, Rule::Flatten) => self.restore(w, h, replay, Target::Flat(parent))?,
                (Some(id), _) => self.restore(w, h, replay, Target::Node(id, None))?,
                (None, Rule::Assistant) => self.node_mut(h)?.target = Target::Flat(parent),
                (None, Rule::Element(e)) => self.insert_element(w, h, parent, e, visit == Visit::Insert, replay)?,
                (None, Rule::Ext) => self.insert_ext(w, h, parent, replay)?,
            }
        }
        self.node(h)?.kids.clone().into_iter().try_for_each(|kid| self.materialize(w, kid, Visit::Reconcile, replay))
    }

    fn insert_element(&mut self, w: &DomWriter, h: Handle, app: AppParent, e: Element, insert: bool, replay: Replay<'_>) -> Result<()> {
        let pending = match (e, &mut self.pending) {
            (E::Turn, Some((turn, _))) if app.id == self.ledger.session => Some(*turn),
            (E::User, Some((turn, user))) if app.id == *turn => user.take(),
            _ => None,
        };
        if let Some(id) = pending.filter(|id| !self.back.contains_key(id)) {
            self.bind(h, id, app.id);
            w.set(id, HANDLE_ATTR, Value::from(h.0))?;
            for (prop, value) in self.node(h)?.props.clone() {
                if !matches!(dest(e, &prop), Some(TEXT | attr::BY | attr::STATUS)) {
                    self.write(w, id, e, &prop, &value, replay.is_none())?;
                }
            }
            self.node_mut(h)?.target = Target::Node(id, Some(e));
            return Ok(());
        }
        let node = self.node(h)?;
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
        let mut text = node.content.clone().unwrap_or_default();
        for (prop, value) in &node.props {
            match element_write(e, prop, value) {
                (name, Some(Value::Str(t))) if name == TEXT => text = t,
                (name, Some(v)) if name != TEXT => { attrs.insert(name, v); }
                _ => {}
            }
            if dest(e, prop) == Some(TEXT) && let Some(&seeded) = replay.and_then(|streams| streams.get(&(h, prop.as_str()))) {
                seeded.clone_into(&mut text);
            }
        }
        attrs.insert(HANDLE_ATTR.to_owned(), Value::from(h.0));
        if omgui_core::schema::validate_insert(app.kind, e.kind(), attrs.iter().map(|(k, v)| (k.as_str(), v))).is_err() {
            return self.insert_ext(w, h, app, replay);
        }
        let status = attrs.get(attr::STATUS).and_then(Value::as_str);
        let open = matches!((e, status), (E::Block, Some("streaming")) | (E::Call, Some("pending" | "running")));
        let call_id = attrs.get(attr::CALL_ID).and_then(Value::as_str).map(str::to_owned);
        let id = w.commit(Draft::Insert { parent: app.id, index: self.app_index(app.origin, h, replay), kind: e.kind(), attrs, text })?;
        self.bind(h, id, app.id);
        self.node_mut(h)?.target = Target::Node(id, Some(e));
        if e == E::Turn {
            self.turn_seen(id);
        } else if open {
            self.open.insert(id, e == E::Call);
        }
        self.calls.extend(call_id.filter(|_| e == E::Call).map(|c| (c, id)));
        Ok(())
    }

    fn insert_ext(&mut self, w: &DomWriter, h: Handle, app: AppParent, replay: Replay<'_>) -> Result<()> {
        let node = self.node(h)?;
        let mut attrs = Attrs::from([(attr::HARNESS.to_owned(), Value::from(HARNESS)), (attr::TYPE.to_owned(), Value::from(node.tag.name.as_str())), (HANDLE_ATTR.to_owned(), Value::from(h.0))]);
        attrs.extend(node.props.iter().filter_map(|(prop, v)| Some((x(prop), to_value(v)?))));
        let text = node.content.clone().unwrap_or_default();
        let id = w.commit(Draft::Insert { parent: app.id, index: self.app_index(app.origin, h, replay), kind: K::Ext, attrs, text })?;
        self.bind(h, id, app.id);
        self.node_mut(h)?.target = Target::Node(id, None);
        Ok(())
    }

    fn write(&mut self, w: &DomWriter, id: NodeId, e: Element, prop: &str, v: &Json, live: bool) -> Result<()> {
        let (mut name, mut value) = element_write(e, prop, v);
        if omgui_core::schema::validate_set(e.kind(), &name, value.as_ref()).is_err() {
            (name, value) = (x(prop), to_value(v));
        }
        let status = value.as_ref().and_then(Value::as_str).filter(|_| name == attr::STATUS);
        let terminal = matches!(status, Some("done" | "error" | "cancelled"));
        let failed = status == Some("error");
        let call = e == E::Call && status.is_some();
        w.commit(Draft::Set { node: id, name, value })?;
        if call && terminal {
            self.open.remove(&id);
        } else if call {
            self.open.insert(id, true);
        }
        if terminal && live && matches!(e, E::Call | E::Job | E::Subagent) {
            w.set(id, attr::ENDED, w.now())?;
        }
        if call && failed && let Some(result) = self.result_of(id) {
            w.set(result, attr::IS_ERROR, true)?;
        }
        Ok(())
    }

    fn result_of(&self, call: NodeId) -> Option<NodeId> {
        let (h, _) = self.back.get(&call)?;
        self.kids(*h).iter().find_map(|k| match self.target(*k)? { Target::Node(id, Some(E::Result)) => Some(id), _ => None })
    }

    fn on_set(&mut self, w: &DomWriter, h: Handle, prop: &str, value: &Json, live: bool) -> Result<()> {
        let node = self.node(h)?;
        let (target, name) = match node.target {
            Target::Unset => return Err(unknown(h)),
            Target::Root if prop == "name" && matches!(value, Json::String(_) | Json::Null) => (self.ledger.session, attr::TITLE.to_owned()),
            Target::Root => (self.ledger.session, x(prop)),
            Target::Flat(_) if node.tag.is("assistant") => return self.assistant_set(w, h, prop, value),
            Target::Flat(parent) => (parent.id, x(&format!("{}-{prop}", node.tag.name))),
            Target::Node(id, Some(e)) => return self.write(w, id, e, prop, value, live),
            Target::Node(id, None) => (id, x(prop)),
        };
        w.commit(Draft::Set { node: target, name, value: to_value(value) }).map(drop)
    }

    fn assistant_set(&mut self, w: &DomWriter, h: Handle, prop: &str, value: &Json) -> Result<()> {
        if matches!(prop, "text" | "thinking") {
            return Ok(());
        }
        let blocks: Vec<NodeId> = self.kids(h).iter().filter_map(|k| match self.target(*k)? { Target::Node(id, Some(E::Block)) => Some(id), _ => None }).collect();
        let name = if prop == "model" { attr::MODEL.to_owned() } else { x(prop) };
        let status = value.as_str().map_or("done", stop_status);
        for id in blocks {
            if prop == "stop-reason" && (self.open.remove(&id).is_some() || status != "done") {
                w.set(id, attr::STATUS, status)?;
            }
            w.commit(Draft::Set { node: id, name: name.clone(), value: to_value(value) })?;
        }
        Ok(())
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
        let stale: HashSet<NodeId> = self.ids.iter().filter(|(h, _)| !self.tree.contains_key(h)).map(|(_, id)| *id).collect();
        if !stale.is_empty() {
            for id in stale.iter().filter(|id| !self.back.get(id).is_some_and(|(_, parent)| self.under(*parent, &stale))) {
                w.remove(*id)?;
            }
            let gone: HashSet<NodeId> = self.back.keys().copied().filter(|id| self.under(*id, &stale)).collect();
            for (h, _) in gone.iter().filter_map(|id| self.back.remove(id)) {
                self.ids.remove(&h);
            }
            self.forget(&gone);
        }
        let streams = snapshot.streams.iter().map(|s| ((s.node, s.prop.0.as_str()), s.text.as_str())).collect();
        self.materialize(w, ROOT, Visit::Reconcile, Some(&streams))?;
        snapshot.streams.into_iter().try_for_each(|s| self.open_stream(s.sid, s.node, s.prop.0, Some(s.text)))
    }

    fn restore(&mut self, w: &DomWriter, h: Handle, replay: Replay<'_>, target: Target) -> Result<()> {
        let node = self.node_mut(h)?;
        node.target = target;
        let props = node.props.clone();
        for (prop, value) in &props {
            self.on_set(w, h, prop, value, replay.is_none())?;
        }
        if let Target::Node(id, Some(e)) = target {
            if e == E::Turn {
                self.turn_seen(id);
            }
            for (prop, value) in props {
                match (dest(e, &prop), replay.and_then(|streams| streams.get(&(h, prop.as_str()))), value) {
                    (Some(TEXT), Some(&text), _) => w.set_text(id, text)?,
                    (Some(attr::CALL_ID), _, Json::String(call_id)) => { self.calls.insert(call_id, id); }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub fn input(&mut self, w: &DomWriter, input: Input) -> Result<()> {
        match input {
            Input::Dom(event) => self.dom(w, event),
            Input::Frame(frame) => self.frame(w, frame),
        }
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

#[derive(PartialEq)]
enum Visit { Insert, Move, Reconcile }

#[cfg(test)]
#[path = "mapper_tests.rs"]
mod tests;
