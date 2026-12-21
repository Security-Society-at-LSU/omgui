use std::{collections::HashMap, path::Path, sync::{Arc, Mutex}, time::{Duration, SystemTime}};

use futures::future::join_all;
use crate::login::{Auth, Credential, ProviderEntry, ProviderKey, Removal};
use omgui_account_api::{CommandSpec, LoginControl, LoginKind, LoginUpdate, SignInMethod, SignInState};
use omgui_account_api::ports::{HarnessAccount, LoginStrategy, OmpProviderAccount};
use omgui_account_api::rpc::{self, LoginProvider, OmpRpc};
use omgui_exec::exec;
use omgui_model_config::{config::OmpConfig, keys::{self, KeySource}, models_yml::ModelsYml};
use omgui_model_config::settings::{self, HarnessModel, ModelSettings, Section, ValidationError};
use omgui_model_config::workflows::{Workflow, WorkflowFiles, WorkflowSnapshot};
use omgui_settings_api::{OmpFiles, validation::{OmpFilesResolver, SettingsValidator}};
use omgui_settings_api::selector::{Catalog, ModelInfo, ModelRef, RoleAssignment, Selector};
use omgui_util_api::{LockExt, error::{Errc, Error, Result, err, fail}};
use tokio::sync::{OnceCell, mpsc::{self, UnboundedReceiver, UnboundedSender, unbounded_channel}};
use tokio::time::{Instant, timeout, timeout_at};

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
    pub omp_account: Arc<dyn OmpProviderAccount<Login>>,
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

