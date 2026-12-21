use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_models::service::Backend;
use crate::Executables;
use omgui_account_api::{LoginUpdate, UrlOpener};
use omgui_models::login::{Auth, Credential, ProviderEntry, ProviderKey, Removal};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result as UtilResult, fail};
use omgui_id::random_hex;
use omgui_util_api::text::is_http_url;
use serde::Serialize;
use tokio::sync::{Mutex as AsyncMutex, watch};

use omgui_napi::{Lease, blocking, operation_error};

const MAX_WAIT_MS: u32 = 30_000;
const MAX_FINISHED_SESSIONS: usize = 16;
const MAX_INPUT_BYTES: usize = 16_384;
const MAX_URL_BYTES: usize = 8_192;

static WORKSPACES: LazyLock<Mutex<HashMap<PathBuf, Arc<WorkspaceAccounts>>>> =
    LazyLock::new(Mutex::default);

struct CachedBackend {
    executables: Executables,
    backend: Backend,
}

struct SignOutChoices {
    backend: Backend,
    entry: ProviderEntry,
    issued: Vec<(String, Credential)>,
}

#[derive(Default)]
struct WorkspaceAccounts {
    backend: AsyncMutex<Option<CachedBackend>>,
    providers: Mutex<Vec<ProviderEntry>>,
    logins: Mutex<HashMap<String, Arc<LoginSession>>>,
    tickets: Mutex<HashMap<ProviderKey, SignOutChoices>>,
}

struct LoginSession {
    key: ProviderKey,
    backend: Backend,
    tx: watch::Sender<LoginState>,
    created_order: u64,
}

struct HostUrlOpener;

impl UrlOpener for HostUrlOpener {
    fn open_url(&self, url: &str) -> UtilResult<()> {
        if sanitized_http_url(url).is_none() {
            return fail(Errc::InvalidArgument, "Refusing to open a non-web URL");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum LoginPhase {
    #[default]
    Starting,
    Browser,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginPrompt {
    message: String,
    placeholder: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginState {
    session_id: String,
    seq: u32,
    phase: LoginPhase,
    url: Option<String>,
    copy_url: Option<String>,
    url_seq: Option<u32>,
    auto_open: bool,
    instructions: Option<String>,
    progress: Option<String>,
    prompt: Option<LoginPrompt>,
    account: Option<String>,
    error: Option<String>,
}

impl LoginState {
    fn new(session_id: String, auto_open: bool) -> Self {
        Self { session_id, seq: 1, auto_open, ..Self::default() }
    }

    fn is_running(&self) -> bool {
        matches!(self.phase, LoginPhase::Starting | LoginPhase::Browser)
    }

    fn is_terminal(&self) -> bool {
        !self.is_running()
    }

    fn apply(&mut self, update: LoginUpdate) -> bool {
        if self.is_terminal() {
            return false;
        }
        let seq = self.seq.saturating_add(1);
        match update {
            LoginUpdate::Url { url, launch_url, instructions } => {
                self.phase = LoginPhase::Browser;
                self.url = sanitized_http_url(&url);
                self.copy_url = launch_url.as_deref().and_then(sanitized_http_url).or_else(|| self.url.clone());
                self.url_seq = self.url.as_ref().map(|_| seq);
                self.instructions = instructions;
                self.progress = None;
                self.prompt = None;
            }
            LoginUpdate::Progress(message) => self.progress = Some(message),
            LoginUpdate::Prompt { message, placeholder } => {
                if self.phase != LoginPhase::Browser {
                    return false;
                }
                self.prompt = Some(LoginPrompt { message, placeholder });
            }
            LoginUpdate::Succeeded { account } => {
                self.phase = LoginPhase::Succeeded;
                self.account = account;
            }
            LoginUpdate::Failed(message) => {
                self.phase = LoginPhase::Failed;
                self.error = Some(message);
            }
            LoginUpdate::Cancelled => self.phase = LoginPhase::Cancelled,
        }
        if self.is_terminal() {
            self.prompt = None;
        }
        self.seq = seq;
        true
    }

    fn submit_input(&mut self) -> bool {
        if self.phase != LoginPhase::Browser || self.prompt.is_none() {
            return false;
        }
        self.seq = self.seq.saturating_add(1);
        self.prompt = None;
        true
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SignOutResult {
    remaining_source: Option<String>,
}

fn sanitized_http_url(raw: &str) -> Option<String> {
    (raw.len() <= MAX_URL_BYTES && is_http_url(raw) && !raw.chars().any(char::is_control))
        .then(|| raw.to_owned())
}

fn export_credentials(issued: &[(String, Credential)]) -> Result<String> {
    #[derive(Serialize)]
    struct Choice<'a> {
        ticket: &'a str,
        label: &'a str,
        detail: &'a str,
        active: bool,
    }
    let choices: Vec<_> = issued.iter().map(|(ticket, credential)| Choice {
        ticket,
        label: &credential.label,
        detail: &credential.detail,
        active: credential.active,
    }).collect();
    serde_json::to_string(&choices).map_err(|e| operation_error("Serialize credentials", e))
}

fn validate_key_part(kind: &str, value: &str) -> Result<()> {
    if !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, format!("Invalid {kind} identifier")))
    }
}

fn validate_session_id(kind: &str, value: &str) -> Result<()> {
    if value.len() == 32
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, format!("Invalid {kind}")))
    }
}

