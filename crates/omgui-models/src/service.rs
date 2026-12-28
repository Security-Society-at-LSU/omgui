use std::{collections::HashMap, path::Path, sync::{Arc, Mutex}, time::{Duration, SystemTime}};

use futures::{TryFutureExt, future::join_all};
use crate::login::{Auth, Credential, ProviderEntry, ProviderKey, Removal};
use omgui_account_api::{CommandSpec, LoginControl, LoginKind, LoginUpdate, SignInMethod, SignInState};
use omgui_account_api::ports::{HarnessAccount, LoginStrategy};
use omgui_account_api::rpc::{self, LoginProvider, OmpRpc};
use omgui_exec::exec;
use omgui_model_config::{config::OmpConfig, keys, models_yml::ModelsYml};
use omgui_model_config::settings::{self, HarnessModel, ModelSettings, STALE, ValidationError};
use omgui_model_config::workflows::WorkflowFiles;
use omgui_settings_api::{OmpFiles, validation::{OmpFilesResolver, SettingsValidator}};
use omgui_settings_api::selector::{Catalog, ModelInfo, RoleAssignment, Selector};
use omgui_util_api::{LockExt, ensure, error::{Errc, Error, Result, err, fail}};
use tokio::sync::{OnceCell, mpsc::{self, UnboundedReceiver, UnboundedSender, unbounded_channel}};
use tokio::time::{Instant, timeout_at};

pub const OMP: &str = "omp";
const ACCOUNT_LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

type Login = dyn LoginStrategy<mpsc::Receiver<LoginControl>, mpsc::Sender<LoginUpdate>>;
type Account = dyn HarnessAccount<Login>;
type Extra = serde_json::Map<String, serde_json::Value>;
type RpcModel = rpc::ModelInfo<Extra>;

pub enum FilesSource {
    Fixed(OmpFiles),
    Resolve(Arc<dyn OmpFilesResolver>),
}

pub struct Parts {
    pub rpc: Arc<dyn OmpRpc<Extra>>,
    pub login_provider: Box<dyn Fn(LoginProvider) -> Box<Login> + Send + Sync>,
    pub files: FilesSource,
    pub validator: Arc<dyn SettingsValidator<serde_json::Value>>,
    pub harnesses: Vec<Arc<Account>>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SubscriptionAccount {
    pub provider: String,
    pub service: String,
    pub account: Option<String>,
    pub credential_id: Option<i64>,
}

impl std::fmt::Debug for SubscriptionAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("SubscriptionAccount(..)") }
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ModelChange {
    Model { id: String, enabled: bool },
    Provider { id: String, enabled: bool },
    Override { value: settings::ModelOverride },
    RemoveOverride { id: String },
    CustomProvider { value: settings::ProviderInput },
    RemoveCustomProvider { id: String },
    #[serde(rename_all = "camelCase")]
    Harness { id: String, before_model: String, before_effort: String, model: String, effort: String },
}

pub struct SettingsLoad {
    pub settings: ModelSettings,
    pub documents: SettingsDocuments,
    pub catalog_error: Option<String>,
}

pub struct SettingsDocuments {
    pub stamp: SettingsStamp,
    config: OmpConfig,
    models: ModelsYml,
}

impl SettingsDocuments {
    pub fn read(files: &OmpFiles) -> Result<Self, ValidationError> {
        let err = |location: &'static str| move |error: Error| ValidationError { location: location.into(), message: error.message };
        let stamp = SettingsStamp::of(files);
        let config = OmpConfig::load(&files.config()).map_err(err("config.yml"))?;
        let models = ModelsYml::load(&files.models()).map_err(err("models.yml"))?;
        let role_error = err("Model settings");
        for assignment in config.model_roles().map_err(role_error)? {
            config.fallback_chain(&assignment.role).map_err(role_error)?;
        }
        Ok(Self { stamp, config, models })
    }

