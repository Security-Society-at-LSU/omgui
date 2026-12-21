mod launch;
#[cfg(test)]
mod native_workers_tests;
#[cfg(not(test))]
mod node_send;
mod session_activity;
mod session_controls;
mod sidebar_sessions;
mod voice;

#[cfg(test)]
mod session_tests;

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::sync::Arc;
use omgui_core_api::attr;

use napi::bindgen_prelude::Buffer;
use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_session::workspace::PromptDelivery;
use omgui_harness_api::workspace::{PromptMode, QueuedDelivery};
use omgui_harness_api::{DeliveryError, Prompt};
use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_core_api::SessionMode;
use omgui_harness_runtime::registry::{Harness, HarnessEnv};
use omgui_projects::FileSettingsStore;
use omgui_settings::app::ConfigStore;
use crate::runtime::{AppHandle, Lease};
use crate::configuration::{notes, sidebar_projects::{configured_folder, is_local_absolute, registered_folder_available}};
use omgui_node_sessions::{with_session_dom, QUEUED_ROW_PREFIX, decisions, not_running, queued_row_id, sent_files, sent_images};
use omgui_napi::{blocking, Operation, operation_error, validate_session_id};

async fn with_application<T: Send + 'static>(
    data_dir: String,
    run: impl FnOnce(&omgui_app::Application) -> Result<T> + Send + 'static,
) -> Result<T> {
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?;
    blocking(move || run(lease.application().expect("the workspace application is loaded"))).await
}

fn archived_jam(app: &omgui_app::Application, session: &str) -> Result<Option<(String, omgui_jam::board::Boards, omgui_jam::run::RunStore)>> {
    static JAM: std::sync::LazyLock<omgui_ext_api::Manifest> = std::sync::LazyLock::new(omgui_jam::extension::manifest);
    let config = app.config().load().operation("Read Jam settings")?;
    if !config.extensions.get(&JAM.id).and_then(|entry| entry.enabled).unwrap_or(JAM.enabled_by_default) {
        return Err(Error::from_reason("unknown or disabled extension tile"));
    }
    let root = match app.delegation_ancestors(session) {
        Ok(mut ancestors) => ancestors.pop(),
        Err("parent_not_active") => None,
        Err(error) => return Err(operation_error("Read Jam session", error)),
    };
    let Some(root) = root else { return Ok(None) };
    let boards = app.extension_history_dir(&JAM, "boards").operation("Find Jam boards")?;
    let runs = app.extension_history_dir(&JAM, "runs").operation("Find Jam runs")?;
    Ok(Some((root,
        omgui_jam::board::Boards::open(boards).operation("Read Jam boards")?,
        omgui_jam::run::RunStore::open(runs).operation("Read Jam runs")?,
    )))
}

#[napi]
async fn jam_snapshot(
    data_dir: String,
    session_id: String,
    known: Option<String>,
    detail: Option<String>,
    wait_ms: Option<u32>,
    reviews_only: Option<bool>,
) -> Result<String> {
    validate_session_id(&session_id)?;
    if let Some(detail) = &detail {
        validate_session_id(detail)?;
    }

    let wait = Duration::from_millis(u64::from(wait_ms.unwrap_or(0).min(30_000)));
    let reviews_only = reviews_only.unwrap_or_default();
    let lease = Lease::acquire(data_dir.clone()).await?;
    let mut changes = if !wait.is_zero() && known.is_some() {
        lease.application().map(|app| app.extension_changes("jam")).transpose().operation("Watch Jam")?
    } else { None };
    let read = move |lease: &Lease| {
        let Some(app) = lease.application() else {
            let source = lease.application_history()?.map(|app| archived_jam(&app, &session_id)).transpose()?.flatten();
            return omgui_jam::extension::Jam::history(source, known.as_deref(), detail.as_deref(), reviews_only)
                .operation("Read Jam");
        };
        let action = if reviews_only { "reviews" } else { "snapshot" };
        let value = app.extension_action("jam", "jam".into(), action.into(),
            serde_json::json!({"session":session_id,"known":known,"detail":detail}), false)
            .operation("Read Jam")?;
        Ok::<_, Error>(match value {
            serde_json::Value::Null => None,
            serde_json::Value::String(text) => Some(text),
            snapshot => Some(snapshot.to_string()),
        })
    };
    let (snapshot, read) = blocking(move || Ok((read(&lease)?, read))).await?;
    if let Some(snapshot) = snapshot {
        return Ok(snapshot);
    }
    if wait.is_zero() {
        return Ok("null".into());
    }
    if let Some(changes) = changes.as_mut() {
        let _ = tokio::time::timeout(wait, async {
            while let Ok(path) = changes.recv().await {
                if !reviews_only || path == "runs" { break; }
            }
        }).await;
    } else {
        tokio::time::sleep(wait).await;
    }
    let lease = Lease::acquire(data_dir).await?;
    let snapshot = blocking(move || read(&lease)).await?;
    Ok(snapshot.unwrap_or_else(|| "null".into()))
}

