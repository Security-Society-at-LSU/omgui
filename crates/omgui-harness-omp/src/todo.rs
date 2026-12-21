use omgui_codec::ledger::sync_todos;
use omgui_harness_api::OmpRewindTodo;
use omgui_journal::todo::omp_root_todos;
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{Dom, TodoState, Value, attr};
use omgui_core_api::NodeId;
use omgui_util_api::error::Result;
use serde_json::{Map, Value as Json};

pub(super) fn phases(value: &Json) -> Option<Vec<OmpRewindTodo>> {
    let mut rows = Vec::new();
    for phase in value.as_array()? {
        let name = phase["name"].as_str()?;
        for task in phase["tasks"].as_array()? {
            let text = task["content"].as_str()?;
            let state = match task["status"].as_str()? {
                "pending" => TodoState::Pending,
                "in_progress" => TodoState::InProgress,
                "blocked" => TodoState::Blocked,
                "completed" => TodoState::Done,
                "abandoned" => TodoState::Cancelled,
                _ => return None,
            };
            rows.push(OmpRewindTodo(text.to_owned(), state, Some(name.to_owned())));
        }
    }
    Some(rows)
}

pub(super) fn tool_snapshot(result: &Json, is_error: bool) -> Option<Vec<OmpRewindTodo>> {
    if is_error || result["isError"] == true || result["details"]["op"] == "view" {
        return None;
    }
    phases(&result["details"]["phases"])
}

pub(super) fn entry_snapshot(entry: &Map<String, Json>) -> Option<Vec<OmpRewindTodo>> {
    match entry.get("type")?.as_str()? {
        "custom" if entry.get("customType")?.as_str()? == "user_todo_edit" => phases(&entry.get("data")?["phases"]),
        "message" => {
            let message = entry.get("message")?;
            if message["role"] != "toolResult" || message["toolName"] != "todo" {
                return None;
            }
            tool_snapshot(message, false)
        }
        _ => None,
    }
}

pub(super) fn matches_projection(dom: &Dom, rows: &[OmpRewindTodo]) -> bool {
    let mut nodes = omp_root_todos(dom);
    rows.iter().all(|OmpRewindTodo(text, state, phase)| {
        nodes.next().is_some_and(|node| {
            node.text == *text && node.str_attr(attr::STATE) == Some(state.as_str()) && node.str_attr(attr::PHASE) == phase.as_deref()
        })
    }) && nodes.next().is_none()
}

pub(super) fn replace(w: &DomWriter, root: NodeId, rows: Vec<OmpRewindTodo>) -> Result<()> {
    sync_todos(w, root, rows.into_iter().enumerate().map(|(i, OmpRewindTodo(text, state, phase))| {
        (text, [(attr::ID, Some(i.to_string().into())), (attr::STATE, Some(state.into())), (attr::PHASE, phase.map(Value::from))])
    }))
}