    pub fn files(&self) -> [&omgui_fs::Snapshot; 2] {
        [self.config.snapshot(), self.models.snapshot()]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SettingsStamp {
    pub config: Option<(SystemTime, u64)>,
    pub models: Option<(SystemTime, u64)>,
}

impl SettingsStamp {
    pub fn of(files: &OmpFiles) -> Self {
        let read = |path: &Path| std::fs::metadata(path).ok().and_then(|meta| meta.modified().ok().map(|modified| (modified, meta.len())));
        Self { config: read(&files.config()), models: read(&files.models()) }
    }
}

struct Inner {
    parts: Parts,
    resolved: OnceCell<OmpFiles>,
    catalog_stamp: tokio::sync::Mutex<Option<(SettingsStamp, Result<()>)>>,
    login_providers: Mutex<Vec<LoginProvider>>,
    logins: Mutex<HashMap<ProviderKey, UnboundedSender<LoginControl>>>,
}

#[derive(Clone)]
pub struct Backend(Arc<Inner>);

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Backend") }
}

impl Backend {
    pub fn new(parts: Parts) -> Self {
        Self(Arc::new(Inner {
            parts, resolved: OnceCell::new(), catalog_stamp: Default::default(),
            login_providers: Mutex::default(), logins: Mutex::default(),
        }))
    }

    pub async fn files(&self) -> Result<OmpFiles> {
        match &self.0.parts.files {
            FilesSource::Fixed(files) => Ok(files.clone()),
            FilesSource::Resolve(resolver) => self.0.resolved.get_or_try_init(|| resolver.resolve()).await.cloned(),
        }
    }

    pub async fn workflows(&self) -> Result<(WorkflowFiles, &dyn SettingsValidator<serde_json::Value>)> {
        Ok((WorkflowFiles::new(&self.files().await?), self.0.parts.validator.as_ref()))
    }

    fn harness(&self, id: &str) -> Result<&Account> {
        self.0.parts.harnesses.iter().map(Arc::as_ref).find(|h| h.id() == id).ok_or_else(|| err(Errc::NotFound, format!("unknown harness {id}")))
    }

    async fn refresh_login_providers(&self) -> Result<Vec<LoginProvider>> {
        self.0.parts.rpc.get_login_providers().await.inspect(|providers| self.0.login_providers.locked().clone_from(providers))
    }

    async fn provider_names(&self) -> HashMap<String, String> {
        if self.0.login_providers.locked().is_empty() { let _ = self.refresh_login_providers().await; }
        self.0.login_providers.locked().iter().map(|p| (p.id.clone(), p.name.clone())).collect()
    }

    pub async fn providers(&self) -> Vec<ProviderEntry> {
        use Removal::{Command, Listed, Unsupported};
        let omp = |id, name, auth, removal| ProviderEntry { key: ProviderKey::new(OMP, id), name, auth, removal, harness_name: OMP.into() };
        let mut entries = match self.refresh_login_providers().await {
            Ok(mut providers) => {
                providers.sort_by_cached_key(|p| (!p.authenticated, !p.authenticated && !p.available, p.name.to_lowercase()));
                providers.into_iter().map(|p| {
                    let auth = if p.authenticated || p.available { Auth::Login { signed_in: p.authenticated, account: None } }
                        else { Auth::Unavailable { reason: "omp offers no sign in for this provider now".into() } };
                    omp(p.id, p.name, auth, Listed)
                }).collect()
            }
            Err(e) => vec![omp(OMP.into(), OMP.into(), Auth::Unavailable { reason: e.message }, Unsupported)],
        };
        self.add_api_keys(&mut entries).await;
        for h in &self.0.parts.harnesses {
            let (auth, removal) = match h.sign_in_state().await {
                SignInState::SignedIn { method, account } => (Auth::Login { signed_in: true, account }, h.logout_command().map_or(Unsupported, |_| Command(method))),
                SignInState::SignedOut => (Auth::Login { signed_in: false, account: None }, Unsupported),
                SignInState::Unknown { reason } => (Auth::Unavailable { reason }, Unsupported),
            };
            entries.push(ProviderEntry { removal, key: ProviderKey::new(h.id(), h.id()), name: h.name().into(), harness_name: h.name().into(), auth });
        }
        entries
    }