#[napi]
async fn jam_library(data_dir: String, session_id: String, request: String) -> Result<String> {
    validate_session_id(&session_id)?;
    with_application(data_dir, move |app| {
        let request: serde_json::Value = serde_json::from_str(&request).operation("Saved jams")?;
        app.extension_action("jam", "jam".into(), "jamLibrary".into(), serde_json::json!({"session":session_id,"request":request}), true)
            .map(|result| result.to_string()).operation("Saved jams")
    }).await
}

#[napi]
async fn jam_action(data_dir: String, session_id: String, action: String) -> Result<()> {
    validate_session_id(&session_id)?;
    let action = serde_json::from_str::<serde_json::Value>(&action)
        .map_err(|error| Error::new(Status::InvalidArg, format!("Invalid Jam action: {error}")))?;
    with_application(data_dir, move |app| {
        let review = action["kind"] == "review";
        let method = if review { "jamReview" } else { "action" };
        app.extension_action("jam", "jam".into(), method.into(), serde_json::json!({"session":session_id,"action":action}), review)
            .map(drop).operation("Update Jam")
    }).await
}

#[napi]
async fn session_project_root(
    data_dir: String,
    id: String,
    protect_data: Option<bool>,
    project: Option<String>,
) -> Result<String> {
    validate_session_id(&id)?;
    with_application(data_dir, move |app| {
        let unavailable = || Error::from_reason("The local project folder is unavailable");
        let dom = app.snapshot(&id).map_err(|_| unavailable())?;
        let root = local_root(&dom, app, &id).ok_or_else(unavailable)?;
        let registered = root.str_attr(attr::PROJECT).filter(|p| !p.is_empty()).ok_or_else(unavailable)?;
        if project.as_deref().is_some_and(|selected| selected != registered) {
            return Err(Error::from_reason("This chat no longer belongs to the selected project"));
        }
        let folder = FileSettingsStore::in_data_dir(app.data_dir()).load(registered)
            .map_err(|_| unavailable())?.folder.ok_or_else(unavailable)?;
        if !registered_folder_available(&folder) {
            return Err(unavailable());
        }
        if root.str_attr(attr::CWD).map(Path::new) != Some(folder.as_path()) {
            return Err(Error::from_reason("This chat's working folder no longer matches its registered project folder"));
        }
        if protect_data == Some(true) {
            let data = omgui_exec::paths::canonicalize(app.data_dir()).map_err(|_| unavailable())?;
            if data.starts_with(&folder) || folder.starts_with(&data) {
                return Err(unavailable());
            }
        }
        folder.into_os_string().into_string().map_err(|_| unavailable())
    }).await
}

enum Probe {
    Picker(Option<String>),
    Overview,
    Candidate(&'static Harness),
}

struct Target {
    entry: &'static Harness,
    configured: Option<PathBuf>,
    adapter: Arc<dyn Adapter>,
}

async fn probe_targets(data_dir: String, probe: Probe) -> Result<(Lease, String, Vec<Target>)> {
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let app = lease.application();
        let (mut default, mut paths) = if app.is_none() || matches!(probe, Probe::Overview) {
            let settings = ConfigStore::in_dir(lease.data_dir()).load().operation("Load harness settings")?.harness;
            (settings.default, settings.executables)
        } else {
            Default::default()
        };
        if let Some(app) = app {
            default = app.refresh_harnesses().operation("Load harness settings")?;
        }
        let filter = match &probe {
            Probe::Picker(id) => id.as_deref(),
            Probe::Candidate(entry) => Some(entry.id),
            Probe::Overview => None,
        };
        let mut targets: Vec<_> = omgui_app::HARNESSES.entries.iter()
            .filter(|entry| filter.is_none_or(|id| id == entry.id))
            .filter_map(|entry| {
                let configured = paths.remove(entry.id);
                let adapter = match app.and_then(|app| app.adapter(entry.id)) {
                    Some(adapter) => adapter,
                    None if app.is_some() && matches!(probe, Probe::Picker(_)) => return None,
                    None => (entry.build)(&HarnessEnv::default(), configured.clone()),
                };
                Some(Target { entry, configured, adapter })
            }).collect();
        if matches!(probe, Probe::Picker(None))
            && let Some(index) = targets.iter().position(|target| target.adapter.harness() == default)
        {
            targets[..=index].rotate_right(1);
        }
        Ok((lease, default, targets))
    }).await
}

