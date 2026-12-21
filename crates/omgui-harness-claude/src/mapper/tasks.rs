use super::{DomWriter, Draft, E, NodeId, Result, TodoState, V, Value, attr};
use omgui_core_api::Dom;
use std::collections::{HashMap, HashSet};

const TODO_SNAPSHOT: &str = "x-claude-todo-snapshot";
pub(crate) const STRUCTURED_RESULT: &str = "x-claude-task-result";

#[derive(Clone, Default)]
pub(crate) struct TaskLists {
    pub(super) tasks: HashMap<String, Vec<TaskRow>>,
    pub(super) todos: Vec<NodeId>,
}

fn todo_attrs(state: TodoState) -> [(&'static str, V); 2] {
    [(attr::ORIGIN, "harness".into()), (attr::STATE, state.into())]
}

pub(super) fn harness_todo(node: &super::Node) -> bool {
    node.str_attr(attr::ORIGIN) == Some("harness")
}

pub(crate) fn fork_todos(dom: &Dom, root: NodeId) -> impl Iterator<Item = Draft> + '_ {
    let snapshot = dom.descendants(root).filter(|node| node.kind == E::Result && node.attr(TODO_SNAPSHOT).is_some())
        .max_by_key(|node| node.id).and_then(|node| node.attr(TODO_SNAPSHOT)?.as_list()).unwrap_or_default();
    let removals = dom.children_of_kind(root, E::Todo).filter(|n| harness_todo(n)).map(|n| Draft::remove(n.id));
    removals.chain(snapshot.as_chunks::<2>().0.iter().filter_map(move |row| {
        Some(Draft::insert(root, E::Todo, todo_attrs(TodoState::parse(row[1].as_str()?)?), row[0].as_str()?))
    }))
}

#[derive(Clone)]
pub(super) struct TaskRow {
    pub(super) turn: NodeId,
    pub(super) node: NodeId,
    pub(super) subject: String,
    pub(super) series: Option<String>,
    pub(super) state: TodoState,
}

pub(crate) enum TaskProjection {
    Create,
    List,
    Update(Value),
    ReplaceTodos(Value),
}

impl TaskProjection {
    pub(crate) fn from_call(tool: &str, input: &Value) -> Option<Self> {
        Self::prepare(tool, || input.clone())
    }

    pub(super) fn prepare(tool: &str, input: impl FnOnce() -> Value) -> Option<Self> {
        match tool {
            "TodoWrite" => Some(Self::ReplaceTodos(input())),
            "TaskCreate" => Some(Self::Create),
            "TaskList" => Some(Self::List),
            "TaskUpdate" => Some(Self::Update(input())),
            _ => None,
        }
    }
}

pub(crate) enum TaskOutcome {
    Accepted,
    Rejected,
    Todos(V),
    Unrecognized,
}

impl TaskOutcome {
    pub(crate) fn record(self, attrs: &mut Vec<(&'static str, V)>) -> bool {
        match self {
            Self::Todos(snapshot) => attrs.push((TODO_SNAPSHOT, snapshot)),
            Self::Rejected => return true,
            _ => {}
        }
        false
    }
}

fn update_outcome(id: &str, input: &Value, structured: &Value, text: &str) -> TaskOutcome {
    if !structured.is_null() {
        if let Some(result_id) = structured.get("taskId") && result_id.as_str() != Some(id) {
            return TaskOutcome::Unrecognized;
        }
        return match structured["success"].as_bool() {
            Some(false) => TaskOutcome::Rejected,
            Some(true) if structured["taskId"] == id => TaskOutcome::Accepted,
            _ => TaskOutcome::Unrecognized,
        };
    }
    let text = text.trim();
    match text {
        "Task not found" => TaskOutcome::Rejected,
        "Task updated" => TaskOutcome::Accepted,
        _ => {
            let Some(rest) = text.strip_prefix("Updated task #") else { return TaskOutcome::Unrecognized };
            if rest == id { return TaskOutcome::Accepted; }
            let Some((task_id, fields)) = rest.split_once(' ') else { return TaskOutcome::Unrecognized };
            let fields = fields.split(", ");
            if task_id == id && fields.clone().all(|field| field != "taskId" && input.get(field).is_some())
                && ["status", "subject"].iter().all(|key| input.get(*key).is_none() || fields.clone().any(|f| f == *key)) {
                TaskOutcome::Accepted
            } else {
                TaskOutcome::Unrecognized
            }
        }
    }
}

fn status(value: &str, todo: bool) -> Option<TodoState> {
    match value {
        "completed" => Some(TodoState::Done),
        "deleted" if !todo => Some(TodoState::Cancelled),
        "pending" | "in_progress" => TodoState::parse(value),
        "blocked" | "cancelled" if todo => TodoState::parse(value),
        _ => None,
    }
}

struct ListedTask<'a> {
    id: &'a str,
    subject: &'a str,
    state: TodoState,
}

