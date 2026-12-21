use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use napi::{Error, Result};
use napi_derive::napi;
use omgui_updater::launch_session;
use omgui_harness_runtime::SessionConfig;
use omgui_settings::app::{ConfigStore, UpdateChannel, UpdaterSettings};
use omgui_updater::model::{InstalledStatus, ProductKind, ProductStatus, SignatureStatus, Verdict};
use omgui_updater::{APP, ELECTRON_RELEASE_SUPPORTED, Installed, TurnGate, Updater, UpdaterConfig, default_products};
use semver::Version;
use serde::{Serialize, Serializer, ser::SerializeStruct};
use tokio::sync::Mutex;

use crate::runtime::{Lease, exclusive};
use omgui_napi::{blocking, invalid, invalid_if, Operation};
use omgui_napi::{Resource, Shutdown};

const STORE: &str = "electron-updates";
const BUILD: &str = env!("CARGO_PKG_VERSION");

const MANAGED: &[(&str, &str)] = &[("omp", "omp"), ("claude", "claude-code"), ("codex", "codex"), ("agy", "antigravity")];

fn managed_harness(product: &str) -> Option<&'static str> {
    MANAGED.iter().find_map(|&(id, harness)| (id == product && omgui_app::HARNESSES.find(harness).is_some()).then_some(harness))
}

#[derive(Default)]
struct Slot {
    cached: Mutex<Option<Arc<Cached>>>,
    operation: Mutex<()>,
}

#[async_trait::async_trait]
impl Resource for Slot {
    fn order() -> Shutdown { Shutdown::Updates }

    async fn shutdown(&self) -> Result<()> {
        self.cached.lock().await.take();
        Ok(())
    }
}

struct Cached {
    settings: UpdaterSettings,
    executables: BTreeMap<String, PathBuf>,
    updater: Updater,
    warnings: Vec<String>,
}

impl Slot {
    async fn updater(&self, data: &Path) -> Result<Arc<Cached>> {
        let mut cached = self.cached.lock().await;
        let store = ConfigStore::in_dir(data);
        let (settings, executables) = blocking(move || {
            let saved = store.into_config().operation("Load update settings")?;
            Ok((saved.updater, saved.harness.executables))
        }).await?;
        if let Some(current) = cached.as_ref().filter(|c| c.settings == settings && c.executables == executables) {
            return Ok(current.clone());
        }
        let data = data.to_owned();
        let current = Arc::new(blocking(move || open(&data, settings, executables)).await?);
        *cached = Some(current.clone());
        Ok(current)
    }
}

fn open(data: &Path, settings: UpdaterSettings, executables: BTreeMap<String, PathBuf>) -> Result<Cached> {
    let mut products = default_products(Version::parse(BUILD).expect("workspace version is semver"));
    for product in &mut products {
        if let Some(path) = product.harness_id().and_then(|id| executables.get(id)) {
            product.installed = Installed::Executable(path.clone());
        }
        if product.kind == ProductKind::App {
            product.prereleases = settings.channel == UpdateChannel::Nightly;
            if !ELECTRON_RELEASE_SUPPORTED {
                product.asset = None;
            }
        }
    }
    let mut config = UpdaterConfig::new(data.join(STORE), products);
    config.github_token = settings.github_token.as_ref().filter(|token| !token.is_empty()).cloned();
    config.adapters = Some(omgui_app::update_gates::adapters());
    config.probe_timeout = Duration::from_secs(5);
    let mut warnings = Vec::new();
    for key in &settings.trusted_keys {
        match omgui_updater::parse_public_key(key) {
            Ok(key) => config.trusted_keys.push(key),
            Err(error) => warnings.push(format!("A configured updater trusted key is invalid: {error}")),
        }
    }
    let updater = Updater::open(config).operation("Open updater")?;
    Ok(Cached { settings, executables, updater, warnings })
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Action { Download, Install }

fn blocked(product: &ProductStatus) -> Option<&'static str> {
    if product.kind == ProductKind::App {
        if !ELECTRON_RELEASE_SUPPORTED {
            Some("Desktop updates are available only for Linux and Windows x64.")
        } else if product.offer.as_ref().is_some_and(|release| release.artifact.as_ref().is_none_or(|artifact| {
            artifact.checksum.is_none() || (artifact.attestation_url.is_none() && artifact.signature_url.is_none())
        })) {
            Some("This release has no authenticated desktop download for this platform.")
        } else {
            None
        }
    } else if product.id == "opencode" {
        Some("The OpenCode adapter connects to a server. Update the OpenCode server separately.")
    } else if managed_harness(&product.id).is_none() {
        Some("This harness is not managed by this desktop build.")
    } else if product.offer.as_ref().is_some_and(|release| release.artifact.as_ref().is_none_or(|artifact| artifact.checksum.is_none())) {
        Some("This release has no verifiable download for this platform.")
    } else {
        None
    }
}

