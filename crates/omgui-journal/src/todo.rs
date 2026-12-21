use omgui_core_api::{Dom, ElementKind as K, Node, NodeId, attr};
use std::collections::HashSet;

pub fn is_harness_root_todo(root: &Node, node: &Node) -> bool {
    if root.kind != K::Session || node.parent != root.id || node.kind != K::Todo {
        return false;
    }
    if let Some(origin) = node.attr(attr::ORIGIN) {
        return origin.as_str() == Some("harness");
    }
    match root.str_attr(attr::HARNESS) {
        Some("omp") => node.attr(attr::TODO_SERIES).is_none()
            && node.str_attr(attr::ID).is_some_and(|id| id.parse::<usize>().is_ok()),
        Some("omp2") => node.int_attr("x-omp2-handle").is_some_and(|handle| handle >= 0),
        Some("acp") => node.str_attr("x-acp-priority").is_some(),
        Some("opencode") => node.str_attr("x-priority").is_some() || node.str_attr("x-status").is_some(),
        _ => false,
    }
}

pub fn omp_root_todos(dom: &Dom) -> impl Iterator<Item = &Node> {
    dom.root().filter(|root| root.str_attr(attr::HARNESS) == Some("omp")).into_iter()
        .flat_map(move |root| dom.children(root.id).filter(move |node| is_harness_root_todo(root, node)))
}

pub fn current_todos(dom: &Dom) -> Vec<&Node> {
    let Some(root) = dom.root() else { return Vec::new() };
    let claude = root.str_attr(attr::HARNESS) == Some("claude-code");
    let mut todos = Vec::new();
    for node in dom.children(root.id) {
        if is_harness_root_todo(root, node) {
            todos.push(node);
        } else if claude && node.kind == K::Turn {
            todos.extend(dom.children_of_kind(node.id, K::Todo).filter(|node| node.str_attr(attr::TODO_SERIES).is_some()));
        }
    }
    if claude { latest_per_series(todos, Some(root.id)) } else { todos }
}

pub fn latest_todos(dom: &Dom) -> Vec<&Node> {
    latest_per_series(dom.iter().filter(|node| node.kind == K::Todo).collect(), None)
}

fn latest_per_series(mut todos: Vec<&Node>, exempt_parent: Option<NodeId>) -> Vec<&Node> {
    let mut seen = HashSet::new();
    todos.reverse();
    todos.retain(|&node| Some(node.parent) == exempt_parent
        || node.str_attr(attr::TODO_SERIES).is_none_or(|series| seen.insert(series)));
    todos.reverse();
    todos
}
