use omgui_tools_api::{CallCtx, ToolSpec};
use omgui_harness_api::NativeWorkerStatus;
use omgui_workload::process::NoWindow;
use omgui_util_api::error::Result;
use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;
use crate::rpc::WorkerRequest;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[cfg(unix)]
#[path = "jam_unix.rs"]
mod jam;

pub(crate) const PATH_LIST_SEPARATOR: &str = if cfg!(windows) { ";" } else { ":" };

pub(crate) fn env_key(key: &OsStr, name: &str) -> bool {
    key == name || cfg!(windows) && key.to_str().is_some_and(|key| key.eq_ignore_ascii_case(name))
}

pub(crate) fn session_path(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    if let Some(raw) = path.to_str()
        && (raw.starts_with(r"\\?\") || raw.starts_with("//?/")) && raw.contains('/') {
        return Cow::Owned(PathBuf::from(raw.replace('/', r"\")));
    }
    Cow::Borrowed(path)
}

pub(crate) fn executable(_metadata: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    { std::os::unix::fs::PermissionsExt::mode(&_metadata.permissions()) & 0o111 != 0 }
    #[cfg(not(unix))]
    true
}

pub(crate) fn bridge_path<'a>(command: &'a Path, dir: &Path) -> std::io::Result<Cow<'a, Path>> {
    let alias = dir.join(if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" });
    #[cfg(unix)]
    std::os::unix::fs::symlink(command, &alias)?;
    #[cfg(not(unix))]
    if std::fs::hard_link(command, &alias).is_err() { return Ok(Cow::Borrowed(command)); }
    Ok(Cow::Owned(alias))
}

pub(crate) fn create_plugin_root(state_dir: &Path) -> std::io::Result<PathBuf> {
    let parent = std::path::absolute(state_dir)?.join("mcp");
    let mut builder = omgui_harness_runtime::platform::private_dir();
    #[cfg(windows)]
    {
        builder.recursive(true).migrate(true).create(&parent)?;
        builder.recursive(false).migrate(false);
    }
    #[cfg(not(windows))]
    {
        builder.recursive(true).create(&parent)?;
        builder.recursive(false);
    }
    loop {
        let root = parent.join(format!("omgui-{}", omgui_id::random_hex(4)));
        match builder.create(&root) {
            Ok(()) => return Ok(root),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn compatible(output: &[u8]) -> bool {
    std::str::from_utf8(output).is_ok_and(|version| version.trim() == "omp/19.4.4")
}

#[derive(Clone)]
pub struct SpawnOptions {
    pub executable: PathBuf,
    pub rpc_ui: bool,
    pub no_ui: bool,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_remove: Vec<OsString>,
    pub ready_timeout: Duration,
    pub negotiate: bool,
    pub host_tools: Vec<ToolSpec>,
    pub ctx: CallCtx,
    #[cfg(unix)]
    pub(crate) jam_extension: Option<PathBuf>,
}

impl SpawnOptions {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        let (args, env, env_remove, host_tools) = Default::default();
        Self {
            executable: executable.into(), rpc_ui: false, no_ui: false, args, cwd: None, env, env_remove,
            ready_timeout: Duration::from_secs(60), negotiate: true, host_tools, ctx: CallCtx::default(),
            #[cfg(unix)]
            jam_extension: None,
        }
    }

    pub(crate) fn jam_extension_mut(&mut self) -> Option<&mut Option<PathBuf>> {
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
        { Some(&mut self.jam_extension) }
        #[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
        None
    }

    pub(crate) fn command(&self) -> (tokio::process::Command, Option<oneshot::Sender<()>>, impl Future<Output = Option<Launcher>> + use<>) {
        let mut command = tokio::process::Command::new(omgui_exec::program::resolve(&self.executable));
        command.no_window();
        command.arg("--mode").arg(if self.rpc_ui { "rpc-ui" } else { "rpc" });
        if self.no_ui {
            command.arg("--no-ui");
        }
        for key in &self.env_remove {
            command.env_remove(key);
        }
        command.args(&self.args).envs(self.env.iter().map(|(k, v)| (k, v)));
        command.env_remove("OMGUI_JAM_FD");
        command.env_remove("OMGUI_LAUNCH_ADMISSION");
        #[cfg(target_os = "linux")]
        if (self.jam_extension.is_some() || self.args.iter().any(|arg| arg == "--omgui-shared-lsp"))
            && let Some(marker) = omgui_workload::launch_marker()
        {
            command.env("OMGUI_LAUNCH_ADMISSION", marker);
        }
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        #[cfg(unix)]
        let (exited, pending) = if let Some(path) = &self.jam_extension && let Ok(socket) = jam::inherit(&mut command, path) {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some((socket, rx)))
        } else {
            (None, None)
        };
        #[cfg(not(unix))]
        let exited = None;
        (command, exited, async move {
            #[cfg(unix)]
            if let Some((socket, rx)) = pending { return Launcher::connect(socket, rx).await; }
            None
        })
    }
}

type Reply = oneshot::Sender<Result<NativeWorkerStatus>>;

pub(crate) struct Launcher {
    requests: mpsc::Sender<(WorkerRequest, Reply)>,
    task: JoinHandle<()>,
}

impl Launcher {
    pub fn is_open(&self) -> bool { !self.requests.is_closed() }
    pub fn close(&self) { self.task.abort(); }

    pub async fn request(&self, request: WorkerRequest) -> Result<NativeWorkerStatus> {
        use omgui_util_api::error::{Errc, err};
        let (reply, response) = oneshot::channel();
        let closed = || err(Errc::Closed, "OMP jam launcher connection closed");
        tokio::time::timeout(Duration::from_secs(10), async {
            self.requests.send((request, reply)).await.map_err(|_| closed())?;
            response.await.map_err(|_| closed())?
        }).await.map_err(|_| err(Errc::Timeout, "OMP did not answer the jam worker request"))?
    }
}

impl Drop for Launcher {
    fn drop(&mut self) { self.close(); }
}
