use omgui_journal::editor_files::JournalPrompt;
use omgui_journal::todo::is_harness_root_todo;
use omgui_harness_api::{Prompt, SessionState};
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{CallStatus, DecisionKind, DecisionStatus, Dom, Draft, ElementKind as E, MessageKind, MessageStatus, NodeId, Role, TurnStatus, Value, answer, attr};
use omgui_util_api::error::Result;

pub const DELEGATION_POLICY: &str = "delegation-policy";

pub fn approval_options(session: bool) -> Value {
    let options = [Some(answer::ALLOW_ONCE), session.then_some(answer::ALLOW_SESSION), Some(answer::DENY)];
    Value::List(options.into_iter().flatten().map(Value::from).collect())
}

pub fn record_policy_denial(w: &DomWriter, parent: NodeId, call: Option<NodeId>, request: String, title: &str) -> Result<()> {
    let now = w.now();
    let attrs = [
        (attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Answered.into()),
        (attr::ANSWER, Value::List(vec![answer::DENY.into()])), (attr::BY, DELEGATION_POLICY.into()),
        (attr::REQUEST_ID, request.into()), (attr::TITLE, title.into()),
        (attr::CREATED, now.into()), (attr::ENDED, now.into()),
    ];
    let attrs = attrs.into_iter().chain(call.map(|call| (attr::CALL, call.into()))).collect::<Vec<_>>();
    w.insert(call.unwrap_or(parent), E::Decision, attrs, "").map(drop)
}

#[derive(Debug)]
pub struct OpenTurn {
    pub node: NodeId,
    pub waiting: Vec<NodeId>,
}

pub fn cancel_stale(dom: &Dom, w: &DomWriter) -> Result<()> {
    dom.iter().try_for_each(|node| match (node.kind, node.str_attr(attr::STATUS)) {
        (E::Message, Some("streaming")) => w.set(node.id, attr::STATUS, MessageStatus::Cancelled),
        (E::Turn, Some("running" | "waiting"))
        | (E::Call, Some("running" | "pending"))
        | (E::Decision, Some("waiting"))
        | (E::Job, Some("running")) => w.close(node.id, "cancelled"),
        _ => Ok(()),
    })
}

pub fn assistant_attrs(thinking: bool, model: Option<&str>, id: Option<&str>) -> impl Iterator<Item = (&'static str, Value)> + use<> {
    [(attr::ROLE, Value::from(Role::Assistant)), (attr::STATUS, MessageStatus::Streaming.into())].into_iter()
        .chain(thinking.then(|| (attr::KIND, MessageKind::Thinking.into())))
        .chain(model.map(|name| (attr::MODEL, name.into())))
        .chain(id.map(|id| (attr::ID, id.into())))
}