    pub async fn subscription_accounts(&self) -> Vec<SubscriptionAccount> {
        let deadline = Instant::now() + ACCOUNT_LOOKUP_TIMEOUT;
        let native = join_all(self.0.parts.harnesses.iter().map(|h| async move {
            let SignInState::SignedIn { method: SignInMethod::Subscription, account } = timeout_at(deadline, h.sign_in_state()).await.ok()? else { return None };
            Some(SubscriptionAccount { provider: format!("native:{}", h.id()), service: format!("{} (native)", h.name()), account, credential_id: None })
        }));
        let omp = async {
            let Ok(Ok(providers)) = timeout_at(deadline, self.0.parts.rpc.get_login_providers()).await else { return Vec::new() };
            join_all(providers.into_iter().filter(|p| p.authenticated).map(|p| async move {
                let accounts = timeout_at(deadline, self.0.parts.rpc.get_logout_accounts(&p.id)).await.ok().and_then(Result::ok).unwrap_or_default();
                accounts.into_iter().filter(move |a| a.provider == p.id && a.kind == "oauth").map(move |a| SubscriptionAccount {
                    provider: a.provider, service: p.name.clone(), credential_id: Some(a.credential_id),
                    account: (!a.label.trim().is_empty()).then_some(a.label),
                })
            })).await
        };
        let (omp, native) = tokio::join!(omp, native);
        omp.into_iter().flatten().chain(native.into_iter().flatten()).collect()
    }

    async fn add_api_keys(&self, entries: &mut Vec<ProviderEntry>) {
        let Ok(models) = self.files().await.and_then(|files| ModelsYml::load(&files.models())) else { return };
        let oauth = self.0.login_providers.locked();
        for (provider, builtin) in keys::candidates(&models) {
            if oauth.iter().any(|p| p.id == provider) { continue; }
            let Some((configured_via, instructions)) = keys::credential_hint(&models, provider, builtin, keys::env_present) else { continue };
            let auth = Auth::ApiKey { configured_via, instructions };
            entries.push(ProviderEntry { removal: Removal::Unsupported, key: ProviderKey::new(OMP, provider), name: provider.into(), harness_name: "omp API keys".into(), auth });
        }
    }

    pub fn login(&self, key: ProviderKey) -> UnboundedReceiver<LoginUpdate> {
        let (sender, controls) = unbounded_channel();
        let (updates, receiver) = unbounded_channel();
        let mut logins = self.0.logins.locked();
        logins.retain(|_, control| !control.is_closed());
        logins.insert(key.clone(), sender);
        drop(logins);
        let backend = self.clone();
        tokio::spawn(async move {
            if let Err(error) = backend.run_login(key, controls, &updates).await {
                let _ = updates.send(LoginUpdate::Failed(error.message));
            }
        });
        receiver
    }

    async fn run_login(&self, key: ProviderKey, mut controls: UnboundedReceiver<LoginControl>, updates: &UnboundedSender<LoginUpdate>) -> Result<()> {
        let (strategy, harness) = if key.harness == OMP {
            let known = self.0.login_providers.locked().iter().find(|p| p.id == key.provider).cloned();
            let provider = known.unwrap_or_else(|| LoginProvider { id: key.provider.clone(), name: key.provider, available: true, authenticated: false });
            ((self.0.parts.login_provider)(provider), None)
        } else {
            let harness = self.harness(&key.harness)?;
            (harness.login(LoginKind::Browser)?, Some(harness))
        };
        let (control_tx, control_rx) = mpsc::channel(16);
        let (update_tx, mut update_rx) = mpsc::channel(16);
        let forward = async move {
            while let Some(control) = controls.recv().await {
                if control_tx.send(control).await.is_err() { break; }
            }
        };
        let run = async move { tokio::select! { _ = strategy.run(control_rx, update_tx) => (), _ = forward => () } };
        tokio::join!(run, async {
            while let Some(mut update) = update_rx.recv().await {
                if let (Some(h), LoginUpdate::Succeeded { .. }) = (harness, &update)
                    && !matches!(h.sign_in_state().await, SignInState::SignedIn { .. }) {
                    update = LoginUpdate::Failed(format!("{} still reports no sign in", h.name()));
                }
                let _ = updates.send(update);
            }
        });
        Ok(())
    }