fn listed_tasks<'a>(structured: &'a Value, text: &'a str) -> Option<Vec<ListedTask<'a>>> {
    if !structured.is_null() {
        return structured["tasks"].as_array()?.iter().map(|task| Some(ListedTask {
            id: task["id"].as_str()?,
            subject: task["subject"].as_str()?,
            state: status(task["status"].as_str()?, false)?,
        })).collect();
    }
    if text.trim() == "No tasks found" { return Some(Vec::new()); }
    if text.trim().is_empty() { return None; }
    text.lines().map(|line| {
        let (id, rest) = line.strip_prefix('#')?.split_once(" [")?;
        let (state, subject) = rest.split_once("] ")?;
        Some(ListedTask { id, subject, state: status(state, false)? })
    }).collect()
}

impl TaskLists {
    fn write_todos(&mut self, w: &DomWriter<'_>, root: NodeId, todos: &[(&str, TodoState)]) -> Result<()> {
        for (index, &(text, state)) in todos.iter().enumerate() {
            if let Some(node) = self.todos.get(index).copied() {
                w.set_text(node, text)?;
                w.set(node, attr::STATE, state)?;
            } else {
                let node = w.insert(root, E::Todo, todo_attrs(state), text)?;
                self.todos.push(node);
            }
        }
        while self.todos.len() > todos.len() {
            w.remove(*self.todos.last().unwrap())?;
            self.todos.pop();
        }
        Ok(())
    }

