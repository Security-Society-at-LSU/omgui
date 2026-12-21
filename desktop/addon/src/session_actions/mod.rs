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
use crate::runtime::Lease;
use crate::configuration::{notes, sidebar_projects::{configured_folder, is_local_absolute, registered_folder_available}};
use omgui_node_sessions::{QUEUED_ROW_PREFIX, decisions, not_running, queued_row_id, sent_files, sent_images};
use omgui_napi::{blocking, Operation, operation_error, validate_session_id};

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
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?;
    blocking(move || {
        let request: serde_json::Value = serde_json::from_str(&request).operation("Saved jams")?;
        lease.application().expect("the workspace application is loaded")
            .extension_action("jam", "jam".into(), "jamLibrary".into(), serde_json::json!({"session":session_id,"request":request}), true)
            .map(|result| result.to_string()).operation("Saved jams")
    }).await
}

#[napi]
async fn jam_action(data_dir: String, session_id: String, action: String) -> Result<()> {
    validate_session_id(&session_id)?;
    let action = serde_json::from_str::<serde_json::Value>(&action)
        .map_err(|error| Error::new(Status::InvalidArg, format!("Invalid Jam action: {error}")))?;
    let lease = Lease::acquire(data_dir).await?;
    lease.load().await?;
    blocking(move || {
        lease.application().expect("the workspace application is loaded")
            .extension_action("jam", "jam".into(), if action["kind"] == "review" { "jamReview" } else { "action" }.into(),
                serde_json::json!({"session":session_id,"action":action}), action["kind"] == "review").map(drop).operation("Update Jam")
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
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    blocking(move || {
        let unavailable = || Error::from_reason("The local project folder is unavailable");
        let dom = app.snapshot(&id).map_err(|_| unavailable())?;
        let root = local_root(&dom, &app, &id).ok_or_else(unavailable)?;
        let registered = root.str_attr(attr::PROJECT).filter(|p| !p.is_empty()).ok_or_else(unavailable)?;
        if project.as_deref().is_some_and(|selected| selected != registered) {
            return Err(Error::from_reason("This chat no longer belongs to the selected project"));
        }
        let folder = FileSettingsStore::in_data_dir(lease.data_dir()).load(registered)
            .map_err(|_| unavailable())?.folder.ok_or_else(unavailable)?;
        if !registered_folder_available(&folder) {
            return Err(unavailable());
        }
        if root.str_attr(attr::CWD).map(Path::new) != Some(folder.as_path()) {
            return Err(Error::from_reason("This chat's working folder no longer matches its registered project folder"));
        }
        if protect_data == Some(true) {
            let data = omgui_exec::paths::canonicalize(lease.data_dir()).map_err(|_| unavailable())?;
            if data.starts_with(&folder) || folder.starts_with(&data) {
                return Err(unavailable());
            }
        }
        folder.into_os_string().into_string().map_err(|_| unavailable())
    }).await
}

struct Harnesses<'a> {
    app: Option<&'a omgui_app::Application>,
    default: String,
    executables: std::collections::BTreeMap<String, PathBuf>,
}

impl<'a> Harnesses<'a> {
    fn load(data: &Path, app: Option<&'a omgui_app::Application>, include_paths: bool) -> Result<Self> {
        let (mut default, executables) = if app.is_none() || include_paths {
            let settings = ConfigStore::in_dir(data).load().operation("Load harness settings")?.harness;
            (settings.default, settings.executables)
        } else {
            Default::default()
        };
        if let Some(app) = app {
            default = app.refresh_harnesses().operation("Load harness settings")?;
        }
        Ok(Self { app, default, executables })
    }

    fn build(&self, entry: &Harness) -> Arc<dyn Adapter> {
        (entry.build)(&HarnessEnv::default(), self.executables.get(entry.id).cloned())
    }

    fn adapter(&self, entry: &Harness) -> Arc<dyn Adapter> {
        self.app.and_then(|app| app.adapter(entry.id)).unwrap_or_else(|| self.build(entry))
    }
}

#[napi]
async fn harnesses(data_dir: String, target: Option<String>) -> Result<String> {
    let target = target.as_deref();
    if target.is_some_and(|target| target != "omp2") {
        return Err(Error::new(Status::InvalidArg, "Unknown harness target"));
    }
    let only_omp2 = target == Some("omp2");
    let lease = Lease::acquire(data_dir).await?;
    let (default, adapters) = blocking(move || {
        let sources = Harnesses::load(lease.data_dir(), lease.application().map(AsRef::as_ref), false)?;
        let mut adapters: Vec<_> = omgui_app::HARNESSES.entries.iter()
            .filter(|entry| !only_omp2 || entry.id == "omp2")
            .filter_map(|entry| match sources.app {
                Some(app) => app.adapter(entry.id),
                None => Some(sources.build(entry)),
            }).collect();
        let default = sources.default;
        if !only_omp2
            && let Some(index) = adapters.iter().position(|adapter| adapter.harness() == default)
        {
            adapters[..=index].rotate_right(1);
        }
        Ok((default, adapters))
    }).await?;
    let defer_omp2 = target.is_none() && default != "omp2";
    let choices = futures::future::join_all(adapters.into_iter().map(|adapter| {
        let deferred = defer_omp2 && adapter.harness() == "omp2";
        async move {
            if deferred {
                return serde_json::json!({ "id": "omp2", "deferred": true, "unavailableReason": null });
            }
            let availability = adapter.picker_availability().await;
            let reason = if availability.is_ready() { None } else {
                Some(availability.detail.unwrap_or_else(|| "Unavailable".into()))
            };
            serde_json::json!({ "id": adapter.harness(), "unavailableReason": reason })
        }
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
    let config = session_controls::launch_config(app, &harness, choices, SessionConfig {
        session_id: id.clone(),
        cwd,
        project,
        ..SessionConfig::default()
    }).await?;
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

async fn local_session(app: &crate::runtime::AppHandle, id: &str, harness: Option<&'static str>) -> Result<bool> {
    let (app, id) = (app.clone(), id.to_owned());
    blocking(move || {
        let dom = app.snapshot(&id).operation("Inspect session")?;
        Ok(local_root(&dom, &app, &id).is_some_and(|root| harness.is_none_or(|name| root.str_attr(attr::HARNESS) == Some(name))))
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
    let mut prompt = Prompt { text, ..Prompt::default() };
    let staged = if images.is_empty() && files.is_empty() {
        None
    } else {
        let dir = sent_images::session_dir(lease.data_dir(), &id);
        let batches = blocking(move || {
            let mut batches = Batches::default();
            if !images.is_empty() {
                let (batch, attachments, keys) = sent_images::persist(&dir, images)
                    .operation("Store sent images")?;
                batches.images = Some(batch);
                (prompt.attachments, prompt.sent_images) = (attachments, keys);
            }
            if !files.is_empty() {
                let (batch, manifest) = sent_files::persist(&dir, files).operation("Store attached files")?;
                batches.files = Some(batch);
                prompt.context = Some(manifest);
            }
            Ok((prompt, batches))
        }).await;
        match batches {
            Ok((ready, batches)) => {
                prompt = ready;
                Some((batches, app.library().clone()))
            }
            Err(error) => return reject(error.reason),
        }
    };
    let sent = app.send_with_mode(&id, prompt, mode.or(Some(PromptMode::Queue))).await;
    let settle = move |delivery: DeliveryOutcome| async move {
        if let Some((batches, library)) = staged {
            batches.finish(&delivery.state, library, id).await;
        }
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

#[derive(Default)]
struct Batches {
    images: Option<tempfile::TempDir>,
    files: Option<tempfile::TempDir>,
}

impl Batches {
    async fn finish(self, state: &str, library: Arc<omgui_session::library::Library>, id: String) {
        if !matches!(state, "rejected" | "withdrawn") {
            for batch in self.images.into_iter().chain(self.files) { let _ = batch.keep(); }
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
            if let Some(batch) = self.images {
                let remove = withdrawn || sent_images::recorded(&library, &id, &sent_images::first_key(&batch)) == Some(false);
                finish(batch, "images", remove);
            }
            if let Some(batch) = self.files {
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