#[napi]
async fn harnesses(data_dir: String, target: Option<String>) -> Result<String> {
    if target.as_deref().is_some_and(|target| target != "omp2") {
        return Err(Error::new(Status::InvalidArg, "Unknown harness target"));
    }
    let all = target.is_none();
    let (_, default, targets) = probe_targets(data_dir, Probe::Picker(target)).await?;
    let defer_omp2 = all && default != "omp2";
    let choices = futures::future::join_all(targets.into_iter().map(|Target { adapter, .. }| async move {
        if defer_omp2 && adapter.harness() == "omp2" {
            return serde_json::json!({ "id": "omp2", "deferred": true, "unavailableReason": null });
        }
        let availability = adapter.picker_availability().await;
        let reason = (!availability.is_ready()).then(|| availability.detail.unwrap_or_else(|| "Unavailable".into()));
        serde_json::json!({ "id": adapter.harness(), "unavailableReason": reason })
    })).await;
    serde_json::to_string(&choices).operation("Serialize harnesses")
}

fn infer_workspace_project(projects: &FileSettingsStore, cwd: &Path) -> omgui_util_api::error::Result<Option<String>> {
    if !is_local_absolute(cwd) {
        return Ok(None);
    }
    let mut found = None;
    for name in projects.note_projects()?.into_iter().filter(|name| notes::valid_project(name)) {
        if projects.load(&name)?.folder.as_deref() == Some(cwd) {
            if found.is_some() {
                return Ok(None);
            }
            found = Some(name);
        }
    }
    Ok(found)
}

#[napi]
async fn start_session(data_dir: String, harness: String, cwd: String, choices: Option<String>, project: Option<String>) -> Result<String> {
    if omgui_app::HARNESSES.find(&harness).is_none() {
        return Err(Error::new(Status::InvalidArg, format!("Unknown harness {harness:?}")));
    }
    if project.as_deref().is_some_and(|name| !notes::valid_project(name)) {
        return Err(Error::new(Status::InvalidArg, "Invalid project name"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let _projects = lease.lock_projects().await;
    let cwd = PathBuf::from(cwd);
    let (lease, cwd, project) = blocking(move || {
        let projects = FileSettingsStore::in_data_dir(lease.data_dir());
        let (cwd, project) = if let Some(name) = project {
            let folder = configured_folder(&lease, &projects, &name)?
                .ok_or_else(|| Error::from_reason(format!("Project {name:?} has no working folder")))?;
            if !registered_folder_available(&folder) {
                return Err(Error::from_reason(format!("Project {name:?} folder {} is unavailable. Restore or replace it and try again.", folder.display())));
            }
            if cwd != folder {
                return Err(Error::from_reason(format!("Project {name:?} uses {}. Review its working folder and try again.", folder.display())));
            }
            (folder, Some(name))
        } else {
            if !cwd.is_absolute() {
                return Err(Error::new(Status::InvalidArg, "Choose an absolute workspace folder"));
            }
            let cwd = omgui_exec::paths::canonicalize(&cwd).operation("Open workspace folder")?;
            if !cwd.is_dir() {
                return Err(Error::new(Status::InvalidArg, "The workspace folder must be a directory"));
            }
            let project = infer_workspace_project(&projects, &cwd).unwrap_or_else(|error| {
                eprintln!("Starting without project context: {error}");
                None
            });
            (cwd, project)
        };
        Ok((lease, cwd, project))
    }).await?;
    let id = omgui_id::unique("omgui");
    let app = launch::refresh(&lease).await?;
    let mut config = SessionConfig {
        session_id: id.clone(),
        cwd,
        project,
        ..SessionConfig::default()
    };
    if let Some(choices) = choices {
        app.configure_session_launch(&harness, &mut config, session_controls::parse(&choices)?).await
            .operation("Choose session settings")?;
    }
    launch::start(&lease, app, &harness, config).await?;
    Ok(id)
}

#[napi]
async fn reconnect_session(data_dir: String, id: String) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let _projects = lease.lock_projects().await;
    launch::resume(&lease, &id).await
}

#[napi(object)]
struct DeliveryOutcome {
    pub state: String,
    pub message: Option<String>,
}

impl DeliveryOutcome {
    fn rejected(message: String) -> Self {
        Self { state: "rejected".into(), message: Some(message) }
    }

    fn unconfirmed(message: String) -> Self {
        Self { state: "unconfirmed".into(), message: Some(message) }
    }
}

impl From<std::result::Result<(), DeliveryError>> for DeliveryOutcome {
    fn from(delivery: std::result::Result<(), DeliveryError>) -> Self {
        match delivery {
            Ok(()) => Self { state: "accepted".into(), message: None },
            Err(DeliveryError::Rejected(error)) => Self::rejected(error.to_string()),
            Err(DeliveryError::Uncertain(error)) => Self::unconfirmed(error.to_string()),
        }
    }
}

enum SendResult {
    Settled(DeliveryOutcome),
    Queued { sequence: u64, task: tokio::task::JoinHandle<DeliveryOutcome> },
}

#[napi]
async fn withdraw_queued_message(data_dir: String, id: String, row_id: String) -> Result<()> {
    validate_session_id(&id)?;
    let sequence = row_id.strip_prefix(QUEUED_ROW_PREFIX).and_then(|value| value.parse().ok())
        .ok_or_else(|| Error::new(Status::InvalidArg, "Invalid queued message ID"))?;
    let lease = Lease::acquire(data_dir).await?;
    if lease.application().is_some_and(|app| app.withdraw_queued_message(&id, sequence)) {
        Ok(())
    } else {
        Err(Error::from_reason("Queued message can no longer be withdrawn"))
    }
}

fn mode_command(text: &str) -> Option<(SessionMode, Option<&str>)> {
    let text = text.trim();
    if text == "/plan" { return Some((SessionMode::Plan, None)); }
    if text == "/normal" { return Some((SessionMode::Normal, None)); }
    text.strip_prefix("/plan ").map(|rest| (SessionMode::Plan, Some(rest.trim())))
}

fn local_root<'a>(dom: &'a omgui_core_api::Dom, app: &omgui_app::Application, id: &str) -> Option<&'a omgui_core_api::Node> {
    dom.root().filter(|root| root.str_attr(attr::ID) == Some(id) && root.str_attr(attr::NODE) == Some(app.node()))
}