fn validate_login_input(text: &str) -> Result<()> {
    if !text.trim().is_empty() && text.len() <= MAX_INPUT_BYTES && !text.contains('\0') {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, "Invalid login input"))
    }
}

fn workspace_accounts(data_dir: &Path) -> Arc<WorkspaceAccounts> {
    WORKSPACES
        .locked()
        .entry(data_dir.to_path_buf())
        .or_default()
        .clone()
}

pub(super) fn build_backend(config: &Executables) -> Backend {
    Backend::new((crate::factory().parts)(config, Arc::new(HostUrlOpener)))
}

async fn workspace_backend(workspace: &WorkspaceAccounts, data_dir: &Path) -> Result<Backend> {
    let dir = data_dir.to_owned();
    let config = blocking(move || (crate::factory().executables)(&dir)).await?;
    let mut cached = workspace.backend.lock().await;
    if let Some(current) = cached.as_ref()
        && current.executables == config
    {
        return Ok(current.backend.clone());
    }
    let backend = build_backend(&config);
    *workspace.providers.locked() = Vec::new();
    *cached = Some(CachedBackend {
        executables: config,
        backend: backend.clone(),
    });
    Ok(backend)
}

pub async fn models_backend(lease: &Lease) -> Result<Backend> {
    workspace_backend(&workspace_accounts(lease.data_dir()), lease.data_dir()).await
}

async fn accounts_backend(data_dir: String) -> Result<(Arc<WorkspaceAccounts>, Backend)> {
    let lease = Lease::acquire(data_dir).await?;
    let data = lease.data_dir().to_owned();
    let workspace = workspace_accounts(&data);
    drop(lease);
    let backend = workspace_backend(&workspace, &data).await?;
    Ok((workspace, backend))
}

async fn provider_entry(
    workspace: &WorkspaceAccounts,
    backend: &Backend,
    key: &ProviderKey,
) -> Option<ProviderEntry> {
    let find = |entries: &[ProviderEntry]| entries.iter().find(|entry| &entry.key == key).cloned();
    if let Some(entry) = find(&workspace.providers.locked()) {
        return Some(entry);
    }
    let refreshed = backend.providers().await;
    let found = find(&refreshed);
    *workspace.providers.locked() = refreshed;
    found
}

async fn login_session(data_dir: String, session_id: &str) -> Result<Option<Arc<LoginSession>>> {
    let lease = Lease::acquire(data_dir).await?;
    let workspace = workspace_accounts(lease.data_dir());
    drop(lease);
    Ok(workspace.logins.locked().get(session_id).cloned())
}

fn next_order() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[napi]
pub(crate) async fn accounts_list(data_dir: String) -> Result<String> {
    let (workspace, backend) = accounts_backend(data_dir).await?;
    let entries = backend.providers().await;
    let encoded = serde_json::to_string(&entries).map_err(|e| operation_error("Serialize account providers", e))?;
    *workspace.providers.locked() = entries;
    Ok(encoded)
}