    fn send_control(&self, key: &ProviderKey, input: LoginControl) {
        if let Some(control) = self.0.logins.locked().get(key) { let _ = control.send(input); }
    }

    pub fn submit_input(&self, key: &ProviderKey, text: String) { self.send_control(key, LoginControl::SubmitInput(text)); }
    pub fn cancel(&self, key: &ProviderKey) { self.send_control(key, LoginControl::Cancel); }

    pub async fn credentials(&self, entry: &ProviderEntry) -> Result<Vec<Credential>> {
        let key = &entry.key;
        if key.harness == OMP {
            let accounts = self.0.parts.rpc.get_logout_accounts(&key.provider).await?;
            return Ok(accounts.into_iter().filter(|a| a.provider == key.provider).map(|a| Credential { id: Some(a.credential_id), label: a.label, detail: a.detail, active: a.active }).collect());
        }
        let (_, command) = self.logout_command(key)?;
        let Auth::Login { signed_in: true, account } = &entry.auth else { return Ok(Vec::new()) };
        Ok(vec![command_credential(account.as_deref(), &command)])
    }

    pub async fn sign_out(&self, entry: &ProviderEntry, credential: &Credential) -> Result<Option<String>> {
        let key = &entry.key;
        match (key.harness == OMP, credential.id) {
            (true, Some(id)) => {
                let current = self.credentials(entry).await?;
                ensure!(current.iter().any(|c| c.id == Some(id) && c.label == credential.label && c.detail == credential.detail),
                    Errc::InvalidArgument, "The stored sign in changed. Check the account again");
                self.0.parts.rpc.logout(&key.provider, id).await
            }
            (false, None) => {
                let (harness, command) = self.logout_command(key)?;
                let (Removal::Command(method), Auth::Login { signed_in: true, account }) = (&entry.removal, &entry.auth) else {
                    return fail(Errc::InvalidArgument, "No confirmed command sign in");
                };
                let expected = SignInState::SignedIn { method: method.clone(), account: account.clone() };
                ensure!(harness.sign_in_state().await == expected, Errc::InvalidArgument, "The active sign in changed. Check the account again");
                let process = exec::command(&command.program, &command.args, &command.env, command.current_dir.as_deref());
                let process = exec::track_job(process, format!("{} sign-out", key.harness))?;
                exec::run_checked(process).await.map_err(|error| err(Errc::Io, format!("`{}` failed: {error}", command_line(&command))))?;
                let SignInState::SignedIn { method, .. } = harness.sign_in_state().await else { return Ok(None) };
                use SignInMethod::*;
                Ok(Some(match method {
                    Subscription => "a subscription".into(),
                    ApiKey => "an API key".into(),
                    ApiKeyHelper => "an API key helper".into(),
                    OAuthToken => "an OAuth token".into(),
                    ThirdParty => "a third-party provider".into(),
                    Other(method) => method,
                }))
            }
            _ => fail(Errc::InvalidArgument, format!("{} has no such stored sign in", key.provider)),
        }
    }

    fn logout_command(&self, key: &ProviderKey) -> Result<(&Account, CommandSpec)> {
        let harness = self.harness(&key.harness)?;
        let command = harness.logout_command().ok_or_else(|| err(Errc::Unsupported, format!("{} has no sign out", harness.name())))?;
        Ok((harness, command))
    }