fn controls(product: &ProductStatus) -> (Option<Action>, Option<&'static str>) {
    let blocked = blocked(product);
    let action = product.offer.as_ref().filter(|_| {
        product.current.is_some() && !matches!(product.installed, InstalledStatus::Unknown | InstalledStatus::Missing(_)) && blocked.is_none()
    }).map(|release| if product.staged.contains(&release.version) { Action::Install } else { Action::Download });
    (action, blocked)
}

struct Product<'a>(&'a ProductStatus);

#[derive(Serialize)]
struct Report<'a> {
    from: &'a Version,
    to: &'a Version,
    checks: Vec<Check<'a>>,
}

#[derive(Serialize)]
struct Check<'a> {
    label: &'static str,
    verdict: Verdict,
    details: &'a [String],
}

impl Serialize for Product<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let p = self.0;
        let (action, blocked) = controls(p);
        let installed = match &p.installed {
            InstalledStatus::Unknown => "Version not detected yet".into(),
            InstalledStatus::Running => "This desktop build".into(),
            InstalledStatus::Managed(path) => format!("{} (managed)", path.display()).into(),
            InstalledStatus::System(path) => path.to_string_lossy(),
            InstalledStatus::Missing(reason) => reason.as_str().into(),
        };
        let report = p.report.as_ref().map(|report| Report {
            from: &report.from, to: &report.to,
            checks: report.checks.iter().map(|check| Check {
                label: check.check.label(), verdict: check.verdict, details: &check.details,
            }).collect(),
        });
        let mut out = serializer.serialize_struct("Product", 15)?;
        out.serialize_field("id", &p.id)?;
        out.serialize_field("label", &p.label)?;
        out.serialize_field("source", &p.source)?;
        out.serialize_field("current", &p.current)?;
        out.serialize_field("installed", &installed)?;
        out.serialize_field("offered", &p.offer.as_ref().map(|r| &r.version))?;
        out.serialize_field("newest", &p.newest)?;
        out.serialize_field("changelog", &p.changelog)?;
        out.serialize_field("lastCheckUnix", &p.last_check_unix)?;
        out.serialize_field("staged", &p.staged)?;
        out.serialize_field("held", &p.held.as_ref().map(|h| &h.version))?;
        out.serialize_field("action", &action)?;
        out.serialize_field("blocked", &blocked)?;
        out.serialize_field("gateReport", &report)?;
        out.serialize_field("error", &p.error)?;
        out.end()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot<'a> {
    products: Vec<Product<'a>>,
    previous_app_version: Option<Version>,
    restored_app_version: Option<Version>,
    channel: UpdateChannel,
    check_interval_secs: u64,
    github_requests_left: Option<u64>,
    warnings: Vec<String>,
}

