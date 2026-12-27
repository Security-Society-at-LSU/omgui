use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use napi::Result;
use napi_derive::napi;
use crate::runtime::AppHandle;
use omgui_harness_api::workspace::CloseHook;
use omgui_bus::SessionWriter;
use omgui_harness_runtime::{HarnessSession, SessionConfig};
use omgui_core_api::{Dom, Node, SessionMode, attr};
use omgui_sandbox::isolation::{PatchFile, apply_patch_verified};
use omgui_util_api::text::{clip, first_line};
use omgui_sandbox::{Admission, Approvals, Availability, Cancel, CancelTrigger, Observer, OpenJournal, ProviderStatus, RunEntry, RunLog, RunState, SandboxEvent, SandboxKind, SandboxService, TOOL};
use omgui_tools_api::CallCtx;
use omgui_settings::app::ConfigStore;
use omgui_settings_api::SandboxSettings;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result as AppResult, fail};
use serde::{Deserialize, Serialize};

use crate::runtime::Lease;
use crate::configuration::preferences;
use omgui_napi::{blocking, invalid, invalid_if, Operation};
use crate::tool_actions::tools::word;

const MAX_SSH_HOSTS: usize = 64;
const MAX_RUNS: usize = 64;
const MAX_FILES: usize = 256;
const MAX_MESSAGE: usize = 32 * 1024;
const MAX_PATCH: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Edit<Image = String, File = String, Hosts = Vec<String>> {
    docker_image: Image,
    docker_network: bool,
    firecracker_kernel: File,
    firecracker_rootfs: File,
    vm_disk: File,
    vm_kernel: File,
    ssh_hosts: Hosts,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot<'a> {
    settings: Edit<&'a str, &'a Path, &'a [String]>,
    revision: String,
    default_image: String,
    isolation_backend: &'static str,
    statuses: &'a [ProviderRow],
    runs: &'a [RunView<Summary>],
}

fn guest_path(value: String) -> std::result::Result<Option<PathBuf>, &'static str> {
    if value.is_empty() { return Ok(None); }
    if value.len() > 4096 || value.chars().any(char::is_control) || !Path::new(&value).is_absolute() {
        return Err("Guest file paths must be absolute and contain no control characters");
    }
    Ok(Some(PathBuf::from(value)))
}

fn apply(edit: Edit) -> std::result::Result<SandboxSettings, &'static str> {
    let image = edit.docker_image.trim();
    if !image.is_empty() && !word(image, 255) { return Err("The image must be one name without spaces"); }
    if edit.ssh_hosts.len() > MAX_SSH_HOSTS || !edit.ssh_hosts.iter().all(|host| word(host, 255)) { return Err("Each SSH host must be one alias without spaces"); }
    Ok(SandboxSettings {
        docker_image: if image.is_empty() { omgui_settings::app::default_sandbox().docker_image } else { image.to_owned() },
        docker_network: edit.docker_network,
        ssh_hosts: edit.ssh_hosts,
        firecracker_kernel: guest_path(edit.firecracker_kernel)?,
        firecracker_rootfs: guest_path(edit.firecracker_rootfs)?,
        vm_disk: guest_path(edit.vm_disk)?,
        vm_kernel: guest_path(edit.vm_kernel)?,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProviderRow { kind: SandboxKind, label: &'static str, availability: Availability, detail: String }

fn provider(kind: SandboxKind) -> (&'static str, Option<&'static str>) {
    match kind {
        SandboxKind::Local => ("Local", None),
        SandboxKind::Docker => ("Docker", None),
        SandboxKind::Firecracker => ("Firecracker", None),
        SandboxKind::Vm => ("QEMU", None),
        SandboxKind::Ssh => ("SSH host", Some("Desktop sessions don't run sandbox workers over SSH: their commands can't be reviewed or audited here.")),
        SandboxKind::Peer => ("Peer", Some("Peer sandbox runs need a peer grant and the peer service, which desktop sessions don't start.")),
    }
}

async fn probe(config: SandboxSettings) -> Arc<[ProviderRow]> {
    let journal: OpenJournal = Arc::new(|_: &str| Err(omgui_util_api::error::err(Errc::Unsupported, "sandbox runs aren't available here")));
    let service = SandboxService::new(config, journal);
    desktop_statuses(|kind| service.probe_kind(kind)).await
}

fn load(lease: &Lease) -> Result<SandboxSettings> {
    ConfigStore::in_dir(lease.data_dir()).into_config().map(|config| config.sandbox).operation("Read sandbox settings")
}

async fn desktop_statuses<F>(mut discover: impl FnMut(SandboxKind) -> F) -> Arc<[ProviderRow]>
where
    F: Future<Output = Option<ProviderStatus>> + Send,
{
    let mut rows = Vec::with_capacity(SandboxKind::ALL.len());
    for &kind in SandboxKind::ALL {
        let (label, blocked) = provider(kind);
        let (availability, detail) = match blocked {
            Some(reason) => (Availability::Unavailable, reason.into()),
            None => {
                let Some(status) = discover(kind).await else { continue };
                (status.availability, status.detail)
            }
        };
        rows.push(ProviderRow { kind, label, availability, detail });
    }
    rows.into()
}

#[derive(Default)]
struct Board {
    runs: Mutex<RunLog>,
    writers: Mutex<HashMap<String, Arc<SessionWriter>>>,
    applying: Mutex<()>,
    settled: tokio::sync::Notify,
    closers: Mutex<HashMap<String, omgui_app::CloseRegistration>>,
}

static BOARDS: LazyLock<Mutex<HashMap<PathBuf, Arc<Board>>>> = LazyLock::new(Mutex::default);

fn board(data_dir: &Path) -> Arc<Board> {
    Arc::clone(BOARDS.locked().entry(data_dir.to_path_buf()).or_default())
}

impl Board {
    fn record(&self, event: SandboxEvent) {
        {
            let mut runs = self.runs.locked();
            runs.record(event);
            runs.prune(MAX_RUNS);
        }
        self.settled.notify_waiters();
    }

    fn follow(self: &Arc<Self>, app: &AppHandle, session: &str, cancel: CancelTrigger) {
        let board = Arc::downgrade(self);
        let parent = session.to_owned();
        let hook: CloseHook = Arc::new(move || {
            let board = board.clone();
            let parent = parent.clone();
            let cancel = cancel.clone();
            Box::pin(async move {
                cancel.cancel();
                if let Some(board) = board.upgrade() { board.idle(&parent).await; }
            })
        });
        self.closers.locked().insert(session.to_owned(), app.on_close(session, hook));
    }

    async fn idle(&self, parent: &str) {
        loop {
            let settled = self.settled.notified();
            let running = self.runs.locked().entries().iter()
                .any(|entry| entry.run.parent == parent && entry.state == RunState::Running);
            if !running { return }
            settled.await;
        }
    }

    fn rows(&self) -> Vec<RunView<Summary>> {
        self.runs.locked().entries().iter().rev().map(|entry| {
            run_view(entry, first_line(&entry.run.task, 200), 2048, |files, _, _| {
                let mut summary = Summary { files: files.len(), ..Default::default() };
                for file in files {
                    summary.added += file.added;
                    summary.removed += file.removed;
                }
                summary
            })
        }).collect()
    }

    fn parent(&self, run: u64) -> Option<String> { self.runs.locked().get(run).map(|entry| entry.run.parent.clone()) }

    fn detail(&self, run: u64, review_files: Option<u32>) -> AppResult<RunView<Detail>> {
        let limit = review_files.map_or(MAX_FILES, |count| (count as usize).min(MAX_FILES));
        let runs = self.runs.locked();
        let entry = runs.get(run).ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, "That sandbox run is no longer here"))?;
        let task = clip(&entry.run.task, MAX_MESSAGE).to_owned();
        Ok(run_view(entry, task, MAX_MESSAGE, |files, message, patch| Detail {
            final_message: message.filter(|_| review_files.is_none()).map(|message| clip(message, MAX_MESSAGE).to_owned()),
            files: files[..files.len().min(limit)].to_vec(),
            files_total: files.len(),
            patch: patch.filter(|_| review_files.is_none()).map(|patch| clip(patch, MAX_PATCH).to_owned()),
            patch_truncated: patch.is_some_and(|patch| patch.len() > MAX_PATCH),
        }))
    }

    fn claim(&self, run: u64) -> AppResult<std::sync::MutexGuard<'_, ()>> {
        let claim = match self.applying.try_lock() {
            Ok(claim) => claim,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return fail(Errc::Busy, "another sandbox patch is being applied"),
        };
        if self.runs.locked().get(run).is_none_or(|entry| entry.pending_patch().is_none()) {
            return fail(Errc::Conflict, "this run has no patch left to apply");
        }
        Ok(claim)
    }
}