#[napi]
pub(crate) async fn accounts_login(
    data_dir: String,
    harness: String,
    provider: String,
) -> Result<String> {
    validate_key_part("harness", &harness)?;
    validate_key_part("provider", &provider)?;
    let (workspace, backend) = accounts_backend(data_dir).await?;
    let key = ProviderKey::new(&harness, &provider);
    let entry = provider_entry(&workspace, &backend, &key).await;
    if !entry.is_some_and(|entry| matches!(entry.auth, Auth::Login { .. })) {
        return Err(Error::from_reason("This provider does not support sign in."));
    }

    let session_id = random_hex(16);
    let initial = LoginState::new(session_id.clone(), harness == "omp");
    let (tx, _) = watch::channel(initial.clone());
    let session = Arc::new(LoginSession {
        key: key.clone(),
        backend: backend.clone(),
        tx,
        created_order: next_order(),
    });

    {
        let mut logins = workspace.logins.locked();
        if logins
            .values()
            .any(|existing| existing.key == key && existing.tx.borrow().is_running())
        {
            return Err(Error::from_reason(
                "A sign in is already running for this provider.",
            ));
        }
        let mut finished: Vec<(String, u64)> = logins
            .iter()
            .filter(|(_, s)| {
                s.key == key || s.tx.borrow().is_terminal()
            })
            .map(|(id, s)| (id.clone(), s.created_order))
            .collect();
        finished.sort_by_key(|(_, order)| *order);
        let remove_count = finished.len().saturating_sub(MAX_FINISHED_SESSIONS);
        for (id, _) in finished.into_iter().take(remove_count) {
            logins.remove(&id);
        }
        logins.retain(|_, s| !(s.key == key && s.tx.borrow().is_terminal()));
        logins.insert(session_id, session.clone());
    }

    let mut updates = backend.login(key.clone());
    tokio::spawn(async move {
        while let Some(update) = updates.recv().await {
            if let LoginUpdate::Succeeded { account } = &update {
                let mut providers = workspace.providers.locked();
                if let Some(entry) = providers
                    .iter_mut()
                    .find(|e| e.key == key && matches!(e.auth, Auth::Login { .. }))
                {
                    entry.auth = Auth::Login {
                        signed_in: true,
                        account: account.clone(),
                    };
                }
            }
            session.tx.send_if_modified(|state| state.apply(update));
            if session.tx.borrow().is_terminal() {
                return;
            }
        }
        session.tx.send_if_modified(|state| state.apply(LoginUpdate::Failed("Sign in ended unexpectedly".into())));
    });

    serde_json::to_string(&initial).map_err(|e| operation_error("Serialize login state", e))
}

#[napi]
pub(crate) async fn accounts_login_updates(
    data_dir: String,
    session_id: String,
    known_seq: Option<u32>,
    wait_ms: Option<u32>,
) -> Result<Option<String>> {
    validate_session_id("login session id", &session_id)?;
    let Some(session) = login_session(data_dir, &session_id).await? else {
        return Ok(None);
    };
    let mut rx = session.tx.subscribe();
    let ready = |state: &LoginState| {
        known_seq.is_none_or(|seq| state.seq > seq) || state.is_terminal()
    };
    let current_ready = ready(&rx.borrow_and_update());
    let wait = Duration::from_millis(u64::from(wait_ms.unwrap_or(0).min(MAX_WAIT_MS)));
    if !current_ready && !wait.is_zero() {
        let _ = tokio::time::timeout(wait, rx.wait_for(ready)).await;
    }
    let snapshot = rx.borrow().clone();
    serde_json::to_string(&snapshot)
        .map(Some)
        .map_err(|e| operation_error("Serialize login state", e))
}

#[napi]
pub(crate) async fn accounts_login_input(
    data_dir: String,
    session_id: String,
    text: String,
) -> Result<()> {
    validate_session_id("login session id", &session_id)?;
    validate_login_input(&text)?;
    let session = login_session(data_dir, &session_id).await?
        .ok_or_else(|| Error::from_reason("Sign in session is no longer active."))?;
    if !session.tx.send_if_modified(LoginState::submit_input) {
        return Err(Error::from_reason("No login prompt is waiting for input."));
    }
    session.backend.submit_input(&session.key, text);
    Ok(())
}

