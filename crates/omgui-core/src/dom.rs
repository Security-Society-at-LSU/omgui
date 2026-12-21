use crate::schema;
use omgui_core_api::{DOCUMENT, Dom, Draft, ElementKind, Node, NodeId, Op, Patch, Value, JobKind, JobStatus, attr, schema::TEXT};
use omgui_util_api::error::{Errc, Result, err, fail};
use std::collections::HashSet;

pub(crate) fn require_node(dom: &Dom, id: NodeId) -> Result<&Node> {
    dom.get(id).ok_or_else(|| err(Errc::NotFound, format!("node {id} doesn't exist")))
}

pub trait DomEdit: Sized {
    fn from_parts(nodes: impl IntoIterator<Item = Node>, next_id: NodeId, seq: u64) -> Result<Self>;
    fn prepare(&self, draft: Draft, ts: i64) -> Patch;
    fn commit(&mut self, draft: Draft, ts: i64) -> Result<Patch>;
    fn apply(&mut self, patch: &Patch) -> Result<()>;
    fn check(&self, patch: &Patch) -> Result<()>;
}

impl DomEdit for Dom {
    fn from_parts(nodes: impl IntoIterator<Item = Node>, next_id: NodeId, seq: u64) -> Result<Self> {
        let corrupt = |msg: String| fail(Errc::Corrupt, msg);
        let mut dom = Self { seq, ..Self::default() };
        let mut roots = 0usize;
        let mut max = DOCUMENT;
        for node in nodes {
            let id = node.id;
            max = max.max(id);
            if node.parent == DOCUMENT {
                roots += 1;
                dom.root = Some(id);
            }
            if dom.nodes.insert(id, node).is_some() {
                return corrupt(format!("node {id} appears twice"));
            }
        }
        if !dom.is_empty() && roots != 1 {
            return corrupt(format!("expected one root, found {roots}"));
        }
        let mut seen = HashSet::with_capacity(dom.len());
        seen.extend(dom.root);
        let mut stack: Vec<_> = dom.root.into_iter().collect();
        while let Some(parent) = stack.pop() {
            let node = &dom.nodes[&parent];
            for child in node.children.iter().rev() {
                if !(dom.get(*child).is_some_and(|n| n.parent == parent) && seen.insert(*child)) {
                    return corrupt(format!("node {parent} lists child {child}, which is missing, listed twice or names another parent"));
                }
                stack.push(*child);
            }
            let activity = activity_of(node, dom.root);
            update_activity(&mut dom, parent, activity, Change::Restore);
        }
        if let Some(lost) = dom.nodes.keys().find(|id| !seen.contains(id)) {
            return corrupt(format!("node {lost} can't be reached from the root"));
        }
        if next_id <= max {
            return corrupt(format!("next id {next_id} isn't above node {max}"));
        }
        dom.last_id = next_id.0 - 1;
        Ok(dom)
    }

    fn prepare(&self, draft: Draft, ts: i64) -> Patch {
        let (node, op) = match draft {
            Draft::Insert { parent, index, kind, attrs, text } => {
                (self.next_id(), Op::Insert { parent, index, kind, attrs, text })
            }
            Draft::Set { node, name, value } => (node, Op::Set { name, value }),
            Draft::Append { node, text } => (node, Op::Append { text }),
            Draft::Remove { node } => (node, Op::Remove),
        };
        Patch { seq: self.seq + 1, node, ts, op }
    }

    fn commit(&mut self, draft: Draft, ts: i64) -> Result<Patch> {
        let patch = self.prepare(draft, ts);
        self.apply(&patch)?;
        Ok(patch)
    }