pub fn insert_result(
    w: &DomWriter, call: NodeId, text: impl Into<String>, is_error: Option<bool>, attrs: impl IntoIterator<Item = (&'static str, Value)>,
) -> Result<NodeId> {
    w.insert(call, E::Result, attrs.into_iter().chain(is_error.map(|error| (attr::IS_ERROR, Value::Bool(error)))), text)
}

pub fn update_attr<T: Into<Value> + PartialEq>(w: &DomWriter, node: NodeId, name: &str, before: Option<T>, after: Option<T>) -> Result<bool> {
    if before == after {
        return Ok(false);
    }
    w.commit(Draft::Set { node, name: name.to_owned(), value: after.map(Into::into) })?;
    Ok(true)
}

pub fn sync_attr<T: PartialEq + Clone + Into<Value>>(w: &DomWriter, node: NodeId, name: &str, current: &mut T, value: T) -> Result<()> {
    if *current != value {
        w.set(node, name, value.clone())?;
        *current = value;
    }
    Ok(())
}

#[derive(Debug)]
pub struct TurnLedger {
    pub session: NodeId,
    turn: Option<OpenTurn>,
    closed: bool,
}

impl TurnLedger {
    pub fn new(session: NodeId) -> Self {
        Self { session, turn: None, closed: false }
    }

    pub fn from_dom(dom: &Dom) -> Self {
        let Some(root) = dom.root() else { return Self::new(omgui_core_api::DOCUMENT) };
        let mut ledger = Self::new(root.id);
        if let Some(turn) = dom.turns().next_back().filter(|n| n.is_open_turn()) {
            ledger.adopt(turn.id).waiting = dom.descendants(turn.id).filter(|n| n.is_waiting_decision()).map(|n| n.id).collect();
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

    pub fn turn(&self) -> Option<&OpenTurn> {
        self.turn.as_ref()
    }

    pub fn active(&self) -> Option<NodeId> {
        self.turn().map(|turn| turn.node)
    }

    pub fn resume_if(&self, w: &DomWriter, ready: impl FnOnce(&OpenTurn) -> bool) -> Result<()> {
        if let Some(turn) = self.turn().filter(|turn| ready(turn)) {
            w.set(turn.node, attr::STATUS, TurnStatus::Running)?;
        }
        Ok(())
    }

    pub fn sync_session_text(&self, w: &DomWriter, key: &str, current: &mut Option<String>, next: Option<&str>) -> Result<()> {
        if update_attr(w, self.session, key, current.as_deref(), next)? {
            *current = next.map(str::to_owned);
        }
        Ok(())
    }

    pub fn begin(&mut self, w: &DomWriter, prompt: Option<&Prompt>) -> Result<NodeId> {
        let node = w.insert(self.session, E::Turn, [(attr::STATUS, TurnStatus::Running)], "")?;
        if let Some(p) = prompt {
            let by = [(attr::ROLE, Role::User.as_str()), (attr::STATUS, MessageStatus::Done.as_str()), (attr::BY, p.by.as_str())];
            w.commit(p.journal_message(node, by)?)?;
        }
        self.adopt(node);
        Ok(node)
    }

    pub fn adopt(&mut self, node: NodeId) -> &mut OpenTurn {
        self.turn.insert(OpenTurn { node, waiting: Vec::new() })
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

    pub fn end_turn(
        &mut self, w: &DomWriter, status: TurnStatus, children: impl IntoIterator<Item = NodeId>, mut decision_closed: impl FnMut(NodeId),
    ) -> Result<Option<OpenTurn>> {
        let Some(turn) = self.turn.take() else { return Ok(None) };
        let child_status = if status == TurnStatus::Error { CallStatus::Error } else { CallStatus::Cancelled };
        for node in children {
            w.set(node, attr::STATUS, child_status)?;
        }
        for &decision in &turn.waiting {
            w.close(decision, DecisionStatus::Cancelled)?;
            decision_closed(decision);
        }
        w.close(turn.node, status)?;
        Ok(Some(turn))
    }

    pub fn close(&mut self) {
        self.closed = true;
    }
}

pub fn sync_todos<const N: usize>(
    w: &DomWriter, session: NodeId, rows: impl IntoIterator<Item = (String, [(&'static str, Option<Value>); N])>,
) -> Result<()> {
    let mut rows = rows.into_iter();
    let mut drafts = Vec::new();
    w.read(&mut |dom| {
        let Some(root) = dom.get(session) else { return };
        for node in dom.children(session).filter(|node| is_harness_root_todo(root, node)) {
            let Some((text, attrs)) = rows.next() else {
                drafts.push(Draft::remove(node.id));
                continue;
            };
            if node.text != text { drafts.push(Draft::set_text(node.id, text)); }
            drafts.extend(attrs.into_iter().chain([(attr::ORIGIN, Some("harness".into()))])
                .filter(|(name, value)| node.attr(name) != value.as_ref())
                .map(|(name, value)| Draft::Set { node: node.id, name: name.into(), value }));
        }
    });
    drafts.into_iter().try_for_each(|draft| w.commit(draft).map(drop))?;
    rows.try_for_each(|(text, attrs)| {
        let attrs = attrs.into_iter().filter_map(|(name, value)| Some((name, value?))).chain([(attr::ORIGIN, "harness".into())]);
        w.insert(session, E::Todo, attrs, &text).map(drop)
    })
}