#[napi]
pub(crate) async fn accounts_login_cancel(data_dir: String, session_id: String) -> Result<()> {
    validate_session_id("login session id", &session_id)?;
    let Some(session) = login_session(data_dir, &session_id).await? else {
        return Ok(());
    };
    if session.tx.send_if_modified(|state| state.apply(LoginUpdate::Cancelled)) {
        session.backend.cancel(&session.key);
    }
    Ok(())
}

#[napi]
pub(crate) async fn accounts_credentials(
    data_dir: String,
    harness: String,
    provider: String,
) -> Result<String> {
    validate_key_part("harness", &harness)?;
    validate_key_part("provider", &provider)?;
    let (workspace, backend) = accounts_backend(data_dir).await?;
    let key = ProviderKey::new(&harness, &provider);
    let entry = provider_entry(&workspace, &backend, &key).await
        .filter(|entry| entry.removal != Removal::Unsupported && matches!(entry.auth, Auth::Login { signed_in: true, .. }))
        .ok_or_else(|| Error::from_reason("This provider has no removable sign in."))?;
    let credentials = backend
        .credentials(&entry)
        .await
        .map_err(|e| operation_error("Read stored sign ins", e))?;
    let issued: Vec<_> = credentials.into_iter().map(|credential| (random_hex(16), credential)).collect();
    let exported = export_credentials(&issued);
    let mut tickets = workspace.tickets.locked();
    if issued.is_empty() {
        tickets.remove(&key);
    } else {
        tickets.insert(key, SignOutChoices { backend, entry, issued });
    }
    exported
}

#[napi]
pub(crate) async fn accounts_sign_out(
    data_dir: String,
    harness: String,
    provider: String,
    ticket: String,
) -> Result<String> {
    validate_key_part("harness", &harness)?;
    validate_key_part("provider", &provider)?;
    validate_session_id("sign-out ticket", &ticket)?;
    let lease = Lease::acquire(data_dir).await?;
    let workspace = workspace_accounts(lease.data_dir());
    drop(lease);

    let key = ProviderKey::new(&harness, &provider);
    // Any attempt consumes all choices for this provider, including an expired ticket.
    let expired = || Error::from_reason("The stored sign in confirmation expired. Check the account again.");
    let SignOutChoices { backend, entry, issued } = workspace.tickets.locked().remove(&key).ok_or_else(expired)?;
    let (_, credential) = issued.into_iter().rev().find(|(token, _)| token == &ticket).ok_or_else(expired)?;

    let remaining_source = backend
        .sign_out(&entry, &credential)
        .await
        .map_err(|e| operation_error("Sign out", e))?;
    serde_json::to_string(&SignOutResult { remaining_source })
        .map_err(|e| operation_error("Serialize sign-out result", e))
}