async fn local_session(app: &AppHandle, id: &str, harness: Option<&'static str>) -> Result<bool> {
    let (app, id) = (app.clone(), id.to_owned());
    blocking(move || {
        with_session_dom(app.library(), &id, |dom| {
            local_root(dom, &app, &id).is_some_and(|root| harness.is_none_or(|name| root.str_attr(attr::HARNESS) == Some(name)))
        }).operation("Inspect session")
    }).await
}

async fn send_prompt(data_dir: String, id: String, mut text: String, images: Vec<Vec<u8>>, files: Vec<sent_files::RawPromptFile>, mode: Option<PromptMode>) -> Result<SendResult> {
    let lease = Lease::acquire(data_dir).await?;
    let reject = |reason| Ok(SendResult::Settled(DeliveryOutcome::rejected(reason)));
    let app = {
        let _projects = lease.lock_projects().await;
        let app = lease.load().await?;
        if !files.is_empty() {
            match local_session(app, &id, None).await {
                Ok(true) => {}
                Ok(false) => return reject("File attachments are only supported in local sessions.".into()),
                Err(error) => return reject(error.reason),
            }
        }
        if app.binding(&id).is_none() {
            if let Some(reason) = app.session_disconnect(&id) {
                return reject(format!("Reconnect this session before sending. {reason}"));
            }
            if matches!(mode, Some(PromptMode::Steer { .. })) {
                return reject("There is no active turn to steer. Use Send or Queue instead.".into());
            }
            if let Err(error) = launch::resume(&lease, &id).await {
                return reject(error.reason);
            }
        }
        app
    };
    if !files.is_empty() && sent_files::is_rename_command(&text)
        && app.binding(&id).is_some_and(|binding| binding.harness() == "claude-code") {
        return reject("Remove the attached files before using Claude’s /rename command.".into());
    }
    if let Some((target, remainder)) = mode_command(&text)
        && local_session(app, &id, Some("omp")).await.unwrap_or(false)
    {
        if !images.is_empty() || !files.is_empty() {
            return reject("A mode command can't carry attachments.".into());
        }
        if let Err(error) = app.set_mode(&id, target).await {
            return reject(error.to_string());
        }
        match remainder.filter(|rest| !rest.is_empty()) {
            Some(rest) => text = rest.to_owned(),
            None => return Ok(SendResult::Settled(DeliveryOutcome::from(Ok(())))),
        }
    }
    let prompt = Prompt { text, ..Prompt::default() };
    let (prompt, staged) = if images.is_empty() && files.is_empty() {
        (prompt, None)
    } else {
        let dir = sent_images::session_dir(lease.data_dir(), &id);
        let library = app.library().clone();
        let staged = blocking(move || {
            let mut prompt = prompt;
            let images = if images.is_empty() { None } else {
                let (batch, attachments, keys) = sent_images::persist(&dir, images).operation("Store sent images")?;
                (prompt.attachments, prompt.sent_images) = (attachments, keys);
                Some(batch)
            };
            let files = if files.is_empty() { None } else {
                let (batch, manifest) = sent_files::persist(&dir, files).operation("Store attached files")?;
                prompt.context = Some(manifest);
                Some(batch)
            };
            Ok((prompt, Some(Batches { images, files, library })))
        }).await;
        match staged {
            Ok(ready) => ready,
            Err(error) => return reject(error.reason),
        }
    };
    let sent = app.send_with_mode(&id, prompt, mode.or(Some(PromptMode::Queue))).await;
    let settle = move |delivery: DeliveryOutcome| async move {
        if let Some(batches) = staged { batches.finish(&delivery.state, id).await; }
        delivery
    };
    Ok(match sent {
        Ok(PromptDelivery::Queued { sequence, receipt }) => {
            let task = tokio::spawn(async move {
                settle(match receipt.await {
                    Ok(Ok(QueuedDelivery::Withdrawn)) => DeliveryOutcome { state: "withdrawn".into(), message: None },
                    Ok(result) => DeliveryOutcome::from(result.map(drop)),
                    Err(_) => DeliveryOutcome::unconfirmed("The delivery receipt was lost.".into()),
                }).await
            });
            SendResult::Queued { sequence, task }
        }
        result => SendResult::Settled(settle(DeliveryOutcome::from(result.map(drop))).await),
    })
}

