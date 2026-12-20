use super::Client;
use crate::kit::proc::{Piped, RpcChild};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::SessionConfig;
use omgui_util::error::fail;
use omgui_util::exec::NoWindow;
use omgui_util::text::random_hex;
use omgui_util::workload::{Owner, track_tokio};
use omgui_util_api::error::{Errc, Result};
use reqwest::Method;
use serde_json::{Map, Value as Json, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const LISTENING: &str = "opencode server listening on ";
const SUBDIRS: [&str; 5] = ["config", "data", "state", "cache", "tmp"];
const TRANSIENT: [&str; 3] = ["tmp", "cache", "state"];
pub(crate) const STARTUP_FILES: &[&str] = &["opencode.json", "opencode.jsonc", ".opencode/opencode.json", ".opencode/opencode.jsonc"];
pub(crate) const MIN_ISOLATION_VERSION: (u64, u64, u64) = (1, 19, 6);

/// A per-session `opencode serve` process with its own credentials and private state.
pub(super) struct OwnedServer {
    pub(super) client: Client,
    guard: Guard,
    mcp: Mutex<Vec<String>>,
}

struct Guard {
    child: Mutex<Option<RpcChild>>,
    root: PathBuf,
    persistent: AtomicBool,
    cleaned: AtomicBool,
}

struct ReapOnDrop(Option<RpcChild>);

impl Drop for ReapOnDrop {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            child.stop();
            reap(child);
        }
    }
}

fn reap(mut child: RpcChild) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        });
    }
}

fn remove_path(path: &Path) {
    for _ in 0..20 {
        match std::fs::remove_dir_all(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(25)),
            _ => return,
        }
    }
}

impl Guard {
    fn clean(&self) {
        if self.cleaned.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.persistent.load(Ordering::SeqCst) {
            for sub in TRANSIENT {
                remove_path(&self.root.join(sub));
            }
        } else {
            remove_path(&self.root);
        }
    }

    fn teardown(&self) {
        if let Some(mut child) = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            child.stop();
            reap(child);
        }
        self.clean();
    }

    async fn finish(&self) {
        let mut guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take().map(|mut child| {
            child.stop();
            ReapOnDrop(Some(child))
        });
        if let Some(guard) = &mut guard
            && let Some(child) = guard.0.as_mut()
        {
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            guard.0 = None;
        }
        drop(guard);
        self.clean();
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.teardown();
    }
}

