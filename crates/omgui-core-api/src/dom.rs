use crate::{Attrs, DecisionKind, DecisionStatus, ElementKind, JobStatus, MessageKind, NodeId, Role, TurnStatus, Value, attr};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub kind: ElementKind,
    pub parent: NodeId,
    pub children: Vec<NodeId>,
    pub attrs: Attrs,
    pub text: String,
    #[serde(default)]
    pub created: i64,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&Value> { self.attrs.get(name) }
    pub fn str_attr(&self, name: &str) -> Option<&str> { self.attr(name)?.as_str() }
    pub fn int_attr(&self, name: &str) -> Option<i64> { self.attr(name)?.as_int() }
    pub fn bool_attr(&self, name: &str) -> Option<bool> { self.attr(name)?.as_bool() }

    fn has(&self, element: ElementKind, name: &str, value: impl Into<&'static str>) -> bool {
        self.kind == element && self.str_attr(name) == Some(value.into())
    }

    pub fn is_done_turn(&self) -> bool { self.has(ElementKind::Turn, attr::STATUS, TurnStatus::Done) }
    pub fn is_running_job(&self) -> bool { self.has(ElementKind::Job, attr::STATUS, JobStatus::Running) }
    pub fn is_waiting_decision(&self) -> bool { self.has(ElementKind::Decision, attr::STATUS, DecisionStatus::Waiting) }
    pub fn is_user_message(&self) -> bool { self.has(ElementKind::Message, attr::ROLE, Role::User) }
    pub fn is_assistant_message(&self) -> bool { self.has(ElementKind::Message, attr::ROLE, Role::Assistant) }
    pub fn is_thinking(&self) -> bool { self.has(ElementKind::Message, attr::KIND, MessageKind::Thinking) }

    pub fn is_waiting_approval(&self) -> bool {
        self.is_waiting_decision() && self.str_attr(attr::KIND) == Some(DecisionKind::Approval.into())
    }

    pub fn is_open_turn(&self) -> bool {
        self.kind == ElementKind::Turn
            && matches!(self.str_attr(attr::STATUS).and_then(TurnStatus::parse), Some(TurnStatus::Running | TurnStatus::Waiting))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActivityIndex {
    pub open_turns: usize,
    pub running_shells: usize,
    pub waiting: Vec<NodeId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dom {
    pub nodes: HashMap<NodeId, Node>,
    pub root: Option<NodeId>,
    pub last_id: u64,
    pub seq: u64,
    pub activity: ActivityIndex,
}

impl Dom {
    pub fn new() -> Self { Self::default() }

    pub fn seq(&self) -> u64 { self.seq }
    pub fn next_id(&self) -> NodeId { NodeId(self.last_id + 1) }
    pub fn root(&self) -> Option<&Node> { self.get(self.root?) }
    pub fn get(&self, id: NodeId) -> Option<&Node> { self.nodes.get(&id) }
    pub fn contains(&self, id: NodeId) -> bool { self.nodes.contains_key(&id) }
    pub fn len(&self) -> usize { self.nodes.len() }
    pub fn is_empty(&self) -> bool { self.nodes.is_empty() }
    pub fn has_open_turn(&self) -> bool { self.activity.open_turns != 0 }
    pub fn has_running_shell(&self) -> bool { self.activity.running_shells != 0 }

    pub fn waiting_decisions(&self) -> impl ExactSizeIterator<Item = &Node> {
        self.activity.waiting.iter().map(|id| &self.nodes[id])
    }

    pub fn children(&self, id: NodeId) -> impl DoubleEndedIterator<Item = &Node> {
        self.get(id).into_iter().flat_map(|n| &n.children).filter_map(|&c| self.get(c))
    }

    pub fn children_of_kind(&self, id: NodeId, kind: ElementKind) -> impl DoubleEndedIterator<Item = &Node> {
        self.children(id).filter(move |n| n.kind == kind)
    }

    pub fn first_user_message(&self, turn: NodeId) -> Option<&Node> {
        self.children(turn).find(|node| node.is_user_message())
    }

    pub fn turns(&self) -> impl DoubleEndedIterator<Item = &Node> {
        self.root.into_iter().flat_map(|id| self.children_of_kind(id, ElementKind::Turn))
    }

    pub fn descendants(&self, id: NodeId) -> impl Iterator<Item = &Node> {
        let mut pending = Vec::<&[NodeId]>::new();
        std::iter::successors(self.get(id), move |&node| {
            let siblings = if node.children.is_empty() { pending.pop()? } else { node.children.as_slice() };
            let (&first, rest) = siblings.split_first()?;
            if !rest.is_empty() { pending.push(rest); }
            self.get(first)
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.root.into_iter().flat_map(|root| self.descendants(root))
    }

    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = &Node> {
        std::iter::successors(self.get(id), |n| self.get(n.parent)).skip(1)
    }
}