#[derive(Serialize)]
struct RunView<T> {
    run: u64,
    parent: String,
    worker: String,
    kind: SandboxKind,
    label: &'static str,
    task: String,
    isolated: bool,
    workspace: String,
    state: &'static str,
    error: Option<String>,
    #[serde(flatten)]
    result: T,
    pending: bool,
    applied: bool,
}

#[derive(Serialize, Default)]
struct Summary { files: usize, added: usize, removed: usize }

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Detail {
    final_message: Option<String>,
    files: Vec<PatchFile>,
    files_total: usize,
    patch: Option<String>,
    patch_truncated: bool,
}

fn run_view<T: Default>(
    entry: &RunEntry, task: String, error_limit: usize,
    finished: impl FnOnce(&[PatchFile], Option<&str>, Option<&str>) -> T,
) -> RunView<T> {
    let run = &entry.run;
    let (state, error, result, applied) = match &entry.state {
        RunState::Running => ("running", None, T::default(), false),
        RunState::Failed(error) => ("failed", Some(clip(error, error_limit).to_owned()), T::default(), false),
        RunState::Finished { files, final_message, patch, applied } => {
            ("finished", None, finished(files, final_message.as_deref(), patch.as_deref()), *applied)
        }
    };
    RunView {
        run: run.run, parent: run.parent.clone(), worker: run.worker.clone(), kind: run.kind, label: provider(run.kind).0,
        task, isolated: run.isolated, workspace: run.workspace.display().to_string(), state, error, result,
        pending: entry.pending_patch().is_some(), applied,
    }
}

fn service(app: &AppHandle, board: Arc<Board>, settings: SandboxSettings) -> SandboxService {
    let journal: OpenJournal = {
        let (library, board) = (Arc::clone(app.library()), Arc::clone(&board));
        Arc::new(move |id: &str| {
            let live = library.create(id)?;
            board.writers.locked().insert(id.to_owned(), Arc::clone(&live.writer));
            Ok(live.writer)
        })
    };
    let library = Arc::clone(app.library());
    let observer: Observer = Arc::new(move |event: SandboxEvent| {
        let terminal = match &event {
            SandboxEvent::Started(_) => None,
            SandboxEvent::Finished { run, .. } | SandboxEvent::Failed { run, .. } => Some(*run),
        };
        board.record(event);
        let Some(worker) = terminal.and_then(|run| board.runs.locked().get(run).map(|entry| entry.run.worker.clone())) else { return };
        let writer = board.writers.locked().remove(&worker);
        if let Some(writer) = writer && library.live(&worker).is_some_and(|live| Arc::ptr_eq(&live.writer, &writer)) {
            let _ = library.close(&worker);
        }
    });
    SandboxService::new(settings, journal).with_observer(observer)
}

fn full_access(harness: &str, mode: Option<&str>) -> bool {
    matches!((harness, mode), ("omp", Some("yolo")))
}

fn blocked_root(root: &Node) -> bool {
    root.attr(attr::DELEGATED_ACCESS).is_some()
        || root.attr(attr::PARENT_CALL).is_some()
        || (root.attr(attr::PARENT_SESSION).is_some() && root.attr(attr::FORKED_AT).is_none())
        || root.str_attr(attr::MODE).is_some_and(|mode| mode != "normal")
}

