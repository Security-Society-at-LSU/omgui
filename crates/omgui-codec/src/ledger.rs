use omgui_journal::editor_files::JournalPrompt;
use omgui_harness_api::{Prompt, SessionState};
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{CallStatus, DecisionStatus, Dom, Draft, ElementKind as E, MessageKind, MessageStatus, Node, NodeId, Role, TodoState, TurnStatus, Value, attr};
use omgui_util_api::error::Result;
use std::borrow::Cow;

pub fn approval_options(session: bool) -> Value {
    use omgui_core_api::answer;
    let options = [Some(answer::ALLOW_ONCE), session.then_some(answer::ALLOW_SESSION), Some(answer::DENY)];
    Value::List(options.into_iter().flatten().map(Value::from).collect())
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

struct Todo {
    node: NodeId,
    text: String,
    status: Cow<'static, str>,
    priority: Option<String>,
    legacy: bool,
    raw: bool,
}

pub struct TodoList {
    rows: Vec<Todo>,
    priority: &'static str,
    default_priority: Option<&'static str>,
    raw_status: Option<&'static str>,
}

impl TodoList {
    pub fn new(priority: &'static str, default_priority: Option<&'static str>, raw_status: Option<&'static str>) -> Self {
        Self { rows: Vec::new(), priority, default_priority, raw_status }
    }

    pub fn restore(&mut self, todo: &Node) {
        let raw = self.raw_status.and_then(|key| todo.str_attr(key));
        let status = match (raw, todo.str_attr(attr::STATE)) {
            (Some(raw), _) => Cow::Owned(raw.to_owned()),
            (_, Some("done")) => Cow::Borrowed("completed"),
            (_, Some(name)) if self.raw_status.is_some() => Cow::Owned(name.to_owned()),
            (_, name) => Cow::Borrowed(name.and_then(TodoState::parse).unwrap_or(TodoState::Pending).as_str()),
        };
        let priority = todo.str_attr(self.priority).or(self.default_priority).map(str::to_owned);
        let legacy = todo.str_attr(attr::ORIGIN).is_none();
        self.rows.push(Todo { node: todo.id, text: todo.text.clone(), status, priority, legacy, raw: raw.is_some() });
    }

    pub fn sync(&mut self, w: &DomWriter, session: NodeId, entries: impl ExactSizeIterator<Item = (String, Cow<'static, str>, Option<String>)>) -> Result<()> {
        let kept = entries.len();
        for (index, (text, status, priority)) in entries.enumerate() {
            let state = if status == "completed" { Some(TodoState::Done) } else { TodoState::parse(&status) };
            let raw = self.raw_status.filter(|_| state.is_none());
            let state = state.unwrap_or(TodoState::Pending);
            let Some(row) = self.rows.get_mut(index) else {
                let mut attrs = vec![(attr::STATE, Value::from(state)), (attr::ORIGIN, "harness".into())];
                attrs.extend(raw.map(|key| (key, status.as_ref().into())));
                attrs.extend(priority.as_deref().filter(|p| Some(*p) != self.default_priority).map(|p| (self.priority, p.into())));
                let node = w.insert(session, E::Todo, attrs, text.as_str())?;
                self.rows.push(Todo { node, text, status, priority, legacy: false, raw: raw.is_some() });
                continue;
            };
            if row.legacy {
                w.set(row.node, attr::ORIGIN, "harness")?;
                if self.raw_status.is_some() { row.legacy = false; }
            }
            update_attr(w, row.node, omgui_core_api::schema::TEXT, Some(row.text.as_str()), Some(text.as_str()))?;
            if row.status != status || (row.raw && raw.is_none()) {
                w.set(row.node, attr::STATE, state)?;
                if let Some(key) = self.raw_status {
                    let previous = row.raw.then_some(row.status.as_ref());
                    update_attr(w, row.node, key, previous, raw.map(|_| status.as_ref()))?;
                    row.raw = raw.is_some();
                }
            }
            update_attr(w, row.node, self.priority, row.priority.as_deref(), priority.as_deref())?;
            *row = Todo { text, status, priority, legacy: false, ..*row };
        }
        self.rows.drain(kept..).try_for_each(|row| w.remove(row.node))
    }
}
