use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
    pub forked_at: Option<u64>,
    pub title: String,
    pub harness: Option<String>,
    pub delegated: bool,
    pub turns: Arc<[TreeTurn]>,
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

pub struct Family {
    order: Vec<(String, Option<usize>)>,
    selected: usize,
}

pub fn session_family<'a>(
    links: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    current: &str,
) -> Family {
    let parents: HashMap<_, _> = links.into_iter().collect();
    let mut top = current;
    let mut seen = HashSet::from([top]);
    while let Some(&Some(parent)) = parents.get(top) {
        if !parents.contains_key(parent) || !seen.insert(parent) { break; }
        top = parent;
    }
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, parent) in parents {
        if let Some(parent) = parent { children.entry(parent).or_default().push(id); }
    }
    let mut family = Family { order: Vec::new(), selected: 0 };
    let mut queue = vec![(top, None)];
    while let Some((id, parent)) = queue.pop() {
        let index = family.order.len();
        if id == current { family.selected = index; }
        family.order.push((id.to_owned(), parent));
        for child in children.remove(id).unwrap_or_default() {
            if child == top { family.order[0].1 = Some(index); }
            else { queue.push((child, Some(index))); }
        }
    }
    family
}

pub struct Tree {
    sessions: Vec<Option<TreeSessionInfo>>,
    children: Vec<Vec<usize>>,
    roots: Vec<usize>,
    on_path: Vec<bool>,
}

impl Family {
    pub fn load<E>(mut self, mut read: impl FnMut(String, bool) -> Result<TreeSessionInfo, E>) -> Result<Tree, E> {
        let n = self.order.len();
        let mut sessions: Vec<Option<TreeSessionInfo>> = vec![None; n];
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
        let back_edge = self.order[0].1;
        for (i, (id, parent)) in self.order.iter_mut().enumerate().rev() {
            let needs_turns = i == self.selected || back_edge == Some(i)
                || children[i].iter().any(|&c| !sessions[c].as_ref().unwrap().delegated);
            match read(std::mem::take(id), needs_turns) {
                Ok(info) => sessions[i] = Some(info),
                Err(error) if i == self.selected => return Err(error),
                Err(_) => continue,
            }
            if let Some(parent) = *parent { children[parent].push(i); }
        }
        let mut roots = vec![self.selected];
        let mut on_path = vec![false; n];
        while let Some(parent) = self.order[roots[0]].1.filter(|&p| sessions[p].is_some()) {
            if std::mem::replace(&mut on_path[parent], true) {
                on_path.fill(false);
                roots.clear();
                for (i, (_, parent)) in self.order.iter().enumerate() {
                    children[i].clear();
                    if parent.is_some_and(|p| sessions[p].is_none()) { sessions[i] = None; }
                    if sessions[i].is_some() { roots.push(i); }
                }
                break;
            }
            roots[0] = parent;
        }
        Ok(Tree { sessions, children, roots, on_path })
    }
}

impl Tree {
    pub fn project(mut self, current_id: &str, harness_label: impl Fn(&str) -> String) -> SessionTreeSnapshot {
        let sibling_order = |&index: &usize| {
            let info = self.sessions[index].as_ref().expect("only loaded children are linked");
            (!info.delegated, info.forked_at.unwrap_or(0), &info.id)
        };
        for list in &mut self.children { list.sort_by_key(sibling_order); }
        let mut rows = Vec::with_capacity(self.sessions.len());
        for &root in &self.roots { self.emit(root, current_id, &harness_label, 0, &mut rows); }
        SessionTreeSnapshot { current_id: current_id.to_owned(), rows }
    }

    fn emit(&self, session: usize, current: &str, harness: &dyn Fn(&str) -> String, depth: u16, rows: &mut Vec<SessionTreeRow>) {
        use SessionTreeRowKind as Kind;
        let info = self.sessions[session].as_ref().unwrap();
        let id = &info.id;
        let branches = &self.children[session];
        let is_current = id == current;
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
                harness: info.harness.as_deref().filter(|_| header).map(harness),
                delegated: header && info.delegated,
                is_current: header && is_current,
                on_path: header && (is_current || self.on_path[session]),
                has_children: kind == Kind::ForkPoint || header && (!branches.is_empty() || is_current && !info.turns.is_empty()),
            }
        };
        let label = if info.title.is_empty() { id } else { &info.title };
        rows.push(row(Kind::Session, format!("session:{id}"), label.clone(), None, None));

        let (delegates, forks) = branches.split_at(branches.partition_point(|&c| self.sessions[c].as_ref().unwrap().delegated));
        for &child in delegates {
            self.emit(child, current, harness, depth + 1, rows);
        }
        let mut turns = info.turns.iter().enumerate().peekable();
        let mut emit_turns = |through: usize, rows: &mut Vec<SessionTreeRow>| {
            if !is_current { return; }
            while let Some((_, t)) = turns.next_if(|(i, _)| *i < through) {
                rows.push(row(Kind::Turn, format!("turn:{id}:{}", t.node_id), t.prompt.clone(), Some(t.node_id), Some(t.seq)));
            }
        };
        let mut marker = None;
        for &child in forks {
            let at = self.sessions[child].as_ref().unwrap().forked_at.unwrap_or(0);
            let after = info.turns.partition_point(|t| t.seq <= at);
            let turn = info.turns[..after].last();
            let seq = turn.map_or(at, |t| t.seq);
            if marker != Some((after, seq)) {
                marker = Some((after, seq));
                emit_turns(after, rows);
                let prompt = turn.map_or_else(|| format!("at #{seq}"), |t| t.prompt.clone());
                rows.push(row(Kind::ForkPoint, format!("fork:{id}:{seq}"), prompt, turn.map(|t| t.node_id), Some(seq)));
            }
            self.emit(child, current, harness, depth + 2, rows);
        }
        emit_turns(info.turns.len(), rows);
    }
}

#[cfg(test)]
mod tests;