    fn apply(&mut self, patch: &Patch) -> Result<()> {
        self.check(patch)?;
        let id = patch.node;
        match &patch.op {
            Op::Insert { parent, index, kind, attrs, text } => {
                match self.nodes.get_mut(parent) {
                    Some(node) => node.children.insert(index.map_or(node.children.len(), |i| i as usize), id),
                    None => self.root = Some(id),
                }
                let (kind, parent, attrs, text) = (*kind, *parent, attrs.clone(), text.clone());
                let node = Node { id, kind, parent, children: Vec::new(), attrs, text, created: patch.ts };
                let activity = activity_of(&node, self.root);
                self.nodes.insert(id, node);
                update_activity(self, id, activity, Change::Add);
                self.last_id = id.0;
            }
            Op::Set { name, value } => {
                let node = self.nodes.get_mut(&id).expect("checked");
                let previous = matches!(name.as_str(), attr::STATUS | attr::KIND).then(|| activity_of(node, self.root));
                match (name.as_str(), value) {
                    (TEXT, Some(Value::Str(text))) => node.text.clone_from(text),
                    (TEXT, _) => node.text.clear(),
                    (_, Some(value)) => drop(node.attrs.insert(name.clone(), value.clone())),
                    (_, None) => drop(node.attrs.remove(name)),
                }
                if let Some(previous) = previous {
                    let current = activity_of(node, self.root);
                    if current != previous {
                        update_activity(self, id, previous, Change::Remove);
                        update_activity(self, id, current, Change::Add);
                    }
                }
            }
            Op::Append { text } => self.nodes.get_mut(&id).expect("checked").text.push_str(text),
            Op::Remove => {
                let parent = self.nodes[&id].parent;
                let doomed: Vec<NodeId> = self.descendants(id).map(|n| n.id).collect();
                for gone in doomed {
                    let node = self.nodes.remove(&gone).expect("descendant");
                    let activity = activity_of(&node, self.root);
                    update_activity(self, gone, activity, Change::Remove);
                }
                match self.nodes.get_mut(&parent) {
                    Some(node) => node.children.retain(|c| *c != id),
                    None => self.root = None,
                }
            }
        }
        self.seq = patch.seq;
        Ok(())
    }

    fn check(&self, patch: &Patch) -> Result<()> {
        if patch.seq != self.seq + 1 {
            return fail(Errc::Conflict, format!("patch seq {} applied to a DOM that expects {}", patch.seq, self.seq + 1));
        }
        let id = patch.node;
        match &patch.op {
            Op::Insert { parent, index, kind, attrs, .. } => {
                if id.0 <= self.last_id {
                    return fail(Errc::Conflict, format!("node id {id} was used before, the next free id is {}", self.next_id()));
                }
                let parent_kind = if *parent == DOCUMENT {
                    if self.root.is_some() {
                        return fail(Errc::AlreadyExists, "the document already has a root");
                    }
                    None
                } else {
                    let p = require_node(self, *parent)?;
                    let len = p.children.len();
                    if let Some(index) = *index && index as usize > len {
                        return fail(Errc::InvalidArgument, format!("index {index} is past the {len} children of node {parent}"));
                    }
                    Some(p.kind)
                };
                schema::validate_insert(parent_kind, *kind, attrs.iter().map(|(k, v)| (k.as_str(), v)))
            }
            Op::Set { name, value } => schema::validate_set(require_node(self, id)?.kind, name, value.as_ref()),
            Op::Append { .. } | Op::Remove => require_node(self, id).map(drop),
        }
    }
}

fn activity_of(node: &Node, root: Option<NodeId>) -> Activity {
    match node.kind {
        ElementKind::Turn if node.is_open_turn() => Activity::OpenTurn,
        ElementKind::Decision if node.is_waiting_decision() => Activity::Waiting,
        ElementKind::Job if Some(node.parent) == root
            && node.str_attr(attr::KIND) == Some(JobKind::Shell.as_str())
            && node.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()) => Activity::RunningShell,
        _ => Activity::None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Activity { None, OpenTurn, RunningShell, Waiting }

enum Change { Restore, Add, Remove }

fn update_activity(dom: &mut Dom, id: NodeId, activity: Activity, change: Change) {
    let count = |n: &mut usize| match change {
        Change::Remove => *n -= 1,
        _ => *n += 1,
    };
    match activity {
        Activity::OpenTurn => count(&mut dom.activity.open_turns),
        Activity::RunningShell => count(&mut dom.activity.running_shells),
        Activity::Waiting => match change {
            Change::Remove => dom.activity.waiting.retain(|&other| other != id),
            Change::Add if !dom.activity.waiting.is_empty() && dom.root().and_then(|root| root.children.last()) != Some(&id) => {
                let index = dom.iter().take_while(|node| node.id != id).filter(|node| node.is_waiting_decision()).count();
                dom.activity.waiting.insert(index, id);
            }
            _ => dom.activity.waiting.push(id),
        },
        Activity::None => {}
    }
}