struct Batches {
    images: Option<tempfile::TempDir>,
    files: Option<tempfile::TempDir>,
    library: Arc<omgui_session::library::Library>,
}

impl Batches {
    async fn finish(self, state: &str, id: String) {
        let Self { images, files, library } = self;
        if !matches!(state, "withdrawn" | "rejected") {
            for batch in images.into_iter().chain(files) { let _ = batch.keep(); }
            return;
        }
        let withdrawn = state == "withdrawn";
        blocking(move || {
            let finish = |batch: tempfile::TempDir, kind: &str, remove: bool| {
                if !remove {
                    let _ = batch.keep();
                } else if let Err(error) = batch.close() {
                    let reason = if withdrawn { "withdrawn" } else { "rejected" };
                    eprintln!("Remove {reason} prompt {kind}: {error}");
                }
            };
            if let Some(batch) = images {
                let remove = withdrawn || sent_images::recorded(&library, &id, &sent_images::first_key(&batch)) == Some(false);
                finish(batch, "images", remove);
            }
            if let Some(batch) = files {
                let remove = withdrawn || sent_files::recorded(&library, &id, sent_files::batch_dir_name(&batch)) == Some(false);
                finish(batch, "files", remove);
            }
            Ok(())
        }).await.unwrap_or_else(|error| eprintln!("Finish prompt attachments: {error}"));
    }
}

#[napi]
async fn sent_image(data_dir: String, id: String, key: String) -> Result<Option<Buffer>> {
    validate_session_id(&id)?;
    if sent_images::split_key(&key).is_none() {
        return Err(Error::new(Status::InvalidArg, "Invalid sent image key"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let data_dir = lease.data_dir().to_owned();
    lease.history(move |app| {
        if !app.is_some_and(|app| sent_images::recorded(app.library(), &id, &key) == Some(true)) {
            return Ok(None);
        }
        Ok(sent_images::read(&data_dir, &id, &key).ok().map(Buffer::from))
    }).await
}

#[napi]
async fn answer(data_dir: String, id: String, decision: String, values: Vec<String>, reason: Option<String>) -> Result<()> {
    validate_session_id(&id)?;
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| not_running(&id))?;
    decisions::answer(app, &id, &decision, values, reason.unwrap_or_default()).await
}