async fn snapshot(current: Arc<Cached>) -> Result<String> {
    blocking(move || {
        let updater = &current.updater;
        let overview = updater.overview();
        let mut warnings = current.warnings.clone();
        let (previous_app_version, restored_app_version) = if ELECTRON_RELEASE_SUPPORTED {
            let mut read = |version: omgui_util_api::error::Result<Option<Version>>| version.unwrap_or_else(|error| {
                warnings.push(format!("Cannot read the previous desktop version: {error}"));
                None
            });
            (read(updater.electron_previous()), read(updater.electron_pending_restore()))
        } else { (None, None) };
        serde_json::to_string(&Snapshot {
            previous_app_version,
            restored_app_version,
            products: overview.products.iter().map(Product).collect(),
            channel: current.settings.channel,
            check_interval_secs: current.settings.check_interval_secs.min(2_147_483),
            github_requests_left: overview.github_rate_limit.map(|limit| limit.remaining), warnings,
        }).operation("Read updates")
    }).await
}

async fn discover(updater: &Updater) {
    updater.detect().await;
    updater.check_all().await;
}

#[napi]
pub(crate) async fn updates_overview(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    snapshot(lease.state().resource::<Slot>().updater(lease.data_dir()).await?).await
}

#[napi]
pub(crate) async fn updates_check(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    let data = lease.data_dir().to_owned();
    drop(lease);
    let _operation = slot.operation.lock().await;
    let current = slot.updater(&data).await?;
    discover(&current.updater).await;
    snapshot(current).await
}

#[napi]
pub(crate) async fn updates_set_channel(data_dir: String, channel: String) -> Result<String> {
    let channel = match channel.as_str() {
        "stable" => UpdateChannel::Stable,
        "nightly" => UpdateChannel::Nightly,
        _ => return Err(invalid("Unknown update channel")),
    };
    exclusive(data_dir.clone(), move |data, _, _| {
        blocking(move || ConfigStore::in_dir(&data).edit(|config| config.updater.channel = channel)
            .operation("Save app update channel"))
    }).await?;
    updates_check(data_dir).await
}

impl Cached {
    fn require_action(&self, id: &str, expected: &str, next: Action) -> Result<&Updater> {
        let product = self.updater.product_status(id)
            .ok_or_else(|| invalid("Unknown update product"))?;
        let (action, blocked) = controls(&product);
        if action != Some(next) || product.offer.as_ref().is_none_or(|r| r.version.to_string() != expected) {
            return Err(Error::from_reason(blocked.unwrap_or("This update is no longer available for that action. Check for updates again.")));
        }
        if next == Action::Install && !self.warnings.is_empty() {
            return Err(Error::from_reason("Correct the invalid updater trusted keys before installing updates."));
        }
        Ok(&self.updater)
    }
}

#[napi]
pub(crate) async fn updates_download(data_dir: String, id: String, expected: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    let _operation = slot.operation.lock().await;
    let current = slot.updater(lease.data_dir()).await?;
    let updater = current.require_action(&id, &expected, Action::Download)?;
    if id == APP {
        let version = expected_version(&expected)?;
        updater.stage_electron_app(&version).await.operation("Download desktop update")?;
    } else {
        updater.stage(&id).await.operation("Download update")?;
    }
    snapshot(current).await
}

fn expected_version(expected: &str) -> Result<Version> {
    Version::parse(expected).map_err(|e| invalid(format!("Invalid update version: {e}")))
}

#[napi]
pub(crate) async fn updates_install_app(data_dir: String, expected: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let slot = lease.state().resource::<Slot>();
    let _operation = slot.operation.lock().await;
    let current = slot.updater(lease.data_dir()).await?;
    let updater = current.require_action(APP, &expected, Action::Install)?;
    let exe = updater.install_electron_app(&expected_version(&expected)?).await
        .operation("Install desktop update")?;
    executable_path(exe)
}

async fn idle_update<F: Future<Output = Result<String>>>(
    data_dir: String,
    busy: &'static str,
    run: impl FnOnce(Arc<Cached>) -> F,
) -> Result<String> {
    exclusive(data_dir, move |data, app, workspace| {
        let slot = workspace.resource::<Slot>();
        async move {
            if app.as_ref().is_some_and(|app| !app.bindings().is_empty()) {
                return Err(Error::from_reason(busy));
            }
            let _operation = slot.operation.lock().await;
            run(slot.updater(&data).await?).await
        }
    }).await
}