fn deny<T>(message: impl Into<String>) -> AppResult<T> { fail(Errc::PermissionDenied, message) }

struct Guard {
    app: AppHandle,
    board: Arc<Board>,
    session: String,
    harness: String,
    cwd: PathBuf,
    project: Option<String>,
    settings: SandboxSettings,
    binding: OnceLock<Arc<dyn HarnessSession>>,
    cancel: CancelTrigger,
    registered: OnceLock<()>,
}

impl Guard {
    fn check(&self, ctx: &CallCtx) -> AppResult<()> {
        let denied = Errc::PermissionDenied;
        denied.reject_if(ctx.session_id != self.session || ctx.parent.is_some(), "sandbox_task belongs to the session that was admitted")?;
        let running = self.app.binding(&self.session)
            .ok_or_else(|| omgui_util_api::error::err(denied, "this session is no longer running, so it can't start a sandbox"))?;
        let expected = self.binding.get_or_init(|| Arc::clone(&running));
        denied.reject_if(!Arc::ptr_eq(expected, &running), "the session rebound, so the sandbox admission is stale")?;
        let dom = self.app.snapshot(&self.session)?;
        let root = dom.root().ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, "the session has no journal"))?;
        denied.reject_if(root.str_attr(attr::ID) != Some(self.session.as_str()) || root.str_attr(attr::NODE) != Some(self.app.node()),
            "only a session on this device can start a sandbox")?;
        denied.reject_if(root.str_attr(attr::HARNESS) != Some(self.harness.as_str()) || running.harness() != self.harness.as_str(),
            "the session's harness changed, so the sandbox admission is stale")?;
        denied.reject_if(blocked_root(root), "delegated, child and plan sessions can't start a sandbox worker")?;
        let recorded = root.str_attr(attr::CWD).map(Path::new)
            .ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, "the session has no workspace"))?;
        denied.reject_if(omgui_exec::paths::canonicalize(recorded).ok().as_deref() != Some(self.cwd.as_path()),
            "the session's workspace changed, so the sandbox admission is stale")?;
        denied.reject_if(root.str_attr(attr::PROJECT) != self.project.as_deref(), "the session's project changed, so the sandbox admission is stale")?;
        let mode = running.effective_approval_mode();
        if !full_access(&self.harness, mode.as_deref()) {
            let current = mode.as_deref().unwrap_or("its default mode");
            return deny(format!("sandbox workers need omp Full access; this session is in {current}"));
        }
        let saved = self.app.config().load_shared()?;
        denied.reject_if(saved.sandbox != self.settings, "sandbox settings changed; reconnect the session to use them")?;
        let tools = saved.projects.get(self.project.as_deref().unwrap_or_default());
        denied.reject_if(tools.is_some_and(|tools| tools.disabled_tools.contains(TOOL)), "sandbox_task is disabled for this project")?;
        self.registered.get_or_init(|| self.board.follow(&self.app, &self.session, self.cancel.clone()));
        denied.reject_if(self.app.binding(&self.session).is_none_or(|current| !Arc::ptr_eq(&current, &running)),
            "the session closed or rebound before its sandbox started")
    }
}

pub async fn contribute(app: &AppHandle, harness: &str, session: Option<&str>, config: &mut SessionConfig) {
    config.host_tools.retain(|tool| tool.name != TOOL);
    if config.disabled_tools.iter().any(|name| name == TOOL) { return }
    let session_id = session.map_or_else(|| config.session_id.clone(), str::to_owned);
    if session_id.is_empty() || (!config.session_id.is_empty() && config.session_id != session_id) { return }
    config.session_id.clone_from(&session_id);
    if config.delegated_access.is_some() { return }
    let Some(adapter) = app.adapter(harness) else { return };
    let capabilities = adapter.capabilities();
    if !capabilities.host_tools || !capabilities.sandbox_only { return }
    let dom = app.snapshot(&session_id).ok();
    if dom.as_deref().and_then(Dom::root).is_some_and(blocked_root) { return }
    let mut resolved = app.session_config(harness, config.clone(), dom.as_deref());
    if resolved.delegated_access.is_some() || resolved.mode == Some(SessionMode::Plan) { return }
    if !full_access(harness, resolved.approval_mode.as_deref()) { return }
    if resolved.model.is_none() && resolved.model_role.is_some() { return }
    let Ok(cwd) = omgui_exec::paths::canonicalize(&resolved.cwd) else { return };
    if !cwd.is_dir() { return }
    resolved.cwd = cwd.clone();
    let Ok(sandbox) = app.config().load_shared().map(|config| config.sandbox.clone()) else { return };
    let board = board(app.data_dir());
    let service = service(app, Arc::clone(&board), sandbox.clone());
    let mut ready = Vec::new();
    for &kind in SandboxKind::ALL {
        if provider(kind).1.is_none() && service.probe_kind(kind).await.is_some_and(|status| status.availability == Availability::Ready) {
            ready.push(kind);
        }
    }
    if ready.is_empty() { return }
    let (cancel, trigger) = Cancel::pair();
    let guard = Guard {
        app: app.clone(), board, session: session_id, harness: harness.to_owned(), cwd, project: resolved.project.clone(),
        settings: sandbox,
        binding: OnceLock::new(), cancel: trigger, registered: OnceLock::new(),
    };
    let admission = Admission {
        kinds: Some(ready),
        lock_options: true,
        approvals: Approvals::Deny,
        check: Some(Arc::new(move |ctx: &CallCtx| guard.check(ctx))),
        cancel: Some(cancel),
    };
    if let Some(spec) = service.host_tool_admitted(adapter, &resolved, admission) {
        config.host_tools.push(spec);
    }
}

