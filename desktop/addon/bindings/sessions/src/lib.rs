mod platform;
mod session_changes;
mod transcript_stream;
mod workloads;
pub mod decisions;
pub mod sent_files;
pub mod sent_images;
pub mod session_usage;
pub mod transcript;

use std::sync::{Arc, OnceLock};
use napi::{Error, Result};
use napi_derive::napi;
use omgui_napi::{self as workspace, blocking, Operation, validate_session_id};
use serde_json::Value;
use session_changes::SessionResources;
pub use session_changes::attach;

use omgui_core_api::{Dom, Node, attr};
use omgui_session::library::Library;

pub fn with_session_dom<T>(library: &Library, id: &str, read: impl FnOnce(&Dom) -> T) -> omgui_util_api::error::Result<T> {
    match library.live_for_read(id) {
        Some(live) => Ok(live.writer.with_dom(read)),
        None => library.load(id).map(|dom| read(&dom)),
    }
}

fn recorded_attachment(library: &Library, session: &str, references: impl Fn(&Node) -> bool) -> Option<bool> {
    with_session_dom(library, session, |dom| {
        dom.root().and_then(|root| root.str_attr(attr::ID)) == Some(session)
            && dom.iter().any(|node| node.is_user_message() && references(node))
    }).ok()
}

pub type SessionHandle = Arc<dyn omgui_session::services::Sessions>;
type OpenHistory = fn(&workspace::Lease) -> Result<Option<SessionHandle>>;
static OPEN_HISTORY: OnceLock<OpenHistory> = OnceLock::new();

pub fn install(open: OpenHistory) {
    OPEN_HISTORY.set(open).expect("session history already installed");
}

pub struct Lease {
    workspace: workspace::Lease,
    resources: Arc<SessionResources>,
}

impl std::ops::Deref for Lease {
    type Target = workspace::Lease;

    fn deref(&self) -> &Self::Target { &self.workspace }
}

impl Lease {
    pub async fn acquire(data_dir: String) -> Result<Self> {
        let workspace = workspace::Lease::acquire(data_dir).await?;
        let resources = workspace.state().resource();
        Ok(Self { workspace, resources })
    }

    pub fn app(&self) -> Option<&SessionHandle> {
        self.resources.app.get()
    }

    async fn history(
        data_dir: String,
        id: String,
        read: impl FnOnce(&SessionHandle, &SessionResources, &str) -> Result<String> + Send + 'static,
    ) -> Result<String> {
        validate_session_id(&id)?;
        let lease = Self::acquire(data_dir).await?;
        let open = OPEN_HISTORY.get().expect("addon must install session history");
        blocking(move || {
            let app = open(&lease.workspace)?.ok_or_else(|| Error::from_reason(format!("Session {id} doesn't exist")))?;
            read(&app, &lease.resources, &id)
        }).await
    }
}

