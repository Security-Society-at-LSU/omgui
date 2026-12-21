use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeTurn {
    pub node_id: u64,
    pub seq: u64,
    pub prompt: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeSessionInfo {
    pub id: String,
    pub parent: Option<String>,
    pub forked_at: Option<u64>,
    pub title: String,
    pub harness: Option<String>,
    pub delegated: bool,
    pub turns: Vec<TreeTurn>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionTreeRowKind {
    Session,
    ForkPoint,
    Turn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTreeRow {
    pub row_id: String,
    pub kind: SessionTreeRowKind,
    pub depth: u16,
    pub session_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    pub delegated: bool,
    pub is_current: bool,
    pub on_path: bool,
    pub has_children: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_node_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTreeSnapshot {
    pub current_id: String,
    pub rows: Vec<SessionTreeRow>,
}

pub fn collect_family_ids(
    links: &HashMap<&str, (Option<&str>, Option<u64>)>,
    current: &str,
) -> (Vec<String>, HashSet<String>) {
    let mut top = current;
    let mut seen = HashSet::from([top]);
    while let Some(parent) = links.get(top).and_then(|link| link.0) {
        if !links.contains_key(parent) || !seen.insert(parent) {
            break;
        }
        top = parent;
    }
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (&id, link) in links {
        if let Some(parent) = link.0 {
            children.entry(parent).or_default().push(id);
        }
    }
    let mut family = Vec::new();
    let mut queue = vec![top];
    let mut parents_with_children = HashSet::new();
    while let Some(id) = queue.pop() {
        family.push(id.to_owned());
        if let Some(branches) = children.get(id) {
            parents_with_children.insert(id.to_owned());
            queue.extend(branches.iter().copied().filter(|&child| child != top));
        }
    }
    (family, parents_with_children)
}

pub fn project_session_tree(
    sessions: Vec<TreeSessionInfo>,
    current_id: &str,
    harness_label: impl Fn(&str) -> String,
) -> SessionTreeSnapshot {
    let n = sessions.len();
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (i, s) in sessions.iter().enumerate() {
        by_id.entry(&s.id).or_insert(i);
    }
    let mut children = vec![Vec::new(); n];
    let mut pending = Vec::new();
    for (i, session) in sessions.iter().enumerate() {
        match session.parent.as_deref().and_then(|p| by_id.get(p)) {
            Some(&p) => children[p].push(i),
            None => pending.push(i),
        }
    }
    let mut parent = vec![None; n];
    let mut rooted = vec![false; n];
    while let Some(i) = pending.pop() {
        rooted[i] = true;
        for &child in &children[i] {
            parent[child] = Some(i);
            pending.push(child);
        }
    }
    for (i, list) in children.iter_mut().enumerate() {
        if !rooted[i] { list.clear(); }
        list.sort_by_key(|&c| (!sessions[c].delegated, sessions[c].forked_at.unwrap_or(0), &sessions[c].id));
    }
    let current = by_id.get(current_id).copied();
    let mut on_path = vec![false; n];
    std::iter::successors(current, |&i| parent[i]).for_each(|i| on_path[i] = true);
    let tree = Tree { sessions: &sessions, children, current, on_path, harness_label: &harness_label };
    let mut rows = Vec::with_capacity(n);
    for (i, p) in parent.iter().enumerate() {
        if p.is_none() { tree.emit(i, 0, &mut rows); }
    }
    SessionTreeSnapshot { current_id: current_id.to_owned(), rows }
}

struct Tree<'a> {
    sessions: &'a [TreeSessionInfo],
    children: Vec<Vec<usize>>,
    current: Option<usize>,
    on_path: Vec<bool>,
    harness_label: &'a dyn Fn(&str) -> String,
}

impl Tree<'_> {
    fn emit(&self, session: usize, depth: u16, rows: &mut Vec<SessionTreeRow>) {
        use SessionTreeRowKind as Kind;
        let info = &self.sessions[session];
        let id = &info.id;
        let branches = &self.children[session];
        let is_current = self.current == Some(session);
        let row = |kind, row_id, label, turn_node_id, seq| {
            let header = kind == Kind::Session;
            SessionTreeRow {
                row_id,
                kind,
                label,
                turn_node_id,
                seq,
                depth: if header { depth } else { depth + 1 },
                session_id: id.clone(),
                harness: info.harness.as_deref().filter(|_| header).map(self.harness_label),
                delegated: header && info.delegated,
                is_current: header && is_current,
                on_path: header && self.on_path[session],
                has_children: kind == Kind::ForkPoint || header && (!branches.is_empty() || is_current && !info.turns.is_empty()),
            }
        };
        let label = if info.title.is_empty() { id } else { &info.title };
        rows.push(row(Kind::Session, format!("session:{id}"), label.clone(), None, None));

        let (delegates, forks) = branches.split_at(branches.partition_point(|&c| self.sessions[c].delegated));
        for &child in delegates {
            self.emit(child, depth + 1, rows);
        }
        let point = |c: usize| {
            let at = self.sessions[c].forked_at.unwrap_or(0);
            let after = info.turns.partition_point(|t| t.seq <= at);
            (after, after.checked_sub(1).map_or(at, |i| info.turns[i].seq))
        };
        let mut turns = info.turns.iter().enumerate().peekable();
        let mut emit_turns = |through: usize, rows: &mut Vec<SessionTreeRow>| {
            if !is_current { return; }
            while let Some((_, t)) = turns.next_if(|(i, _)| *i < through) {
                rows.push(row(Kind::Turn, format!("turn:{id}:{}", t.node_id), t.prompt.clone(), Some(t.node_id), Some(t.seq)));
            }
        };
        for run in forks.chunk_by(|&a, &b| point(a) == point(b)) {
            let (after, seq) = point(run[0]);
            emit_turns(after, rows);
            let turn = after.checked_sub(1).map(|i| &info.turns[i]);
            let prompt = turn.map_or_else(|| format!("at #{seq}"), |t| t.prompt.clone());
            rows.push(row(Kind::ForkPoint, format!("fork:{id}:{seq}"), prompt, turn.map(|t| t.node_id), Some(seq)));
            for &child in run {
                self.emit(child, depth + 2, rows);
            }
        }
        emit_turns(info.turns.len(), rows);
    }
}

#[cfg(test)]
mod tests;