fn apply_run(board: &Board, run: u64, parent_cwd: Option<&Path>) -> AppResult<()> {
    let _claim = board.claim(run)?;
    let (patch, workspace, identity) = {
        let runs = board.runs.locked();
        let entry = runs.get(run).ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, "that sandbox run is no longer here"))?;
        let patch = entry.pending_patch()
            .ok_or_else(|| omgui_util_api::error::err(Errc::Conflict, "this run has no patch left to apply"))?.to_owned();
        (patch, entry.run.workspace.clone(), entry.run.identity.clone())
    };
    let current = omgui_exec::paths::canonicalize(&workspace)
        .map_err(|e| omgui_util_api::error::err(Errc::Io, format!("the sandbox workspace is gone: {e}")))?;
    if current != workspace { return deny("the sandbox workspace changed since the run") }
    if !current.is_dir() { return deny("the sandbox workspace is not a folder") }
    if parent_cwd.is_some_and(|cwd| omgui_exec::paths::canonicalize(cwd).ok().as_deref() != Some(current.as_path())) {
        return deny("the session that produced this patch now uses another workspace");
    }
    let identity = identity.ok_or_else(|| omgui_util_api::error::err(Errc::Conflict, "this run recorded no checkout identity, so its patch can't be applied"))?;
    apply_patch_verified(&identity, patch.as_bytes())?;
    board.runs.locked().mark_applied(run);
    Ok(())
}

fn revision(settings: &SandboxSettings) -> Result<String> {
    let json = serde_json::to_string(settings).operation("Serialize sandbox settings")?;
    Ok(preferences::digest(&json))
}

fn snapshot(settings: &SandboxSettings, statuses: &[ProviderRow], runs: &[RunView<Summary>]) -> Result<String> {
    let view = Snapshot {
        settings: Edit {
            docker_image: &settings.docker_image,
            docker_network: settings.docker_network,
            firecracker_kernel: settings.firecracker_kernel.as_deref().unwrap_or_else(|| Path::new("")),
            firecracker_rootfs: settings.firecracker_rootfs.as_deref().unwrap_or_else(|| Path::new("")),
            vm_disk: settings.vm_disk.as_deref().unwrap_or_else(|| Path::new("")),
            vm_kernel: settings.vm_kernel.as_deref().unwrap_or_else(|| Path::new("")),
            ssh_hosts: &settings.ssh_hosts,
        },
        revision: revision(settings)?,
        default_image: omgui_settings::app::default_sandbox().docker_image,
        isolation_backend: omgui_sandbox::isolation::backend_name(),
        statuses,
        runs,
    };
    serde_json::to_string(&view).operation("Serialize sandbox")
}

#[napi]
pub(crate) async fn sandbox_snapshot(data_dir: String, recheck: bool) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let data = lease.data_dir().to_path_buf();
    let settings = blocking(move || load(&lease)).await?;
    let statuses = match (!recheck).then(|| runtime.sandbox_statuses(&settings)).flatten() {
        Some(statuses) => statuses,
        None => {
            let statuses = probe(settings.clone()).await;
            runtime.set_sandbox_statuses(settings.clone(), statuses.clone());
            statuses
        }
    };
    snapshot(&settings, &statuses, &board(&data).rows())
}

#[napi]
pub(crate) async fn sandbox_save(data_dir: String, edit: String, expected: String) -> Result<()> {
    invalid_if(edit.len() > 64 * 1024, "Sandbox settings are too large")?;
    let edit: Edit = serde_json::from_str(&edit).map_err(|e| invalid(format!("Invalid sandbox settings: {e}")))?;
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let _edit = omgui_napi::config_edit();
        let (mut snapshot, mut config) = preferences::config_snapshot(&preferences::store(lease.data_dir())?)?;
        omgui_napi::fail_if(revision(&config.sandbox)? != expected,
            "Sandbox settings changed. Discard changes and review the latest settings before saving.")?;
        let proposed = apply(edit).map_err(invalid)?;
        let old = std::mem::replace(&mut config.sandbox, proposed);
        config.validate().operation("Save app config")?;
        let new = &config.sandbox;
        if old == *new { return Ok(()); }
        let mut fields = toml_edit::ser::to_document(new).operation("Encode sandbox settings")?;
        let changes: [(&[&str], bool); 7] = [
            (&["sandbox", "docker_image"], old.docker_image != new.docker_image),
            (&["sandbox", "docker_network"], old.docker_network != new.docker_network),
            (&["sandbox", "firecracker_kernel"], old.firecracker_kernel != new.firecracker_kernel),
            (&["sandbox", "firecracker_rootfs"], old.firecracker_rootfs != new.firecracker_rootfs),
            (&["sandbox", "vm_disk"], old.vm_disk != new.vm_disk),
            (&["sandbox", "vm_kernel"], old.vm_kernel != new.vm_kernel),
            (&["sandbox", "ssh_hosts"], old.ssh_hosts != new.ssh_hosts),
        ];
        preferences::write_settings(&mut snapshot, changes.into_iter().filter(|(_, changed)| *changed)
            .map(|(path, _)| (path, fields.remove(path[1]))))
    }).await
}

#[napi]
pub(crate) async fn sandbox_run_detail(data_dir: String, run: u32, review_files: Option<u32>) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runs = board(lease.data_dir());
    drop(lease);
    let detail = runs.detail(u64::from(run), review_files).operation("Read sandbox run")?;
    serde_json::to_string(&detail).operation("Serialize sandbox run")
}