fn sanitize(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

fn permission_config(config: &SessionConfig) -> Json {
    let mut policy = Map::new();
    let grant = config.delegated_access;
    match grant {
        Some(AccessLevel::ReadOnly) => {
            policy.insert("*".into(), json!("deny"));
            for key in ["read", "glob", "grep", "list", "todowrite"] {
                policy.insert(key.into(), json!("allow"));
            }
            for key in ["edit", "bash", "webfetch", "websearch", "external_directory", "task", "doom_loop", "mcp_*"] {
                policy.insert(key.into(), json!("deny"));
            }
        }
        Some(AccessLevel::Ask) | None => {
            policy.insert("*".into(), json!("deny"));
            for key in ["read", "glob", "grep", "list", "todowrite"] {
                policy.insert(key.into(), json!("allow"));
            }
            for key in ["edit", "bash", "webfetch", "websearch", "mcp_*"] {
                policy.insert(key.into(), json!("ask"));
            }
            policy.insert("external_directory".into(), json!("deny"));
            policy.insert("task".into(), json!("deny"));
        }
        Some(AccessLevel::Edits) => {
            policy.insert("*".into(), json!("deny"));
            for key in ["read", "glob", "grep", "list", "todowrite", "edit"] {
                policy.insert(key.into(), json!("allow"));
            }
            for key in ["bash", "webfetch", "websearch", "mcp_*"] {
                policy.insert(key.into(), json!("ask"));
            }
            policy.insert("external_directory".into(), json!("deny"));
            policy.insert("task".into(), json!("deny"));
        }
        Some(AccessLevel::Full) => {
            policy.insert("*".into(), json!("allow"));
            policy.insert("external_directory".into(), json!("ask"));
            for key in ["edit", "bash", "webfetch", "websearch", "mcp_*", "task"] {
                policy.insert(key.into(), json!("allow"));
            }
        }
    }
    let mcp = match grant {
        Some(AccessLevel::ReadOnly) => "deny",
        Some(AccessLevel::Full) => "allow",
        Some(AccessLevel::Ask) | Some(AccessLevel::Edits) | None => "ask",
    };
    for server in &config.mcp_servers {
        policy.insert(format!("{}_*", sanitize(&server.name)), json!(mcp));
    }
    json!({ "permission": policy })
}

fn root_path(config: &SessionConfig) -> Result<PathBuf> {
    let base = match config.private_dir.as_deref() {
        Some(dir) if dir.is_absolute() => dir.to_path_buf(),
        Some(_) => return fail(Errc::InvalidArgument, "Owned OpenCode sessions require an absolute private directory"),
        None if config.delegated_access.is_some() => return fail(Errc::InvalidArgument, "Delegated launch requires a private directory"),
        None => omgui_util::fs::data_dir("omgui")
            .ok_or_else(|| omgui_util::error::err(Errc::InvalidArgument, "OpenCode needs a data directory for session state"))?
            .join("opencode-sessions").join(sanitize(&config.session_id)),
    };
    Ok(base.join("opencode"))
}

fn private_root(config: &SessionConfig) -> Result<PathBuf> {
    let root = root_path(config)?;
    let base = root.parent().expect("root path has a parent").to_path_buf();
    let mut builder = crate::platform::private_dir();
    builder.recursive(true).create(&base)?; // Windows `PrivateDir::create` verifies owner, DACL and ancestry.
    #[cfg(not(windows))]
    if !std::fs::symlink_metadata(&base)?.is_dir() {
        return fail(Errc::InvalidArgument, "Unsafe private directory");
    }
    builder.recursive(true).create(&root)?;
    for sub in SUBDIRS {
        builder.recursive(true).create(&root.join(sub))?;
    }
    Ok(root)
}

fn valid_url(url: &str) -> bool {
    url.strip_prefix("http://127.0.0.1:").is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

/// Give a child OpenCode process private state folders and the permission config for its delegated access.
pub(crate) fn configure_isolated(cmd: &mut tokio::process::Command, config: &SessionConfig) -> Result<PathBuf> {
    let root = private_root(config)?;
    let (config_dir, data, state, cache, tmp) = (root.join("config"), root.join("data"), root.join("state"), root.join("cache"), root.join("tmp"));
    crate::target::base_environment(cmd);
    cmd.env("OPENCODE_CONFIG_DIR", &config_dir)
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_CACHE_HOME", &cache)
        .env("TMPDIR", &tmp).env("TMP", &tmp).env("TEMP", &tmp)
        .env("OPENCODE_PURE", "1")
        .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "true")
        .env("OPENCODE_CONFIG_CONTENT", permission_config(config).to_string());
    Ok(root)
}

fn leaks(line: &[u8], secret: &str) -> bool {
    let text = String::from_utf8_lossy(line).to_ascii_lowercase();
    ["password", "authorization", "basic ", "bearer ", "opencode:"].iter().any(|needle| text.contains(needle))
        || (!secret.is_empty() && text.contains(&secret.to_ascii_lowercase()))
}

/// Refuse a directory whose workspace or ancestor has OpenCode startup files. Shared with the ACP/OpenCode route.
pub(crate) fn refuse_startup_files(cwd: &Path) -> Result<()> {
    crate::launch_review::visit(cwd, STARTUP_FILES, |_, _, _| fail(
        Errc::Unsupported,
        "launch_review_required: this folder has OpenCode startup files; start a new delegation to review them",
    ))
}

pub(super) async fn launch(config: &SessionConfig, executable: &Path) -> Result<OwnedServer> {
    refuse_startup_files(&config.cwd)?;
    let password = random_hex(32);
    let mut cmd = tokio::process::Command::new(omgui_util::exec::resolve(executable));
    cmd.no_window();
    cmd.current_dir(&config.cwd);
    let root = root_path(config)?;
    let existed = root.exists();
    let guard = Guard { child: Mutex::new(None), root, persistent: AtomicBool::new(existed), cleaned: AtomicBool::new(false) };
    configure_isolated(&mut cmd, config)?;
    cmd.env("OPENCODE_SERVER_USERNAME", "opencode")
        .env("OPENCODE_SERVER_PASSWORD", &password)
        .args(["serve", "--port", "0", "--hostname", "127.0.0.1"])
        .stdin(Stdio::null());
    let tracked = track_tokio(cmd, Owner::Session(config.session_id.clone()))
        .map_err(|_| omgui_util::error::err(Errc::Io, "could not start OpenCode"))?;
    let secret = password.clone();
    let Piped { child, stdin, mut stdout, stderr: _ } = crate::platform::process::spawn_filtered(tracked, move |line| !leaks(line, &secret))
        .map_err(|_| omgui_util::error::err(Errc::Io, "could not start OpenCode"))?;
    drop(stdin);
    *guard.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(child);
    let base = match tokio::time::timeout(START_TIMEOUT, async {
        let mut lines = BufReader::new(&mut stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(url) = line.strip_prefix(LISTENING) {
                return Some(url.trim().to_owned());
            }
        }
        None
    }).await {
        Ok(Some(url)) if valid_url(&url) => url,
        other => {
            let reason = match other {
                Ok(Some(_)) => "OpenCode printed an unexpected server address",
                Ok(None) => "OpenCode exited before it was listening",
                Err(_) => "OpenCode did not start listening in time",
            };
            return fail(Errc::Io, reason);
        }
    };
    let unauthenticated = reqwest::Client::new()
        .get(format!("{base}/global/health"))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map(|response| response.status());
    if !matches!(unauthenticated, Ok(reqwest::StatusCode::UNAUTHORIZED)) {
        return fail(Errc::Protocol, "the owned OpenCode server did not require authentication");
    }
    guard.persistent.store(true, Ordering::SeqCst);
    let client = Client::with_password(&base, &config.cwd.to_string_lossy(), &password);
    Ok(OwnedServer { client, guard, mcp: Mutex::new(Vec::new()) })
}

impl OwnedServer {
    pub(super) fn set_mcp(&self, names: Vec<String>) {
        *self.mcp.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = names;
    }

    async fn revoke(&self) {
        let names = self.mcp.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        for name in names {
            let _ = tokio::time::timeout(Duration::from_secs(2), self.client.endpoint(Method::DELETE, &format!("/mcp/{name}"), None)).await;
        }
    }

    pub(super) async fn shutdown(&self) {
        struct Cancel<'a>(&'a Guard, bool);
        impl Drop for Cancel<'_> {
            fn drop(&mut self) {
                if self.1 {
                    self.0.teardown();
                }
            }
        }
        let mut cancel = Cancel(&self.guard, true);
        self.revoke().await;
        self.guard.finish().await;
        cancel.1 = false;
    }

    pub(super) fn kill_now(&self) {
        self.guard.teardown();
    }
}