pub fn decimal_id(raw: &str) -> Option<u64> {
    if raw.len() > 20 || (raw.len() > 1 && raw.starts_with('0')) || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

pub fn not_running(id: &str) -> Error {
    Error::from_reason(format!("Session {id} isn't running"))
}

pub const QUEUED_ROW_PREFIX: &str = "queue:";

pub fn queued_row_id(sequence: u64) -> String {
    format!("{QUEUED_ROW_PREFIX}{sequence}")
}

#[napi]
pub async fn transcript(data_dir: String, id: String) -> Result<String> {
    Lease::history(data_dir, id, |app, resources, id| {
        let binding = app.binding(id);
        let (dom, stream) = resources.snapshot(app, id, binding.is_some())?;
        let mut projected = transcript::project_local_chat(&dom, binding.is_some());
        if let Some(token) = stream { projected["stream"] = Value::String(token); }
        if let Some(commands) = transcript::project_commands(&dom, binding.as_deref().map(|binding| binding.harness())) {
            projected["commands"] = commands;
        }
        if binding.as_ref().is_some_and(|binding| binding.state() == omgui_harness_api::SessionState::Running)
            && let Some(turn) = dom.turns().next_back()
                .filter(|turn| turn.str_attr(omgui_core_api::attr::STATUS) == Some(omgui_core_api::TurnStatus::Running.as_str()))
        {
            projected["activeTurn"] = Value::String(turn.id.0.to_string());
        }
        if binding.is_none() {
            if let Some(reason) = app.session_disconnect(id) {
                projected["disconnect"] = Value::String(reason);
            }
        } else {
            let rows = projected["messages"].as_array_mut().expect("transcript message list");
            app.visit_queued_prompts(id, &mut |sequence, prompt| rows.push(transcript::queued(sequence, prompt)));
        }
        Ok(projected.to_string())
    }).await
}

#[napi]
pub async fn interrupt(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    app.interrupt(&id).await.operation("Interrupt session")
}

#[napi]
pub fn init_workload() -> Option<String> {
    match omgui_workload::init() {
        omgui_workload::Protection::Unavailable(reason) if platform::workload::REPORT_UNAVAILABLE => Some(reason),
        _ => None,
    }
}

#[napi]
pub fn use_packaged_companions() -> Result<()> {
    let exe = std::env::current_exe().operation("Find the packaged app")?;
    let dir = exe.parent().ok_or_else(|| Error::from_reason("The packaged app has no folder"))?;
    omgui_exec::program::use_packaged_companions(dir.to_path_buf());
    Ok(())
}

#[napi]
pub fn shutdown_workload() {
    omgui_workload::shutdown();
}

pub fn workload_usage() -> (u64, u64) {
    let total = omgui_workload::snapshot().total;
    (total.tasks, total.memory)
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn desktop_startup_without_a_workload_manager() {
        const CHILD: &str = "OMGUI_TEST_NO_MANAGER";
        if cfg!(any(windows, target_os = "linux")) && std::env::var_os(CHILD).is_none() {
            let empty = tempfile::tempdir().unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env("PATH", empty.path()).env(CHILD, "1").output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        let warning = init_workload();
        if cfg!(target_os = "linux") {
            assert!(warning.unwrap().contains("Linux cgroup protection unavailable"));
        } else if cfg!(windows) {
            assert_eq!(warning, None, "Windows should initialize Job Objects without PATH");
            #[cfg(windows)]
            tokio::runtime::Runtime::new().unwrap().block_on(omgui_napi::test_host::with_workspace(check_windows_stop));
        } else {
            assert_eq!(warning, None, "unsupported platforms should not show a startup warning");
        }
        shutdown_workload();
    }

    #[cfg(windows)]
    async fn check_windows_stop(dir: &str) {
        use crate::workloads::*;
        use omgui_napi::test_host::response;
        use omgui_workload::{Owner, track};
        let mut command = std::process::Command::new("cmd.exe");
        command.args(["/d", "/q"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null());
        let mut child = track(&mut command, Owner::Terminal { id: 1, label: "shell".into() }).unwrap().spawn().unwrap();
        let sample = response(process_manager_snapshot(dir.into()).await);
        let row = &sample["groups"][0];
        assert_eq!(row["owner"]["kind"], "terminal");
        assert_eq!(row["canPause"], false);
        assert_eq!(row["canResume"], false);
        assert_eq!(row["canStop"], true);
        let id = row["id"].as_str().unwrap();
        let prompt = response(process_manager_request_stop(dir.into(), id.into()).await);
        assert!(child.try_wait().unwrap().is_none());
        process_manager_confirm_stop(dir.into(), id.into(), prompt["ticket"].as_str().unwrap().into()).await.unwrap();
        assert!(!child.wait().unwrap().success());
    }
}

#[cfg(test)]
mod fixtures {
    use super::*;
    use omgui_core::DomEdit;
    use omgui_core_api::{ElementKind, NodeId, Role, TurnStatus, Value, writer::DomWriter};

    pub fn session(writer: &DomWriter<'_>, id: &str, harness: &str, origin: &str) -> NodeId {
        writer.insert(omgui_core_api::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from(id)), (attr::HARNESS, harness.into()), (attr::NODE, origin.into()), (attr::CREATED, 1i64.into()),
        ], "").unwrap()
    }

    pub fn turn(writer: &DomWriter<'_>, id: &str, harness: &str, origin: &str, status: TurnStatus) -> (NodeId, NodeId) {
        let root = session(writer, id, harness, origin);
        let turn = writer.insert(root, ElementKind::Turn, [(attr::STATUS, status)], "").unwrap();
        (root, turn)
    }

    pub fn message(w: DomWriter<'_>, parent: NodeId, role: Role, text: impl Into<String>) -> NodeId {
        w.insert(parent, ElementKind::Message, [(attr::ROLE, role)], text).unwrap()
    }

    pub fn call(w: DomWriter<'_>, turn: NodeId, tool: &str, attrs: impl IntoIterator<Item = (&'static str, Value)>) -> NodeId {
        let fields = std::iter::once((attr::TOOL, tool.into())).chain(attrs);
        w.insert(turn, ElementKind::Call, fields, "").unwrap()
    }

    pub fn node(id: u64, parent: u64, kind: ElementKind, children: &[u64], attrs: &[(&str, Value)]) -> Node {
        Node {
            id: NodeId(id), parent: NodeId(parent), kind, children: children.iter().copied().map(NodeId).collect(),
            attrs: attrs.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect(),
            text: String::new(), created: 0,
        }
    }

    pub fn journal(harness: &str, nodes: Vec<Node>) -> Dom {
        let children: Vec<_> = nodes.iter().filter(|n| n.parent == NodeId(1)).map(|n| n.id.0).collect();
        let root = node(1, 0, ElementKind::Session, &children, &[(attr::HARNESS, harness.into())]);
        let next = NodeId(nodes.iter().map(|node| node.id.0).max().unwrap_or(1) + 1);
        Dom::from_parts(std::iter::once(root).chain(nodes), next, 1).unwrap()
    }
}
