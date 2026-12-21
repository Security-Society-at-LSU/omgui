use super::Client;
use omgui_base_api::delegation::AccessLevel;
use omgui_exec::paths::data_dir;
use omgui_exec::program::resolve;
use omgui_harness_runtime::SessionConfig;
use omgui_harness_runtime::platform::{base_environment, private_dir, verify_private_dir};
use omgui_rpc::proc::{Piped, RpcChild, spawn_piped_filtered};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Result, err, fail};
use omgui_workload::process::NoWindow;
use omgui_workload::{Owner, track_tokio};
use omgui_id::random_hex;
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
pub const MIN_ISOLATION_VERSION: (u64, u64, u64) = (1, 19, 6);

pub(super) struct OwnedServer {
    pub(super) mcp: Vec<String>,
    child: Mutex<Option<RpcChild>>,
    root: PathBuf,
    persistent: bool,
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

impl OwnedServer {
    fn clean(&self) {
        if self.cleaned.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.persistent {
            for sub in TRANSIENT {
                remove_path(&self.root.join(sub));
            }
        } else {
            remove_path(&self.root);
        }
    }

    fn teardown(&self) {
        if let Some(mut child) = self.child.locked().take() {
            child.stop();
            reap(child);
        }
        self.clean();
    }

    pub(super) async fn shutdown(&self, client: &Client) {
        struct Stop<'a>(&'a OwnedServer);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.teardown();
            }
        }
        // Also stop on cancellation while revoking registrations or waiting for exit.
        let _stop = Stop(self);
        for name in &self.mcp {
            let _ = tokio::time::timeout(Duration::from_secs(2), client.endpoint(Method::DELETE, &format!("/mcp/{name}"), None)).await;
        }
        let mut pending = ReapOnDrop(self.child.locked().take());
        if let Some(child) = &mut pending.0 {
            child.stop();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            pending.0 = None;
        }
    }
}

impl Drop for OwnedServer {
    fn drop(&mut self) {
        self.teardown();
    }
}

fn sanitize(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect()
}

fn permission_config(config: &SessionConfig) -> Json {
    let mut policy = Map::new();
    // Keep the wildcard first and named MCP rules last.
    let mut set = |rule: &str, keys: &[&str]| {
        for &key in keys {
            policy.insert(key.into(), json!(rule));
        }
    };
    let mcp = match config.delegated_access {
        Some(AccessLevel::Full) => {
            set("allow", &["*"]);
            set("ask", &["external_directory"]);
            set("allow", &["edit", "write", "bash", "webfetch", "websearch", "mcp_*", "task"]);
            "allow"
        }
        Some(AccessLevel::ReadOnly) => {
            set("deny", &["*"]);
            set("allow", &["read", "glob", "grep", "list", "todowrite"]);
            set("deny", &["edit", "write", "bash", "webfetch", "websearch", "external_directory", "task", "doom_loop", "mcp_*"]);
            "deny"
        }
        Some(AccessLevel::Ask | AccessLevel::Edits) | None => {
            set("deny", &["*"]);
            set("allow", &["read", "glob", "grep", "list", "todowrite"]);
            set(if config.delegated_access == Some(AccessLevel::Edits) { "allow" } else { "ask" }, &["edit", "write"]);
            set("ask", &["bash", "webfetch", "websearch", "mcp_*"]);
            set("deny", &["external_directory", "task"]);
            "ask"
        }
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
        None => data_dir("omgui")
            .ok_or_else(|| err(Errc::InvalidArgument, "OpenCode needs a data directory for session state"))?
            .join("opencode-sessions").join(sanitize(&config.session_id)),
    };
    Ok(base.join("opencode"))
}

fn configure(cmd: &mut tokio::process::Command, config: &SessionConfig, root: &Path) -> Result<()> {
    let base = root.parent().expect("root path has a parent");
    let mut builder = private_dir();
    builder.recursive(true).create(base)?;
    verify_private_dir(base, "Unsafe private directory")?;
    builder.create(root)?;
    for sub in SUBDIRS {
        builder.create(root.join(sub))?;
    }
    let (config_dir, data, state, cache, tmp) = (root.join("config"), root.join("data"), root.join("state"), root.join("cache"), root.join("tmp"));
    base_environment(cmd);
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
    Ok(())
}

pub fn configure_isolated(cmd: &mut tokio::process::Command, config: &SessionConfig) -> Result<PathBuf> {
    let root = root_path(config)?;
    configure(cmd, config, &root)?;
    Ok(root)
}

fn valid_url(url: &str) -> bool {
    url.strip_prefix("http://127.0.0.1:").is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn leaks(line: &[u8], secret: &str) -> bool {
    let text = String::from_utf8_lossy(line).to_ascii_lowercase();
    ["password", "authorization", "basic ", "bearer ", "opencode:"].iter().any(|needle| text.contains(needle))
        || (!secret.is_empty() && text.contains(&secret.to_ascii_lowercase()))
}

pub fn refuse_startup_files(cwd: &Path) -> Result<()> {
    omgui_backend::launch_review::visit(cwd, STARTUP_FILES, |_, _, _| fail(
        Errc::Unsupported,
        "launch_review_required: this folder has OpenCode startup files; start a new delegation to review them",
    ))
}

pub(super) async fn launch(config: &SessionConfig, executable: &Path) -> Result<(Client, OwnedServer)> {
    refuse_startup_files(&config.cwd)?;
    let password = random_hex(32);
    let mut cmd = tokio::process::Command::new(resolve(executable));
    cmd.no_window();
    cmd.current_dir(&config.cwd);
    let root = root_path(config)?;
    let mut server = OwnedServer {
        persistent: root.exists(), root, child: Mutex::new(None), cleaned: AtomicBool::new(false), mcp: Vec::new(),
    };
    configure(&mut cmd, config, &server.root)?;
    cmd.env("OPENCODE_SERVER_USERNAME", "opencode")
        .env("OPENCODE_SERVER_PASSWORD", &password)
        .args(["serve", "--port", "0", "--hostname", "127.0.0.1"])
        .stdin(Stdio::null());
    let tracked = track_tokio(cmd, Owner::Session(config.session_id.clone()))
        .map_err(|_| err(Errc::Io, "could not start OpenCode"))?;
    let secret = password.clone();
    let Piped { child, stdin, mut stdout, stderr: _ } = spawn_piped_filtered(tracked, move |line| !leaks(line, &secret))
        .map_err(|_| err(Errc::Io, "could not start OpenCode"))?;
    drop(stdin);
    *server.child.locked() = Some(child);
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
    server.persistent = true;
    let client = Client { password: Some(password), ..Client::new(&base, &config.cwd.to_string_lossy()) };
    Ok((client, server))
}