    pub async fn prepare_catalog(&self, force: bool) -> Result<()> { self.validate_catalog(&self.files().await?, force, false).await }
    pub async fn prepare_draft_catalog(&self) -> Result<()> { self.validate_catalog(&self.files().await?, false, true).await }

    async fn validate_catalog(&self, files: &OmpFiles, force: bool, retry_rejected: bool) -> Result<()> {
        let mut current = self.0.catalog_stamp.lock().await;
        let stamp = SettingsStamp::of(files);
        let result = match current.as_ref().filter(|_| !force) {
            Some((old, result)) if *old == stamp && (!retry_rejected || result.is_ok()) => return result.clone(),
            Some((old, Ok(()))) if old.models == stamp.models => Ok(()),
            _ if stamp.models.is_some() => ModelsYml::load(&files.models())?.validate(self.0.parts.validator.as_ref()).await,
            _ => Ok(()),
        };
        if result.is_ok() { self.0.parts.rpc.invalidate_catalog().await; }
        if let Err(e) = &result && e.code != Errc::Rejected { return result; }
        *current = Some((stamp, result.clone()));
        result
    }

    pub async fn catalog(&self) -> Result<Catalog> {
        let files = self.files().await?;
        let config = OmpConfig::load(&files.config())?;
        self.validate_catalog(&files, false, false).await?;
        catalog(&self.0.parts.rpc.get_available_models().await?, &config, &self.provider_names().await)
    }

    async fn available_models(&self) -> Result<Vec<RpcModel>> {
        self.prepare_catalog(false).and_then(|_| self.0.parts.rpc.get_available_models()).await
    }

    pub async fn load_settings(&self, documents: SettingsDocuments) -> SettingsLoad {
        let available = self.available_models().await;
        let catalog_error = available.as_ref().err().map(ToString::to_string);
        let mut settings = settings::settings(&documents.config, &documents.models, available.as_deref().unwrap_or_default(), &self.provider_names().await);
        settings.harnesses = self.0.parts.harnesses.iter().filter_map(|h| {
            let settings = h.read_model().ok()?;
            Some(HarnessModel {
                harness: h.id().into(), name: h.name().into(), efforts: h.efforts().iter().copied().map(String::from).collect(),
                config_path: h.config_path().map_or_else(String::new, |path| path.display().to_string()),
                model: settings.model.unwrap_or_default(), effort: settings.effort.unwrap_or_default(),
            })
        }).collect();
        SettingsLoad { settings, documents, catalog_error }
    }

    pub async fn settings_stamp(&self) -> Option<SettingsStamp> { self.files().await.ok().map(|files| SettingsStamp::of(&files)) }

