use omgui_journal::editor_files::JournalPrompt;
use omgui_harness_api::{Prompt, SessionState};
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{CallStatus, DecisionStatus, Dom, ElementKind as E, JobStatus, MessageStatus, NodeId, Role, TurnStatus, attr};
use omgui_util_api::error::Result;
use std::collections::HashMap;
use std::hash::Hash;

#[derive(Debug)]
pub struct OpenTurn<K> {
    pub node: NodeId,
    pub open: HashMap<K, NodeId>,
    pub waiting: Vec<NodeId>,
}

#[derive(Debug)]
pub enum EndEvent<'a, K> {
    Child { key: &'a K, node: NodeId },
    Decision(NodeId),
    Turn { node: NodeId, status: TurnStatus },
}

pub fn cancel_stale(dom: &Dom, w: &DomWriter) -> Result<()> {
    dom.iter().try_for_each(|node| match (node.kind, node.str_attr(attr::STATUS)) {
        (E::Message, Some("streaming")) => w.set(node.id, attr::STATUS, MessageStatus::Cancelled),
        (E::Turn, _) if node.is_open_turn() => w.close(node.id, TurnStatus::Cancelled),
        (E::Call, Some("running" | "pending")) => w.close(node.id, CallStatus::Cancelled),
        (E::Decision, Some("waiting")) => w.close(node.id, DecisionStatus::Cancelled),
        (E::Job, Some("running")) => w.close(node.id, JobStatus::Cancelled),
        _ => Ok(()),
    })
}

#[derive(Debug)]
pub struct TurnLedger<K: Hash + Eq> {
    pub session: NodeId,
    turn: Option<OpenTurn<K>>,
    closed: bool,
}

impl<K: Hash + Eq> TurnLedger<K> {
    pub fn new(session: NodeId) -> Self {
        Self { session, turn: None, closed: false }
    }

    pub fn from_dom(dom: &Dom) -> Self {
        let session = dom.root().map_or(omgui_core_api::DOCUMENT, |root| root.id);
        let mut ledger = Self::new(session);
        if let Some(turn) = dom.children_of_kind(session, E::Turn).last().filter(|t| t.is_open_turn()) {
            ledger.adopt(turn.id);
            for decision in dom.descendants(turn.id).filter(|n| n.is_waiting_decision()) {
                ledger.wait(decision.id);
            }
        }
        ledger
    }

    pub fn state(&self) -> SessionState {
        match &self.turn {
            _ if self.closed => SessionState::Closed,
            Some(turn) if !turn.waiting.is_empty() => SessionState::Waiting,
            Some(_) => SessionState::Running,
            None => SessionState::Idle,
        }
    }

    pub fn turn(&self) -> Option<&OpenTurn<K>> {
        self.turn.as_ref()
    }

    pub fn begin(&mut self, w: &DomWriter, p: &Prompt) -> Result<NodeId> {
        self.begin_with(w, Some(p))
    }

    pub fn begin_with(&mut self, w: &DomWriter, prompt: Option<&Prompt>) -> Result<NodeId> {
        let node = w.insert(self.session, E::Turn, [(attr::STATUS, TurnStatus::Running.as_str())], "")?;
        if let Some(p) = prompt {
            let by = [(attr::ROLE, Role::User.as_str()), (attr::STATUS, MessageStatus::Done.as_str()), (attr::BY, p.by.as_str())];
            w.commit(p.journal_message(node, by)?)?;
        }
        self.adopt(node);
        Ok(node)
    }

    pub fn adopt(&mut self, node: NodeId) {
        self.turn = Some(OpenTurn { node, open: HashMap::new(), waiting: Vec::new() });
    }

    pub fn open(&mut self, key: K, node: NodeId) {
        if let Some(turn) = &mut self.turn {
            turn.open.insert(key, node);
        }
    }

    pub fn get(&self, key: &K) -> Option<NodeId> {
        self.turn()?.open.get(key).copied()
    }

    pub fn take(&mut self, key: &K) -> Option<NodeId> {
        self.turn.as_mut()?.open.remove(key)
    }

    pub fn wait(&mut self, decision: NodeId) {
        if let Some(turn) = &mut self.turn {
            turn.waiting.push(decision);
        }
    }

    pub fn answered(&mut self, decision: NodeId) {
        if let Some(turn) = &mut self.turn {
            turn.waiting.retain(|d| *d != decision);
        }
    }

    pub fn end_turn(&mut self, w: &DomWriter, status: TurnStatus, mut hook: impl FnMut(EndEvent<'_, K>)) -> Result<()> {
        let Some(turn) = self.turn.take() else { return Ok(()) };
        let child_status = if status == TurnStatus::Error { CallStatus::Error } else { CallStatus::Cancelled };
        for (key, &node) in &turn.open {
            w.set(node, attr::STATUS, child_status)?;
            hook(EndEvent::Child { key, node });
        }
        for decision in turn.waiting {
            w.close(decision, DecisionStatus::Cancelled)?;
            hook(EndEvent::Decision(decision));
        }
        w.close(turn.node, status)?;
        hook(EndEvent::Turn { node: turn.node, status });
        Ok(())
    }

    pub fn close(&mut self) {
        self.closed = true;
    }
}
