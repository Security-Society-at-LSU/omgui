use process_wrap::tokio::ChildWrapper;
use crate::{proc::{self, ExitCause, Piped}, rpc::RpcError};
use omgui_exec::exec::{StderrTail, retry_busy};
use std::{io, process::ExitStatus};

#[cfg(target_os = "linux")]
#[path = "oomd_linux.rs"]
mod oomd;

#[cfg(windows)]
pub type ManagedChild = Box<dyn ChildWrapper>;
#[cfg(not(windows))]
pub type ManagedChild = tokio::process::Child;

pub fn take_output(child: &mut ManagedChild) -> (Option<tokio::process::ChildStdout>, Option<tokio::process::ChildStderr>) {
    (child.stdout().take(), child.stderr().take())
}

pub async fn reap(mut child: ManagedChild, killed: tokio::sync::oneshot::Receiver<()>) -> Option<ExitStatus> {
    tokio::select! {
        status = child.inner_mut().wait() => status,
        _ = killed => {
            let _ = child.start_kill();
            child.inner_mut().wait().await
        }
    }.ok()
}

pub fn spawn_filtered(mut cmd: omgui_workload::Tracked, keep_stderr: impl FnMut(&[u8]) -> bool + Send + 'static) -> Result<Piped, RpcError> {
    #[cfg(unix)]
    let guardian = group_guardian(cmd.command_mut())?;
    #[cfg(target_os = "linux")]
    let launched = oomd::now();
    proc::pipe_stdio(cmd.command_mut());
    #[cfg(windows)]
    let mut cmd = cmd.wrapped();
    #[cfg(windows)]
    omgui_workload::process::job_tree(&mut cmd);
    let mut tree = retry_busy(|| cmd.spawn()).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => RpcError::NotFound(cmd.command_mut().as_std().get_program().to_string_lossy().into_owned()),
        _ => RpcError::Io(err),
    })?;
    let (Some(stdin), Some(stdout), Some(stderr)) = (tree.stdin().take(), tree.stdout().take(), tree.stderr().take()) else {
        return Err(RpcError::Protocol("child pipes were not created".to_owned()));
    };
    let child = RpcChild {
        #[cfg(target_os = "linux")]
        workload: tree.id().and_then(|pid| oomd::Workload::capture(pid, launched)),
        stop: None,
        tree,
        #[cfg(unix)]
        guardian,
    };
    Ok(Piped { child, stdin, stdout, stderr: StderrTail::spawn_filtered(stderr, 64, keep_stderr) })
}

pub struct RpcChild {
    tree: ManagedChild,
    #[cfg(unix)]
    guardian: ManagedChild,
    stop: Option<ExitCause>,
    #[cfg(target_os = "linux")]
    workload: Option<oomd::Workload>,
}

impl RpcChild {
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.tree.inner_mut().wait().await;
        #[cfg(windows)]
        let _ = self.tree.start_kill();
        let status = status?;
        #[cfg(target_os = "linux")]
        if std::os::unix::process::ExitStatusExt::signal(&status) == Some(libc::SIGKILL)
            && let Some(workload) = &mut self.workload {
            workload.killed();
        }
        #[cfg(unix)]
        let _ = self.guardian.wait().await;
        Ok(status)
    }

    pub fn stop(&mut self) {
        self.stop_for(ExitCause::AppShutdown);
    }

    pub(crate) fn stop_for(&mut self, cause: ExitCause) {
        if let Ok(Some(_)) = self.tree.inner_mut().try_wait() { return; }
        self.stop.get_or_insert(cause);
        #[cfg(unix)]
        drop(self.guardian.stdin.take());
        let _ = self.tree.start_kill();
    }

    pub(crate) async fn cause(self, status: Option<ExitStatus>, closing: bool) -> ExitCause {
        #[cfg(unix)]
        if status.as_ref().and_then(std::os::unix::process::ExitStatusExt::signal) == Some(libc::SIGKILL) {
            #[cfg(target_os = "linux")]
            if let Some(workload) = self.workload {
                return workload.cause(self.stop).await;
            }
            return self.stop.unwrap_or(ExitCause::UnknownKill);
        }
        self.stop.unwrap_or(if closing && status.is_some() { ExitCause::AppShutdown } else { ExitCause::Other })
    }
}

#[cfg(unix)]
fn group_guardian(child: &mut tokio::process::Command) -> io::Result<ManagedChild> {
    use std::process::Stdio;
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "read -r owner; kill -KILL 0"])
        .env_clear().current_dir("/").process_group(0)
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let guardian = retry_busy(|| command.spawn())?;
    let pgid = guardian.id().and_then(|id| i32::try_from(id).ok())
        .ok_or_else(|| io::Error::other("could not identify the new harness process group"))?;
    child.process_group(pgid);
    Ok(guardian)
}