#[napi]
pub async fn updates_restore_app(data_dir: String, expected: String) -> Result<String> {
    if !ELECTRON_RELEASE_SUPPORTED {
        return Err(Error::from_reason("Desktop restore is available only on Windows and Linux x64."));
    }
    let expected = expected_version(&expected)?;
    idle_update(data_dir, "Close active sessions or restart the desktop before restoring a previous version.", move |current| async move {
        if !current.warnings.is_empty() {
            return Err(Error::from_reason("Correct the invalid updater trusted keys before restoring the desktop."));
        }
        let exe = current.updater.restore_electron_app(&expected, &TurnGate::default()).await
            .operation("Restore previous desktop version")?;
        executable_path(exe)
    }).await
}

#[napi]
pub(crate) async fn updates_app_handoff(data_dir: String) -> Result<Option<String>> {
    if !ELECTRON_RELEASE_SUPPORTED {
        return Ok(None);
    }
    let lease = Lease::acquire(data_dir).await?;
    let current = lease.state().resource::<Slot>().updater(lease.data_dir()).await?;
    blocking(move || {
        current.updater.electron_handoff().operation("Start installed desktop update")?
            .map(executable_path).transpose()
    }).await
}

fn executable_path(exe: PathBuf) -> Result<String> {
    exe.into_os_string().into_string().map_err(|_| Error::from_reason("The update executable path is not valid Unicode."))
}

#[napi]
pub(crate) async fn updates_install(data_dir: String, id: String, expected: String) -> Result<String> {
    invalid_if(id == APP, "Desktop updates require the desktop restart flow.")?;
    idle_update(data_dir, "Close active sessions or restart the desktop before installing a harness update.", move |current| async move {
        let updater = current.require_action(&id, &expected, Action::Install)?;
        if !updater.config().trusted_keys.is_empty() {
            let proof = updater.verify(&id).await.operation("Verify update")?;
            if !matches!(proof, SignatureStatus::Signed | SignatureStatus::Attested) {
                return Err(Error::from_reason(match proof {
                    SignatureStatus::Rejected(reason) => reason,
                    _ => "This update has no signature from a trusted key.".to_owned(),
                }));
            }
        }
        let report = updater.gate(&id).await.operation("Check update compatibility")?;
        if report.is_clean() {
            updater.swap(&id, &TurnGate::default()).await.operation("Install update")?;
        }
        snapshot(current).await
    }).await
}

pub async fn installation(lease: &Lease, harness: &str) -> Result<Option<(Updater, String)>> {
    let Some(product) = MANAGED.iter().find_map(|&(id, registered)| (harness == registered).then_some(id)) else { return Ok(None) };
    let active = lease.data_dir().join(STORE).join("versions").join(product).join("active.json");
    if !blocking(move || active.try_exists().operation("Check for managed harness")).await? {
        return Ok(None);
    }
    let current = lease.state().resource::<Slot>().updater(lease.data_dir()).await?;
    Ok(Some((current.updater.clone(), product.to_owned())))
}

pub async fn launch<T, F: Future<Output = omgui_util_api::error::Result<T>>>(
    managed: Option<(Updater, String)>,
    mut config: SessionConfig,
    run: impl FnOnce(SessionConfig) -> F,
) -> omgui_util_api::error::Result<T> {
    let require_managed = managed.is_some();
    launch_session(managed, |executable| async move {
        if require_managed { config.executable = executable; }
        if require_managed && config.executable.as_ref().is_none_or(|path| {
            !path.is_absolute() || !omgui_exec::program::is_executable(path) || omgui_exec::program::resolve(path) != *path
        }) {
            return Err(omgui_util_api::error::err(
                omgui_util_api::error::Errc::Rejected, "The active update does not resolve to its exact managed executable",
            ));
        }
        run(config).await
    }).await
}

#[cfg(test)]
mod tests;