pub async fn subscription_accounts(rpc: &dyn OmpRpc<Extra>, harnesses: &[Arc<Account>]) -> Vec<SubscriptionAccount> {
    let native = join_all(harnesses.iter().map(|h| async move {
        let SignInState::SignedIn { method: SignInMethod::Subscription, account } = timeout(ACCOUNT_LOOKUP_TIMEOUT, h.sign_in_state()).await.ok()? else { return None };
        Some(SubscriptionAccount { provider: format!("native:{}", h.id()), service: format!("{} (native)", h.name()), account, credential_id: None })
    }));
    let omp = async {
        let deadline = Instant::now() + ACCOUNT_LOOKUP_TIMEOUT;
        let Ok(Ok(providers)) = timeout_at(deadline, rpc.get_login_providers()).await else { return Vec::new() };
        join_all(providers.into_iter().filter(|p| p.authenticated).map(|p| async move {
            let Ok(Ok(accounts)) = timeout_at(deadline, rpc.get_logout_accounts(&p.id)).await else { return Vec::new() };
            accounts.into_iter().filter(|a| a.provider == p.id && a.kind == "oauth").map(|a| SubscriptionAccount {
                provider: a.provider, service: p.name.clone(), credential_id: Some(a.credential_id),
                account: (!a.label.trim().is_empty()).then_some(a.label),
            }).collect()
        })).await
    };
    let (omp, native) = tokio::join!(omp, native);
    omp.into_iter().flatten().chain(native.into_iter().flatten()).collect()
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

    pub async fn load_workflows(&self) -> Result<(Vec<Workflow>, WorkflowSnapshot)> {
        WorkflowFiles::new(&self.files().await?).load()
    }

    pub async fn save_workflow(&self, workflow: &Workflow, previous_role: Option<&str>, snapshot: &WorkflowSnapshot) -> Result<()> {
        WorkflowFiles::new(&self.files().await?).save(workflow, previous_role, snapshot, self.0.parts.validator.as_ref()).await
    }

    pub async fn delete_workflow(&self, role: &str, snapshot: &WorkflowSnapshot) -> Result<()> {
        WorkflowFiles::new(&self.files().await?).delete(role, snapshot, self.0.parts.validator.as_ref()).await
    }

    fn harness(&self, id: &str) -> Result<&Account> {
        self.0.parts.harnesses.iter().map(Arc::as_ref).find(|h| h.id() == id).ok_or_else(|| err(Errc::NotFound, format!("unknown harness {id}")))
    }

    async fn refresh_login_providers(&self) -> Result<Vec<LoginProvider>> {
        let providers = self.0.parts.rpc.get_login_providers().await?;
        *self.0.login_providers.locked() = providers.clone();
        Ok(providers)
    }

    async fn provider_names(&self) -> HashMap<String, String> {
        if self.0.login_providers.locked().is_empty() { let _ = self.refresh_login_providers().await; }
        self.0.login_providers.locked().iter().map(|p| (p.id.clone(), p.name.clone())).collect()
    }

    pub async fn providers(&self) -> Vec<ProviderEntry> {
        use Removal::{Command, Listed, Unsupported};
        let mut entries = Vec::new();
        let mut omp = |id, name, auth, removal| entries.push(ProviderEntry { key: ProviderKey::new(OMP, id), name, auth, removal, harness_name: OMP.into() });
        match self.refresh_login_providers().await {
            Ok(mut providers) => {
                providers.sort_by_cached_key(|p| (!p.authenticated, !p.authenticated && !p.available, p.name.to_lowercase()));
                for p in providers {
                    let auth = if p.authenticated || p.available { Auth::Login { signed_in: p.authenticated, account: None } }
                        else { Auth::Unavailable { reason: "omp offers no sign in for this provider now".into() } };
                    omp(p.id, p.name, auth, Listed);
                }
            }
            Err(e) => omp(OMP.into(), OMP.into(), Auth::Unavailable { reason: e.message }, Unsupported),
        }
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
        subscription_accounts(self.0.parts.rpc.as_ref(), &self.0.parts.harnesses).await
    }

    async fn add_api_keys(&self, entries: &mut Vec<ProviderEntry>) {
        let Ok(models) = self.files().await.and_then(|files| ModelsYml::load(&files.models())) else { return };
        let oauth = self.0.login_providers.locked();
        let custom = models.providers().into_iter().filter(|e| e.api_key.is_some() || e.base_url.is_some()).map(|e| (e.id, false));
        let builtin = keys::listed_builtins().filter(|p| models.provider(p).is_none()).map(|p| (p.to_owned(), true));
        for (provider, builtin) in custom.chain(builtin) {
            if oauth.iter().any(|p| p.id == provider) { continue; }
            let names = keys::builtin_environment_names(&provider);
            let source = keys::credential_source(&models, &provider, names, &keys::env_present);
            if builtin && !matches!(source, KeySource::Environment(_)) { continue; }
            let auth = Auth::ApiKey { configured_via: source.configured_via(), instructions: keys::key_instructions(&provider, &source, names) };
            entries.push(ProviderEntry { removal: Removal::Unsupported, key: ProviderKey::new(OMP, &provider), name: provider, harness_name: "omp API keys".into(), auth });
        }
    }

    pub fn login(&self, key: ProviderKey) -> UnboundedReceiver<LoginUpdate> {
        let (sender, controls) = unbounded_channel();
        let (updates, receiver) = unbounded_channel();
        {
            let mut logins = self.0.logins.locked();
            logins.retain(|_, control| !control.is_closed());
            logins.insert(key.clone(), sender);
        }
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
            (self.0.parts.omp_account.login_provider(provider)?, None)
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
                if !current.iter().any(|c| c.id == Some(id) && c.label == credential.label && c.detail == credential.detail) {
                    return fail(Errc::InvalidArgument, "The stored sign in changed. Check the account again");
                }
                self.0.parts.rpc.logout(&key.provider, id).await
            }
            (false, None) => {
                let (harness, command) = self.logout_command(key)?;
                let (Removal::Command(method), Auth::Login { signed_in: true, account }) = (&entry.removal, &entry.auth) else {
                    return fail(Errc::InvalidArgument, "No confirmed command sign in");
                };
                let expected = SignInState::SignedIn { method: method.clone(), account: account.clone() };
                if harness.sign_in_state().await != expected {
                    return fail(Errc::InvalidArgument, "The active sign in changed. Check the account again");
                }
                let process = exec::command(&command.program, &command.args, &command.env, command.current_dir.as_deref());
                let process = exec::track_job(process, format!("{} sign-out", key.harness))?;
                exec::run_checked(process).await.map_err(|error| err(Errc::Io, format!("`{}` failed: {error}", command_line(&command))))?;
                Ok(match harness.sign_in_state().await {
                    SignInState::SignedIn { method, .. } => Some(method_name(method)),
                    SignInState::SignedOut | SignInState::Unknown { .. } => None,
                })
            }
            _ => fail(Errc::InvalidArgument, format!("{} has no such stored sign in", key.provider)),
        }
    }

    fn logout_command(&self, key: &ProviderKey) -> Result<(&Account, CommandSpec)> {
        let harness = self.harness(&key.harness)?;
        let command = harness.logout_command().ok_or_else(|| err(Errc::Unsupported, format!("{} has no sign out", harness.name())))?;
        Ok((harness, command))
    }

    pub async fn prepare_catalog(&self, force: bool) -> Result<()> { self.validate_catalog(force, false).await }
    pub async fn prepare_draft_catalog(&self) -> Result<()> { self.validate_catalog(false, true).await }

    async fn validate_catalog(&self, force: bool, retry_rejected: bool) -> Result<()> {
        let files = self.files().await?;
        let mut current = self.0.catalog_stamp.lock().await;
        let stamp = SettingsStamp::of(&files);
        let previous = current.as_ref().filter(|_| !force);
        if let Some((old, result)) = previous && *old == stamp && (!retry_rejected || result.is_ok()) { return result.clone(); }
        let valid = previous.is_some_and(|(old, result)| result.is_ok() && old.models == stamp.models);
        let result = if stamp.models.is_some() && !valid {
            ModelsYml::load(&files.models())?.validate(self.0.parts.validator.as_ref()).await
        } else { Ok(()) };
        if result.is_ok() { self.0.parts.rpc.invalidate_catalog().await; }
        if result.as_ref().is_err_and(|e| e.code != Errc::Rejected) { return result; }
        *current = Some((stamp, result.clone()));
        result
    }

    async fn available_models(&self) -> Result<Vec<RpcModel>> {
        self.prepare_catalog(false).await?;
        self.0.parts.rpc.get_available_models().await
    }

    pub async fn catalog(&self) -> Result<Catalog> {
        let config = OmpConfig::load(&self.files().await?.config())?;
        catalog(&self.available_models().await?, &config, &self.provider_names().await)
    }

    pub async fn load_settings(&self, documents: SettingsDocuments, section: Section) -> SettingsLoad {
        use Section::*;
        let available = if matches!(section, All | Models | Providers) { self.available_models().await } else { Ok(Vec::new()) };
        let catalog_error = available.as_ref().err().map(ToString::to_string);
        let names = if matches!(section, All | Providers) { self.provider_names().await } else { HashMap::new() };
        let mut settings = settings::settings(&documents.config, &documents.models, available.as_deref().unwrap_or_default(), &names, section);
        if matches!(section, All | Harnesses) {
            settings.harnesses = self.0.parts.harnesses.iter().filter_map(|h| {
                let settings = h.read_model().ok()?;
                Some(HarnessModel {
                    harness: h.id().into(), name: h.name().into(), efforts: h.efforts().iter().copied().map(String::from).collect(),
                    config_path: h.config_path().map(|path| path.display().to_string()).unwrap_or_default(),
                    model: settings.model.unwrap_or_default(), effort: settings.effort.unwrap_or_default(),
                })
            }).collect();
        }
        SettingsLoad { settings, documents, catalog_error }
    }

    pub async fn settings_stamp(&self) -> Option<SettingsStamp> { self.files().await.ok().map(|files| SettingsStamp::of(&files)) }

    pub async fn save_settings(&self, loaded: SettingsLoad, settings: ModelSettings) -> Result<SettingsLoad, Vec<ValidationError>> {
        let err = |location: &'static str| move |error: Error| vec![ValidationError { location: location.into(), message: error.message }];
        let SettingsDocuments { mut config, mut models, .. } = loaded.documents;
        let edited = settings::apply_settings(&mut config, &mut models, &loaded.settings, &settings)?;
        let mut errors = Vec::new();
        let mut harness_edits = Vec::new();
        for after in &settings.harnesses {
            let Some(before) = loaded.settings.harnesses.iter().find(|b| b.harness == after.harness) else { continue };
            if before == after { continue; }
            let Ok(harness) = self.harness(&after.harness) else { continue };
            let mut report = |message| errors.push(ValidationError { location: harness.name().into(), message });
            if after.model.chars().any(|c| c.is_whitespace() || c.is_control()) {
                report(format!("model `{}` must have no spaces", after.model));
            } else if !after.effort.is_empty() && !harness.efforts().contains(&after.effort.as_str()) {
                report(format!("effort `{}` is not one of {}", after.effort, harness.efforts().join(", ")));
            } else {
                harness_edits.push((harness, before, after));
            }
        }
        if !errors.is_empty() { return Err(errors); }
        let validator = self.0.parts.validator.as_ref();
        if edited.config { config.validate(validator).await.map_err(err("config.yml"))?; }
        if edited.models { models.validate(validator).await.map_err(err("models.yml"))?; }
        if edited.config { config.save().map_err(err("config.yml"))?; }
        if edited.models { models.save().map_err(err("models.yml"))?; }
        for (harness, before, after) in harness_edits {
            let mut current = harness.read_model().map_err(err(harness.name()))?;
            if before.model != after.model { current.model = (!after.model.is_empty()).then(|| after.model.clone()); }
            if before.effort != after.effort { current.effort = (!after.effort.is_empty()).then(|| after.effort.clone()); }
            harness.write_model(&current).map_err(err(harness.name()))?;
        }
        let files = self.files().await.map_err(err("Model settings"))?;
        let documents = SettingsDocuments::read(&files).map_err(|e| vec![e])?;
        if edited.models && documents.models.text() == models.text() {
            let mut current = self.0.catalog_stamp.lock().await;
            self.0.parts.rpc.invalidate_catalog().await;
            *current = Some((documents.stamp, Ok(())));
        }
        Ok(self.load_settings(documents, Section::All).await)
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

fn method_name(method: SignInMethod) -> String {
    use SignInMethod::*;
    match method {
        Subscription => "a subscription".into(),
        ApiKey => "an API key".into(),
        ApiKeyHelper => "an API key helper".into(),
        OAuthToken => "an OAuth token".into(),
        ThirdParty => "a third-party provider".into(),
        Other(method) => method,
    }
}

fn catalog(available: &[RpcModel], config: &OmpConfig, names: &HashMap<String, String>) -> Result<Catalog> {
    let assignments = config.model_roles()?;
    let models: Vec<_> = available.iter().map(|m| ModelInfo {
        model: ModelRef::new(&m.provider, &m.id), name: m.name.clone(), provider_name: names.get(&m.provider).cloned().unwrap_or_default(),
    }).collect();
    let mut lookup = HashMap::new();
    for m in models.iter().rev() { lookup.insert(m.model.id.clone(), &m.model); }
    for m in models.iter().rev() { lookup.insert(m.model.selector(), &m.model); }
    let mut resolved: HashMap<&str, &ModelRef> = HashMap::new();
    for _depth in 0..=4 {
        resolved = assignments.iter().filter_map(|a| {
            let model = a.candidates.iter().find_map(|s| match s {
                Selector::Model { model, .. } => lookup.get(model),
                Selector::Role { role, .. } => resolved.get(role.as_str()),
            })?;
            Some((a.role.as_str(), *model))
        }).collect();
    }
    let roles = assignments.iter().filter_map(|a| resolved.get(a.role.as_str()).map(|&model| RoleAssignment { role: a.role.clone(), model: model.clone() })).collect();
    Ok(Catalog { models, roles })
}

#[cfg(test)]
mod tests;