#[napi]
pub(crate) async fn sandbox_run_apply(data_dir: String, run: u32) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    let board = board(lease.data_dir());
    drop(lease);
    let parent = board.parent(u64::from(run));
    let parent_cwd = parent.and_then(|parent| {
        app.snapshot(&parent).ok().and_then(|dom| dom.root()?.str_attr(attr::CWD).map(PathBuf::from))
    });
    blocking(move || apply_run(&board, u64::from(run), parent_cwd.as_deref()).operation("Apply the sandbox patch")).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{expect_message, response, session_root, with_local, with_workspace};
    use omgui_bus_api::NodeKey;
    use omgui_harness_api::{Answer, Prompt, SessionState};
    use omgui_core_api::{Draft, PatchSink, Value};
    use omgui_core_api::{NodeId, writer::DomWriter};
    use omgui_sandbox::isolation::CheckoutIdentity;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn edit(image: &str, hosts: &[&str]) -> Edit {
        Edit {
            docker_image: image.into(), docker_network: true, ssh_hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
            firecracker_kernel: String::new(), firecracker_rootfs: String::new(), vm_disk: String::new(), vm_kernel: String::new(),
        }
    }

    #[test]
    fn guest_paths_round_trip_and_can_be_cleared() {
        let (_dir, disk) = omgui_fs::testing::temporary_path("guest disk.raw");
        let mut changes = edit("  ", &["build"]);
        changes.vm_disk = disk.to_str().unwrap().to_owned();
        let saved = apply(changes).unwrap();
        assert_eq!(saved.docker_image, omgui_settings::app::default_sandbox().docker_image);
        assert_eq!(saved.vm_disk.as_deref(), Some(disk.as_path()));
        let view = response(snapshot(&saved, &[], &[]));
        assert_eq!(view["settings"]["vmDisk"].as_str(), disk.to_str());
        assert_eq!(view["settings"]["vmKernel"], "");
        assert!(apply(edit("", &[])).unwrap().vm_disk.is_none());
        assert!(saved.docker_network);
        assert_eq!(saved.ssh_hosts, ["build"]);
    }

    #[test]
    fn options_and_spaces_are_refused() {
        assert!(apply(edit("--privileged", &[])).is_err());
        assert!(apply(edit("debian stable", &[])).is_err());
        assert!(apply(edit("debian", &["-oProxyCommand=x"])).is_err());
        assert!(apply(edit("debian", &[""])).is_err());
        let mut changes = edit("", &[]);
        changes.firecracker_rootfs = "relative/guest.img".into();
        assert!(apply(changes).is_err());
    }

    #[test]
    fn only_explicit_full_access_modes_may_run_a_worker() {
        assert!(full_access("omp", Some("yolo")));
        for (harness, mode) in [
            ("omp", "always-ask"), ("omp", "write"), ("antigravity", "auto"), ("antigravity", "accept-edits"),
            ("claude-code", "bypassPermissions"), ("claude-code", "acceptEdits"), ("claude-code", "default"),
            ("codex", "yolo"), ("omp", ""),
        ] {
            assert!(!full_access(harness, Some(mode)), "{harness} {mode} must not run a worker");
        }
        assert!(!full_access("omp", None));
    }

    #[tokio::test]
    async fn desktop_reports_refusals_without_discovering_blocked_providers() {
        use SandboxKind::*;
        for availability in [Availability::NotConfigured, Availability::Ready] {
            let mut discovered = Vec::new();
            let rows = desktop_statuses(|kind| {
                discovered.push(kind);
                std::future::ready(Some(ProviderStatus { kind, availability, detail: format!("{kind} checked") }))
            }).await;
            assert_eq!(discovered, [Local, Docker, Firecracker, Vm]);
            assert_eq!(rows.iter().map(|row| row.kind).collect::<Vec<_>>(), [Local, Docker, Firecracker, Vm, Ssh, Peer]);
            for row in &rows[..4] {
                assert_eq!(row.availability, availability);
                assert_eq!(row.detail, format!("{} checked", row.kind));
            }
            for (row, label, needle) in [(&rows[4], "SSH host", "audited"), (&rows[5], "Peer", "peer grant")] {
                assert_eq!(row.label, label);
                assert_eq!(row.availability, Availability::Unavailable);
                assert!(row.detail.contains(needle), "{}", row.detail);
            }
        }
    }

    fn started(run: u64, workspace: PathBuf) -> SandboxEvent { started_at(run, workspace, None) }

    fn started_at(run: u64, workspace: PathBuf, identity: Option<CheckoutIdentity>) -> SandboxEvent {
        SandboxEvent::Started(omgui_sandbox::SandboxRun {
            run, parent: "parent".into(), worker: format!("parent-sandbox-{run}"), kind: SandboxKind::Local,
            task: "fix the tests".into(), isolated: true, workspace, identity,
        })
    }

    fn finished(run: u64, patch: Option<&str>) -> SandboxEvent {
        SandboxEvent::Finished { run, final_message: Some("done".into()), patch: patch.map(str::to_owned) }
    }

    #[test]
    fn runs_are_bounded_and_keep_the_running_ones() {
        let board = Board::default();
        board.record(started(1, PathBuf::from("/work")));
        for run in 2..=(MAX_RUNS as u64 + 10) {
            board.record(started(run, PathBuf::from("/work")));
            board.record(finished(run, None));
        }
        let rows = board.rows();
        assert!(rows.len() <= MAX_RUNS, "{}", rows.len());
        assert!(rows.iter().any(|row| row.run == 1 && row.state == "running"));
        assert_eq!(rows.first().map(|row| row.run), Some(MAX_RUNS as u64 + 10));
        assert!(matches!(board.detail(2, Some(12)), Err(error) if error.code == Errc::NotFound));
        assert!(!board.detail(1, Some(12)).unwrap().pending);
    }

    #[test]
    fn run_errors_stop_before_a_split_utf8_character() {
        let board = Board::default();
        board.record(started(1, PathBuf::from("/work")));
        let error = format!("{}é{}é", "a".repeat(2047), "b".repeat(MAX_MESSAGE - 2050));
        board.record(SandboxEvent::Failed { run: 1, error });
        let row = &board.rows()[0];
        assert_eq!(row.error.as_ref().unwrap().len(), 2047);
        assert_eq!(row.result.files, 0);
        assert!(!board.detail(1, Some(12)).unwrap().pending);
        let detail = board.detail(1, None).unwrap();
        assert_eq!(detail.error.unwrap().len(), MAX_MESSAGE - 1);
        assert!(detail.result.patch.is_none() && !detail.pending && !detail.applied);
    }

    #[test]
    fn apply_review_keeps_the_total_and_the_first_paths_without_consuming_the_patch() {
        for count in [1, 12, 13, MAX_FILES, MAX_FILES + 1] {
            let board = Board::default();
            board.record(started(1, PathBuf::from("/work")));
            let patch: String = (0..count).map(|i| format!("diff --git a/{i} b/{i}\n")).collect();
            board.record(finished(1, Some(&patch)));

            let review = board.detail(1, Some(12)).unwrap();
            assert!(review.pending && !review.applied);
            assert_eq!(review.result.files_total, count);
            assert!(review.result.patch.is_none() && review.result.final_message.is_none());
            let full = board.detail(1, None).unwrap();
            assert_eq!(full.result.files_total, count);
            assert_eq!(full.result.files.len(), count.min(MAX_FILES));
            assert_eq!(review.result.files, full.result.files[..count.min(12)]);
            assert_eq!(full.result.patch.as_deref(), Some(patch.as_str()));
            assert_eq!(full.result.final_message.as_deref(), Some("done"));
            assert_eq!(board.detail(1, Some(u32::MAX)).unwrap().result.files, full.result.files);
        }
    }

    #[test]
    fn review_omits_large_bodies_and_full_detail_clips_at_utf8_boundaries() {
        let board = Board::default();
        let SandboxEvent::Started(mut run) = started(1, PathBuf::from("/work")) else { unreachable!() };
        let message = format!("{}é", "a".repeat(MAX_MESSAGE - 1));
        run.task = message.clone();
        board.record(SandboxEvent::Started(run));
        let patch = format!("{}é", "b".repeat(MAX_PATCH - 1));
        board.record(SandboxEvent::Finished { run: 1, final_message: Some(message), patch: Some(patch) });

        let review = board.detail(1, Some(12)).unwrap();
        assert!(review.pending && review.result.patch.is_none() && review.result.final_message.is_none());
        assert_eq!(review.task.len(), MAX_MESSAGE - 1);
        let full = board.detail(1, None).unwrap();
        assert_eq!(full.task, review.task);
        assert_eq!(full.result.final_message.unwrap(), full.task);
        assert_eq!(full.result.patch.unwrap().len(), MAX_PATCH - 1);
        assert!(full.result.patch_truncated);
    }

    #[tokio::test]
    async fn the_tile_reviews_a_patch_on_demand_and_keeps_it_after_a_refused_apply() {
        with_local(async |dir, _| {
            let lease = Lease::acquire(dir.into()).await.unwrap();
            let local = ProviderRow { kind: SandboxKind::Local, label: "Local", availability: Availability::Ready, detail: "ready".into() };
            lease.tools().set_sandbox_statuses(load(&lease).unwrap(), Arc::from([local]));
            let runs = board(lease.data_dir());
            runs.record(started(7, lease.data_dir().join("removed-checkout")));
            runs.record(finished(7, Some("diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n")));

            let view = response(sandbox_snapshot(dir.into(), false).await);
            let tools = response(crate::tool_actions::tools::tools_snapshot(dir.into(), String::new(), None).await);
            assert_eq!(view["statuses"][0]["label"], "Local");
            assert_eq!(tools["groups"][1]["tools"][0]["details"], view["statuses"]);
            let row = &view["runs"][0];
            assert_eq!(row["run"], 7);
            assert_eq!(row["kind"], "local");
            assert_eq!(row["label"], "Local");
            assert_eq!(row["state"], "finished");
            assert_eq!(row["pending"], true);
            assert_eq!(row["files"], 1);
            assert_eq!(row["added"], 1);
            assert_eq!(row["removed"], 1);
            assert!(row.get("patch").is_none() && row.get("finalMessage").is_none());

            let review = response(sandbox_run_detail(dir.into(), 7, Some(12)).await);
            assert_eq!(review["pending"], true);
            assert_eq!(review["filesTotal"], 1);
            assert_eq!(review["files"][0]["path"], "a.txt");
            assert!(review["patch"].is_null() && review["finalMessage"].is_null());
            expect_message(sandbox_run_apply(dir.into(), 7).await, "workspace is gone");
            let detail = response(sandbox_run_detail(dir.into(), 7, None).await);
            assert_eq!(detail["pending"], true);
            assert_eq!(detail["applied"], false);
            assert!(detail["patch"].as_str().unwrap().contains("+new"));
            assert_eq!(detail["files"][0]["path"], "a.txt");
            assert_eq!(detail["finalMessage"], "done");

            let mut edit = view["settings"].clone();
            edit["dockerImage"] = "new-image".into();
            edit["vmDisk"] = "relative/disk".into();
            let error = sandbox_save(dir.into(), edit.to_string(), view["revision"].as_str().unwrap().into()).await.unwrap_err();
            assert_eq!(error.status, napi::Status::InvalidArg);
            assert!(error.reason.contains("absolute"));
            assert_eq!(view["settings"]["dockerImage"], load(&lease).unwrap().docker_image);
            BOARDS.locked().remove(lease.data_dir());
        }).await;
    }

    #[tokio::test]
    async fn sandbox_review_covers_the_original_permissions_but_not_unrelated_config() {
        with_workspace(async |dir| {
            let file = Path::new(dir).join("config.toml");
            let original = format!("version = {}\n[sandbox]\n# keep this\ndocker_image = 'local'\ndocker_network = false # permission\nfuture = 1\n",
                omgui_settings::app::CURRENT_VERSION);
            std::fs::write(&file, &original).unwrap();
            let current = || ConfigStore::in_dir(Path::new(dir)).load().unwrap().sandbox;
            let view = response(snapshot(&current(), &[], &[]));
            let base = || view["revision"].as_str().unwrap().to_owned();
            let mut image = view["settings"].clone();
            image["dockerImage"] = "alternative".into();
            let mut access = view["settings"].clone();
            access["dockerNetwork"] = true.into();

            let external = format!("{original}[other]\nvalue = 'new'\n");
            std::fs::write(&file, &external).unwrap();
            sandbox_save(dir.into(), access.to_string(), base()).await.unwrap();
            let saved = external.replace("false", "true");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
            expect_message(sandbox_save(dir.into(), image.to_string(), base()).await, "Sandbox settings changed");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);

            let mut guest = access.clone();
            guest["vmDisk"] = Path::new(dir).join("guest.raw").to_str().unwrap().into();
            guest["sshHosts"] = serde_json::json!(["build"]);
            sandbox_save(dir.into(), guest.to_string(), revision(&current()).unwrap()).await.unwrap();
            assert!(current().vm_disk.is_some());
            assert_eq!(current().ssh_hosts, ["build"]);
            sandbox_save(dir.into(), access.to_string(), revision(&current()).unwrap()).await.unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);

            std::fs::write(&file, "invalid = [").unwrap();
            assert!(sandbox_save(dir.into(), image.to_string(), base()).await.is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "invalid = [");
        }).await;
    }

    #[test]
    fn apply_is_refused_when_the_workspace_is_gone_or_the_session_moved() {
        let board = Board::default();
        board.record(started(9, std::env::temp_dir().join("omgui-missing-sandbox-workspace")));
        board.record(finished(9, Some("diff --git a/a b/a\n")));
        assert!(apply_run(&board, 9, None).is_err());
        assert!(board.detail(9, Some(12)).unwrap().pending, "a refused apply leaves the patch pending");
    }

    #[test]
    fn a_second_apply_is_refused_while_one_is_in_flight() {
        let board = Board::default();
        board.record(started(3, PathBuf::from("/work")));
        board.record(finished(3, Some("diff --git a/a b/a\n")));
        let claim = board.claim(3).unwrap();
        assert!(matches!(board.claim(3), Err(error) if error.code == Errc::Busy), "a second apply is refused while one is in flight");
        assert!(board.claim(4).is_err(), "other runs cannot apply concurrently either");
        drop(claim);
        assert!(matches!(board.claim(4), Err(error) if error.code == Errc::Conflict), "a run without a patch is not claimed");
    }

    fn application(dir: &Path) -> AppHandle {
        Arc::new(omgui_app::Application::open_local(dir.to_owned(), NodeKey([1; 32]), "test-node".into()).unwrap())
    }

    #[derive(Default)]
    struct BoundSession(AtomicUsize);

    #[async_trait::async_trait]
    impl HarnessSession for BoundSession {
        async fn send(&self, _: Prompt) -> AppResult<()> { Ok(()) }
        async fn interrupt(&self) -> AppResult<()> { Ok(()) }
        async fn answer(&self, _: NodeId, _: Answer) -> AppResult<()> { Ok(()) }
        fn effective_approval_mode(&self) -> Option<String> { Some("yolo".into()) }
        fn harness(&self) -> &'static str { "omp" }
        fn state(&self) -> SessionState { SessionState::Idle }
        async fn wait_idle(&self) -> AppResult<()> { Ok(()) }
        async fn shutdown(&self) -> AppResult<()> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    fn bound(dir: &Path, cwd: &Path, project: Option<&str>) -> (AppHandle, Arc<BoundSession>) {
        let app = application(dir);
        let writer = app.library().create("parent").unwrap().writer;
        let config = SessionConfig {
            session_id: "parent".into(), node: app.node().into(), cwd: cwd.into(),
            project: project.map(str::to_owned), ..Default::default()
        };
        omgui_harness_runtime::insert_root(&DomWriter::new(&*writer), "omp", &config).unwrap();
        let session = Arc::new(BoundSession::default());
        app.bind("parent", session.clone()).unwrap();
        (app, session)
    }

    fn guard_for(app: &AppHandle, cwd: &Path, project: Option<&str>) -> Guard {
        let (_cancel, trigger) = Cancel::pair();
        Guard {
            app: app.clone(), board: Arc::new(Board::default()), session: "parent".into(), harness: "omp".into(),
            cwd: omgui_exec::paths::canonicalize(cwd).unwrap(), project: project.map(str::to_owned),
            settings: app.config().load().unwrap().sandbox,
            binding: OnceLock::new(), cancel: trigger, registered: OnceLock::new(),
        }
    }

    #[test]
    fn the_guard_refuses_a_session_that_is_not_live() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let guard = guard_for(&application(dir.path()), cwd.path(), None);
        let error = guard.check(&CallCtx { session_id: "parent".into(), ..Default::default() }).unwrap_err();
        assert!(error.message.contains("no longer running"), "{}", error.message);
        let error = guard.check(&CallCtx { session_id: "another".into(), ..Default::default() }).unwrap_err();
        assert!(error.message.contains("belongs to the session"), "{}", error.message);
    }

    #[tokio::test]
    async fn gaining_or_losing_a_project_invalidates_the_admission() {
        let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
        for (before, after) in [(None, Some("alpha")), (Some("alpha"), None)] {
            let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let (app, _) = bound(dir.path(), cwd.path(), before);
            let guard = guard_for(&app, cwd.path(), before);
            guard.check(&ctx).unwrap();
            let writer = app.library().live("parent").unwrap().writer;
            let node = writer.with_dom(|dom| dom.root().unwrap().id);
            writer.commit(Draft::Set { node, name: attr::PROJECT.into(), value: after.map(Value::from) }).unwrap();
            let error = guard.check(&ctx).unwrap_err();
            assert!(error.message.contains("project changed"), "{}", error.message);
        }
    }

    #[tokio::test]
    async fn changing_saved_sandbox_settings_revokes_existing_admission() {
        let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (app, _) = bound(dir.path(), cwd.path(), None);
        let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
        let external = ConfigStore::in_dir(app.data_dir());
        let mut saved = external.load().unwrap();
        saved.sandbox.docker_network = true;
        external.save(&saved).unwrap();
        let guard = guard_for(&app, cwd.path(), None);
        guard.check(&ctx).unwrap();
        saved.sandbox.docker_network = false;
        external.save(&saved).unwrap();
        let error = guard.check(&ctx).unwrap_err();
        assert_eq!(error.code, Errc::PermissionDenied);
        assert!(error.message.contains("reconnect"), "{error}");
    }

    async fn stop_with_worker(retire: bool) {
        let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (app, session) = bound(dir.path(), cwd.path(), None);
        let board = Arc::new(Board::default());
        let (mut cancel, trigger) = Cancel::pair();
        board.follow(&app, "parent", trigger);
        board.record(started(1, PathBuf::from("/work")));
        let stopping = if retire {
            let binding = app.binding("parent").unwrap();
            tokio::spawn(app.retire("parent", &binding).unwrap())
        } else {
            let app = app.clone();
            tokio::spawn(async move { app.close("parent", false).await })
        };
        cancel.cancelled().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!stopping.is_finished(), "session stopped before its sandbox run settled");
        assert_eq!(board.rows()[0].state, "running");
        assert_eq!(session.0.load(Ordering::Relaxed), 0);
        board.record(SandboxEvent::Failed { run: 1, error: "cancelled".into() });
        stopping.await.unwrap().unwrap();
        assert_eq!(board.rows()[0].state, "failed");
        assert_eq!(session.0.load(Ordering::Relaxed), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn closing_a_session_cancels_its_sandbox_runs_and_waits_for_them() {
        stop_with_worker(false).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rebinding_a_session_cancels_its_sandbox_runs_and_waits_for_them() {
        stop_with_worker(true).await;
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git").args(args).current_dir(dir).status().unwrap();
        assert!(status.success(), "git {args:?}");
    }

    fn repository(parent: &Path, content: &str) -> PathBuf {
        let repo = omgui_fs::testing::fixture_dir(parent.join("repo"));
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("tracked.txt"), format!("{content}\n")).unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["-c", "user.name=Test", "-c", "user.email=t@example.org", "commit", "-qm", content]);
        omgui_exec::paths::canonicalize(&repo).unwrap()
    }

    fn pending_patch(parent: &Path, run: u64) -> (Board, PathBuf) {
        let repo = repository(parent, "original");
        let identity = CheckoutIdentity::capture(&repo).unwrap();
        let board = Board::default();
        board.record(started_at(run, repo.clone(), Some(identity)));
        board.record(finished(run, Some(PATCH)));
        (board, repo)
    }

    const PATCH: &str = "diff --git a/tracked.txt b/tracked.txt\n--- a/tracked.txt\n+++ b/tracked.txt\n@@ -1 +1 @@\n-original\n+changed\n";

    #[test]
    fn a_patch_applies_to_the_checkout_that_produced_it() {
        let outer = tempfile::tempdir().unwrap();
        let (board, repo) = pending_patch(outer.path(), 10);
        assert!(board.detail(10, Some(12)).unwrap().pending);
        let moved = apply_run(&board, 10, Some(outer.path())).unwrap_err();
        assert_eq!(moved.code, Errc::PermissionDenied);
        apply_run(&board, 10, None).unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("tracked.txt")).unwrap().replace("\r\n", "\n"), "changed\n");
        assert!(!board.detail(10, Some(12)).unwrap().pending, "an applied patch is no longer pending");
        let detail = board.detail(10, None).unwrap();
        assert!(detail.applied && !detail.pending);
        assert_eq!(detail.result.patch.as_deref(), Some(PATCH));
    }

    #[test]
    fn a_replacement_checkout_at_the_same_path_is_refused() {
        let outer = tempfile::tempdir().unwrap();
        let (board, repo) = pending_patch(outer.path(), 11);
        std::fs::rename(&repo, outer.path().join("original")).unwrap();
        assert_eq!(repository(outer.path(), "replacement"), repo);

        let error = apply_run(&board, 11, None).unwrap_err();
        assert_eq!(error.code, Errc::Conflict, "{}", error.message);
        assert!(error.message.contains("replaced"), "{}", error.message);
        assert_eq!(std::fs::read_to_string(repo.join("tracked.txt")).unwrap().replace("\r\n", "\n"), "replacement\n");
        assert!(board.detail(11, Some(12)).unwrap().pending, "a refused apply leaves the patch pending");
    }

    #[test]
    fn delegated_child_and_plan_roots_are_blocked() {
        let blocked = |attrs: Vec<(&'static str, Value)>| {
            let sink = omgui_core::MemorySink::new();
            sink.commit(session_root("parent", "omp", "host", 0, attrs)).unwrap();
            sink.with_dom(|dom| blocked_root(dom.root().unwrap()))
        };
        assert!(!blocked(Vec::new()));
        assert!(blocked(vec![(attr::DELEGATED_ACCESS, Value::Str("edits".into()))]));
        assert!(blocked(vec![(attr::PARENT_CALL, Value::Int(1))]));
        assert!(blocked(vec![(attr::PARENT_SESSION, Value::Str("parent".into()))]));
        assert!(!blocked(vec![(attr::PARENT_SESSION, Value::Str("parent".into())), (attr::FORKED_AT, Value::Int(1))]));
        assert!(blocked(vec![(attr::MODE, Value::Str("plan".into()))]));
    }

    #[tokio::test]
    async fn a_contribution_needs_full_access_and_a_matching_session() {
        let dir = tempfile::tempdir().unwrap();
        let app = application(dir.path());
        let cwd = tempfile::tempdir().unwrap();
        let mut config = SessionConfig { session_id: "parent".into(), cwd: cwd.path().into(), model: Some("model".into()), ..SessionConfig::default() };
        contribute(&app, "omp", None, &mut config).await;
        assert!(config.host_tools.is_empty(), "no adapter is registered here");
        let mut resumed = SessionConfig::default();
        contribute(&app, "omp", Some("parent"), &mut resumed).await;
        assert_eq!(resumed.session_id, "parent");
        assert!(resumed.host_tools.is_empty());
    }
}