    pub async fn save_settings(&self, documents: SettingsDocuments, change: ModelChange) -> Result<SettingsLoad, Vec<ValidationError>> {
        let err = |location: &'static str| move |error: Error| vec![ValidationError { location: location.into(), message: error.message }];
        let SettingsDocuments { mut config, mut models, .. } = documents;
        let models_edited = match change {
            ModelChange::Model { id, enabled } => {
                let available = self.available_models().await.unwrap_or_default();
                settings::set_model(&mut config, &available, &id, enabled)?;
                false
            }
            ModelChange::Provider { id, enabled } => {
                let available = self.available_models().await.unwrap_or_default();
                settings::set_provider(&mut config, &available, &id, enabled)?;
                false
            }
            ModelChange::Override { value } => settings::set_override(&mut models, value)?,
            ModelChange::RemoveOverride { id } => settings::set_override(&mut models, settings::ModelOverride { selector: id, fields: Default::default() })?,
            ModelChange::CustomProvider { value } => settings::set_custom_provider(&mut models, value)?,
            ModelChange::RemoveCustomProvider { id } => settings::remove_custom_provider(&mut models, &id)?,
            ModelChange::Harness { id, before_model, before_effort, model, effort } => {
                let stale = || vec![ValidationError { location: id.clone(), message: STALE.into() }];
                let harness = self.harness(&id).map_err(|_| stale())?;
                let mut current = harness.read_model().map_err(|_| stale())?;
                if current.model.as_deref().unwrap_or_default() != before_model || current.effort.as_deref().unwrap_or_default() != before_effort {
                    return Err(stale());
                }
                let (model, effort) = (model.trim(), effort.trim());
                if model != before_model || effort != before_effort {
                    let invalid = |message| vec![ValidationError { location: harness.name().into(), message }];
                    if model.chars().any(|c| c.is_whitespace() || c.is_control()) {
                        return Err(invalid(format!("model `{model}` must have no spaces")));
                    }
                    if !effort.is_empty() && !harness.efforts().contains(&effort) {
                        return Err(invalid(format!("effort `{effort}` is not one of {}", harness.efforts().join(", "))));
                    }
                    if model != before_model { current.model = (!model.is_empty()).then(|| model.to_owned()); }
                    if effort != before_effort { current.effort = (!effort.is_empty()).then(|| effort.to_owned()); }
                    harness.write_model(&current).map_err(err(harness.name()))?;
                }
                false
            }
        };
        let validator = self.0.parts.validator.as_ref();
        if config.is_edited() {
            config.validate(validator).await.map_err(err("config.yml"))?;
            config.save().map_err(err("config.yml"))?;
        }
        if models_edited {
            models.validate(validator).await.map_err(err("models.yml"))?;
            models.save().map_err(err("models.yml"))?;
        }
        let files = self.files().await.map_err(err("Model settings"))?;
        let documents = SettingsDocuments::read(&files).map_err(|e| vec![e])?;
        if models_edited && documents.models.text() == models.text() {
            let mut current = self.0.catalog_stamp.lock().await;
            self.0.parts.rpc.invalidate_catalog().await;
            *current = Some((documents.stamp, Ok(())));
        }
        Ok(self.load_settings(documents).await)
    }
}

fn command_credential(account: Option<&str>, command: &CommandSpec) -> Credential {
    let command = command_line(command);
    let detail = match account {
        Some(_) => format!("The account is checked again before running `{command}`."),
        None => format!("`{command}` signs out whichever account is active when it runs."),
    };
    Credential { id: None, label: account.unwrap_or("Current CLI account").into(), detail, active: true }
}

fn command_line(command: &CommandSpec) -> String {
    let program = command.program.file_stem().unwrap_or(command.program.as_os_str()).to_string_lossy();
    std::iter::once(program.as_ref()).chain(command.args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ")
}

fn catalog(available: &[RpcModel], config: &OmpConfig, names: &HashMap<String, String>) -> Result<Catalog> {
    let assignments = config.model_roles()?;
    let models: Vec<_> = available.iter().map(|m| ModelInfo {
        selector: m.selector(),
        name: if m.name.is_empty() { &m.id } else { &m.name }.clone(),
        provider: names.get(&m.provider).filter(|name| !name.is_empty()).unwrap_or(&m.provider).clone(),
    }).collect();
    let ids = available.iter().zip(&models).rev().map(|(m, row)| (m.id.as_str(), &row.selector));
    let qualified = models.iter().rev().map(|row| (row.selector.as_str(), &row.selector));
    let lookup: HashMap<_, _> = ids.chain(qualified).collect();
    let mut resolved = HashMap::new();
    for _depth in 0..=4 {
        let resolve = |s: &Selector| s.role_name().map_or_else(|| lookup.get(s.model_name()?), |role| resolved.get(role));
        resolved = assignments.iter().filter_map(|a| Some((a.role.as_str(), *a.candidates.iter().find_map(resolve)?))).collect();
    }
    let roles = assignments.iter().filter_map(|a| resolved.get(a.role.as_str()).map(|&selector| RoleAssignment { role: a.role.clone(), selector: selector.clone() })).collect();
    Ok(Catalog { models, roles })
}

#[cfg(test)]
mod tests;
