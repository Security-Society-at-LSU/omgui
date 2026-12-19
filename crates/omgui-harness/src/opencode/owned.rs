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
use serde_json::{Value as Json, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const LISTENING: &str = "opencode server listening on ";
const SUBDIRS: [&str; 5] = ["config", "data", "state", "cache", "tmp"];
const BASE_ENV: [&str; 20] = [
    "HOME", "USER", "PATH", "LANG", "TERM", "XDG_RUNTIME_DIR", "SystemRoot", "SystemDrive", "windir",
    "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PATHEXT", "COMSPEC", "HOMEDRIVE", "HOMEPATH", "SHELL",
    "TMP", "TEMP", "TMPDIR",
];

/// A per-session `opencode serve` process with its own credentials and private state.
pub(super) struct OwnedServer {
    pub(super) client: Client,
    child: Mutex<Option<RpcChild>>,
    root: PathBuf,
    mcp: Mutex<Vec<String>>,
    stopped: AtomicBool,
}

fn permission_config(access: Option<AccessLevel>) -> Json {
    let permission = match access {
        Some(AccessLevel::ReadOnly) => json!({"edit": "deny", "bash": "deny", "webfetch": "deny", "external_directory": "deny"}),
        Some(AccessLevel::Ask) => json!({"edit": "ask", "bash": "ask", "webfetch": "ask", "external_directory": "ask"}),
        Some(AccessLevel::Edits) => json!({"edit": "allow", "bash": "ask", "webfetch": "ask", "external_directory": "deny"}),
        Some(AccessLevel::Full) => json!({"edit": "allow", "bash": "allow", "webfetch": "allow", "external_directory": "ask"}),
        None => json!({}),
    };
    json!({ "permission": permission })
}

fn private_root(config: &SessionConfig) -> Result<PathBuf> {
    let root = match config.delegated_access {
        Some(_) => {
            let dir = config.private_dir.as_deref().filter(|dir| dir.is_absolute())
                .ok_or_else(|| omgui_util::error::err(Errc::InvalidArgument, "Delegated launch requires a private directory"))?;
            dir.join("opencode")
        }
        None => std::env::temp_dir().join(format!("omgui-opencode-{}", random_hex(8))),
    };
    for sub in SUBDIRS {
        std::fs::create_dir_all(root.join(sub))?;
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
    cmd.env_clear();
    for key in BASE_ENV {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    for (key, value) in &config.env {
        cmd.env(key, value);
    }
    cmd.env("OPENCODE_CONFIG_DIR", &config_dir)
        .env("XDG_CONFIG_HOME", &config_dir)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_CACHE_HOME", &cache)
        .env("TMPDIR", &tmp).env("TMP", &tmp).env("TEMP", &tmp)
        .env("OPENCODE_PURE", "1")
        .env("OPENCODE_DISABLE_PROJECT_CONFIG", "1")
        .env("OPENCODE_DISABLE_AUTOUPDATE", "true")
        .env("OPENCODE_CONFIG_CONTENT", permission_config(config.delegated_access).to_string());
    Ok(root)
}

pub(super) async fn launch(config: &SessionConfig, executable: &Path) -> Result<OwnedServer> {
    let password = random_hex(32);
    let mut cmd = tokio::process::Command::new(omgui_util::exec::resolve(executable));
    cmd.no_window();
    cmd.current_dir(&config.cwd);
    let root = configure_isolated(&mut cmd, config)?;
    cmd.env("OPENCODE_SERVER_USERNAME", "opencode")
        .env("OPENCODE_SERVER_PASSWORD", &password)
        .args(["serve", "--port", "0", "--hostname", "127.0.0.1"])
        .stdin(Stdio::null());
    let tracked = track_tokio(cmd, Owner::Session(config.session_id.clone()))
        .map_err(|error| omgui_util::error::err(Errc::Io, format!("could not start OpenCode: {error}")))?;
    let Piped { mut child, stdin, mut stdout, stderr } = crate::platform::process::spawn_filtered(tracked, |_| true)
        .map_err(|error| omgui_util::error::err(Errc::Io, format!("could not start OpenCode: {error}")))?;
    drop(stdin);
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
            child.stop();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            let _ = std::fs::remove_dir_all(&root);
            let reason = match other {
                Ok(Some(url)) => format!("OpenCode printed an unexpected server address `{url}`"),
                Ok(None) => "OpenCode exited before it was listening".to_owned(),
                Err(_) => "OpenCode did not start listening in time".to_owned(),
            };
            let tail = stderr.joined();
            let tail = if tail.trim().is_empty() { String::new() } else { format!(": {tail}") };
            return fail(Errc::Io, format!("{reason}{tail}"));
        }
    };
    let client = Client::with_password(&base, &config.cwd.to_string_lossy(), &password);
    Ok(OwnedServer {
        client,
        child: Mutex::new(Some(child)),
        root,
        mcp: Mutex::new(Vec::new()),
        stopped: AtomicBool::new(false),
    })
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
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        self.revoke().await;
        let child = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(mut child) = child {
            child.stop();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        }
        self.remove_state();
    }

    pub(super) fn kill_now(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(mut child) = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
            child.stop();
        }
        self.remove_state();
    }

    fn remove_state(&self) {
        for _ in 0..10 {
            match std::fs::remove_dir_all(&self.root) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(50)),
                _ => return,
            }
        }
    }
}