#[cfg(any(test, feature = "testing"))]
pub async fn with_model_files(run: impl AsyncFnOnce(&str)) {
    use omgui_settings_api::OmpFiles;

    omgui_napi::test_host::with_workspace(async |dir| {
        let root = Path::new(dir);
        let mut config = Executables::new();
        config.insert("omp".into(), root.join("uninstalled-omp"));
        let mut parts = (crate::factory().parts)(&config, Arc::new(HostUrlOpener));
        parts.files = omgui_models::service::FilesSource::Fixed(OmpFiles::new(root));
        parts.harnesses.clear();
        let backend = Backend::new(parts);
        *workspace_accounts(root).backend.lock().await = Some(CachedBackend {
            executables: (crate::factory().executables)(root).unwrap(),
            backend,
        });
        run(dir).await;
        WORKSPACES.locked().remove(root);
    }).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_napi::test_host::response;

    #[tokio::test]
    async fn stale_provider_fails_login_and_cannot_be_used_for_sign_out() {
        with_model_files(async |dir| {
            let harness = "removed";
            let provider = "example";
            workspace_accounts(Path::new(dir)).providers.locked().push(ProviderEntry {
                key: ProviderKey::new(harness, provider),
                name: "Example".into(),
                harness_name: "Removed".into(),
                removal: Removal::Listed,
                auth: Auth::Login { signed_in: false, account: None },
            });
            let initial = response(accounts_login(dir.into(), harness.into(), provider.into()).await);
            let id = initial["sessionId"].as_str().unwrap();
            let seq = initial["seq"].as_u64().unwrap() as u32;
            let update = accounts_login_updates(dir.into(), id.into(), Some(seq), Some(2000)).await.unwrap().unwrap();
            let failed: serde_json::Value = serde_json::from_str(&update).unwrap();
            assert_eq!(failed["phase"], "failed");
            assert!(failed["error"].as_str().unwrap().contains("unknown harness"));
            assert!(failed["seq"].as_u64().unwrap() > u64::from(seq));
            assert_eq!(accounts_login_input(dir.into(), id.into(), "late".into()).await.unwrap_err().reason,
                "No login prompt is waiting for input.");
            accounts_login_cancel(dir.into(), id.into()).await.unwrap();
            let after = accounts_login_updates(dir.into(), id.into(), None, None).await.unwrap();
            assert_eq!(after, Some(update));

            let error = accounts_credentials(dir.into(), harness.into(), provider.into()).await.unwrap_err();
            assert!(error.reason.contains("no removable sign in"));
            let error = accounts_sign_out(dir.into(), harness.into(), provider.into(), id.into()).await.unwrap_err();
            assert!(error.reason.contains("confirmation expired"));

            std::fs::write(Path::new(dir).join("config.toml"), "[").unwrap();
            assert!(accounts_list(dir.into()).await.unwrap_err().reason.starts_with("Load account settings:"));
        }).await;
    }

    #[test]
    fn maps_provider_entries_without_exposing_raw_tokens_or_unsupported_removal() {
        use serde_json::json;
        let exported = |removal, auth| serde_json::to_value(ProviderEntry {
            key: ProviderKey::new("omp", "anthropic"),
            name: "Anthropic".into(),
            harness_name: "omp".into(),
            removal,
            auth,
        }).unwrap();
        let login = exported(Removal::Listed, Auth::Login {
            signed_in: true,
            account: Some("a•••@e•••.org".into()),
        });
        assert_eq!(login, json!({
            "key": { "harness": "omp", "provider": "anthropic" },
            "name": "Anthropic", "harnessName": "omp", "removal": "listed",
            "auth": { "kind": "login", "signedIn": true, "account": "a•••@e•••.org" }
        }));

        let api_key = exported(Removal::Unsupported, Auth::ApiKey {
            configured_via: Some("OPENAI_API_KEY".into()),
            instructions: "Configured through OPENAI_API_KEY.".into(),
        });
        assert_eq!(api_key["removal"], "unsupported");
        assert_eq!(api_key["auth"], json!({
            "kind": "apiKey", "configuredVia": "OPENAI_API_KEY", "instructions": "Configured through OPENAI_API_KEY."
        }));

        let unavailable = exported(Removal::Unsupported, Auth::Unavailable { reason: "codex not found".into() });
        assert_eq!(unavailable["auth"], json!({ "kind": "unavailable", "reason": "codex not found" }));
        let command = Removal::Command(omgui_account_api::SignInMethod::Other("private".into()));
        assert_eq!(exported(command, Auth::Login { signed_in: true, account: None })["removal"], "command");
    }

    #[test]
    fn login_state_transitions_match_signin_lifecycle_and_reject_unsafe_urls() {
        let mut state = LoginState::new("0123456789abcdef0123456789abcdef".into(), true);
        assert_eq!(state.phase, LoginPhase::Starting);
        assert!(state.is_running());

        assert!(!state.apply(LoginUpdate::Prompt {
            message: "Early".into(),
            placeholder: None,
        }));

        assert!(state.apply(LoginUpdate::Url {
            url: "https://auth.example/login".into(),
            launch_url: Some("http://localhost:9999/callback".into()),
            instructions: Some("Finish in browser".into()),
        }));
        assert_eq!(state.phase, LoginPhase::Browser);
        assert_eq!(state.url.as_deref(), Some("https://auth.example/login"));
        assert_eq!(
            state.copy_url.as_deref(),
            Some("http://localhost:9999/callback")
        );
        let url_seq = state.url_seq;
        assert_eq!(url_seq, Some(2));

        assert!(state.apply(LoginUpdate::Progress("Waiting...".into())));
        assert_eq!(state.url_seq, url_seq);

        assert!(state.apply(LoginUpdate::Prompt {
            message: "Paste code".into(),
            placeholder: Some("code".into()),
        }));
        assert_eq!(
            state.prompt,
            Some(LoginPrompt {
                message: "Paste code".into(),
                placeholder: Some("code".into()),
            })
        );
        assert!(state.submit_input());
        assert_eq!(state.prompt, None);

        assert!(state.apply(LoginUpdate::Url {
            url: "javascript:alert(1)".into(),
            launch_url: Some("file:///etc/passwd".into()),
            instructions: None,
        }));
        assert_eq!(state.url, None);
        assert_eq!(state.copy_url, None);
        assert_eq!(state.url_seq, None);

        assert!(state.apply(LoginUpdate::Cancelled));
        let seq = state.seq;
        assert!(!state.apply(LoginUpdate::Cancelled));
        assert_eq!(state.seq, seq);
        assert_eq!(state.phase, LoginPhase::Cancelled);
        assert!(!state.is_running());
        assert!(!state.apply(LoginUpdate::Succeeded {
            account: Some("alice".into()),
        }));
        assert_eq!(state.phase, LoginPhase::Cancelled);
    }

    #[test]
    fn credentials_export_replaces_numeric_ids_with_opaque_tickets() {
        let ticket = "00000000000000000000000000000001";
        let issued = [(ticket.to_owned(), Credential {
            id: Some(42),
            label: "Personal".into(),
            detail: "OAuth".into(),
            active: true,
        })];
        let json = export_credentials(&issued).unwrap();
        let exported: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(exported, serde_json::json!([{
            "ticket": ticket, "label": "Personal", "detail": "OAuth", "active": true
        }]));
        assert_eq!(issued[0].1.id, Some(42));
        assert!(!json.contains("42"));
    }

    #[tokio::test]
    async fn sign_out_consumes_only_the_requested_providers_choices_even_on_failure() {
        with_model_files(async |dir| {
            let (workspace, backend) = accounts_backend(dir.into()).await.unwrap();
            let key = ProviderKey::new("removed", "example");
            let entry = ProviderEntry {
                key: key.clone(),
                name: "Example".into(),
                harness_name: "Removed".into(),
                removal: Removal::Command(omgui_account_api::SignInMethod::Subscription),
                auth: Auth::Login { signed_in: true, account: None },
            };
            let issued = ["a", "b"].map(|digit| (digit.repeat(32), Credential {
                id: None, label: "Primary".into(), detail: "OAuth".into(), active: true,
            })).into();
            workspace.tickets.locked().insert(key, SignOutChoices { backend, entry, issued });
            let attempt = |provider: &str, digit: &str| accounts_sign_out(
                dir.into(), "removed".into(), provider.into(), digit.repeat(32),
            );
            assert!(attempt("other", "a").await.unwrap_err().reason.contains("confirmation expired"));
            assert!(attempt("example", "a").await.unwrap_err().reason.contains("unknown harness"));
            assert!(attempt("example", "b").await.unwrap_err().reason.contains("confirmation expired"));
        }).await;
    }

    #[test]
    fn validators_reject_path_traversal_and_control_characters() {
        assert!(validate_key_part("provider", "llama.cpp").is_ok());
        assert!(validate_key_part("provider", "openai-codex").is_ok());
        assert!(validate_key_part("provider", "../secret").is_err());
        assert!(validate_key_part("provider", ".hidden").is_err());
        assert!(validate_key_part("harness", "a/b").is_err());
        assert!(validate_session_id("id", &"a".repeat(32)).is_ok());
        assert!(validate_session_id("id", "bad").is_err());
        assert!(validate_login_input("code").is_ok());
        assert!(validate_login_input("   ").is_err());
        assert!(validate_login_input("a\0b").is_err());
    }
}