    fn store_task(writer: &DomWriter<'_>, turn: NodeId, id: &str, subject: String, state: TodoState, rows: &mut Vec<TaskRow>) -> Result<()> {
        if let Some(row) = rows.last_mut().filter(|row| row.turn == turn) {
            writer.set_text(row.node, &subject)?;
            writer.set(row.node, attr::STATE, state)?;
            row.subject = subject;
            row.state = state;
            return Ok(());
        }
        let series = rows.last().and_then(|row| row.series.clone()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if let Some(previous) = rows.last_mut().filter(|row| row.series.is_none()) {
            writer.set(previous.node, attr::TODO_SERIES, series.as_str())?;
            previous.series = Some(series.clone());
        }
        let attrs = [(attr::ID, V::from(id)), (attr::STATE, state.into()), (attr::TODO_SERIES, series.as_str().into())];
        let node = writer.insert(turn, E::Todo, attrs, &subject)?;
        rows.push(TaskRow { turn, node, subject, state, series: Some(series) });
        Ok(())
    }

    pub(crate) fn apply(&mut self, w: &DomWriter<'_>, root: NodeId, turn: NodeId, task: TaskProjection, structured: &Value, text: &str) -> Result<TaskOutcome> {
        if !matches!(task, TaskProjection::Update(_)) && let Some(success) = structured.get("success") && success != true {
            return Ok(if success == false { TaskOutcome::Rejected } else { TaskOutcome::Unrecognized });
        }
        let valid_task = |id: &str, subject: &str| !id.is_empty() && !id.contains(char::is_whitespace) && !subject.trim().is_empty();
        match task {
            TaskProjection::ReplaceTodos(input) => {
                let todos = if let Some(todos) = structured.get("newTodos") {
                    todos
                } else if structured["success"] == true || (structured.is_null() && matches!(text.trim(),
                    "Todos have been modified successfully." | concat!("Todos have been modified successfully. ",
                        "Ensure that you continue to use the todo list to track your progress. ",
                        "Please proceed with the current tasks if applicable"))) {
                    &input["todos"]
                } else {
                    return Ok(TaskOutcome::Unrecognized);
                };
                let Some(todos) = todos.as_array() else { return Ok(TaskOutcome::Unrecognized) };
                let rows: Option<Vec<_>> = todos.iter().map(|todo| {
                    Some((todo["content"].as_str()?, status(todo["status"].as_str()?, true)?))
                }).collect();
                let Some(rows) = rows else { return Ok(TaskOutcome::Unrecognized) };
                self.write_todos(w, root, &rows)?;
                return Ok(TaskOutcome::Todos(V::List(rows.into_iter().flat_map(|(text, state)| [text.into(), state.into()]).collect())));
            }
            TaskProjection::Create => {
                let created = if structured.is_null() {
                    text.strip_prefix("Task #").and_then(|s| s.split_once(" created successfully: "))
                } else {
                    let task = &structured["task"];
                    task["id"].as_str().zip(task["subject"].as_str())
                };
                let Some((id, subject)) = created.filter(|(id, subject)| valid_task(id, subject)) else { return Ok(TaskOutcome::Unrecognized) };
                Self::store_task(w, turn, id, subject.to_owned(), TodoState::Pending, self.tasks.entry(id.to_owned()).or_default())?;
            }
            TaskProjection::List => {
                let Some(tasks) = listed_tasks(structured, text) else { return Ok(TaskOutcome::Unrecognized) };
                let mut listed = HashSet::with_capacity(tasks.len());
                if tasks.iter().any(|task| !valid_task(task.id, task.subject) || !listed.insert(task.id)) {
                    return Ok(TaskOutcome::Unrecognized);
                }
                for (id, rows) in &mut self.tasks {
                    if let Some(row) = rows.last() && row.state != TodoState::Cancelled && !listed.contains(id.as_str()) {
                        Self::store_task(w, turn, id, row.subject.clone(), TodoState::Cancelled, rows)?;
                    }
                }
                for task in tasks {
                    let rows = self.tasks.entry(task.id.to_owned()).or_default();
                    Self::store_task(w, turn, task.id, task.subject.to_owned(), task.state, rows)?;
                }
            }
            TaskProjection::Update(input) => {
                let Some(id) = input["taskId"].as_str() else { return Ok(TaskOutcome::Unrecognized) };
                let outcome = update_outcome(id, &input, structured, text);
                if !matches!(outcome, TaskOutcome::Accepted) { return Ok(outcome); }
                let confirmed = |field| structured.get("updatedFields").is_none_or(|fields|
                    fields.as_array().is_some_and(|fields| fields.iter().any(|value| value.as_str() == Some(field))));
                let subject = input["subject"].as_str().filter(|_| confirmed("subject"));
                let state = if let Some(change) = structured.get("statusChange") {
                    let Some(state) = change["to"].as_str().and_then(|s| status(s, false)) else { return Ok(TaskOutcome::Unrecognized) };
                    Some(state)
                } else {
                    input["status"].as_str().filter(|_| confirmed("status")).and_then(|s| status(s, false))
                };
                if (subject.is_some() || state.is_some()) && let Some(rows) = self.tasks.get_mut(id)
                    && let Some(row) = rows.last().filter(|row| row.state != TodoState::Cancelled)
                {
                    Self::store_task(w, turn, id, subject.unwrap_or(&row.subject).to_owned(), state.unwrap_or(row.state), rows)?;
                }
            }
        }
        Ok(TaskOutcome::Accepted)
    }
}

#[cfg(test)]
#[path = "tasks_tests.rs"]
mod tests;
