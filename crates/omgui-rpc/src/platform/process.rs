use super::{ManagedChild, take_output};
use crate::proc::{self, ExitCause, Piped};
use crate::rpc::RpcError;
use omgui_exec::exec::{StderrTail, retry_busy};
use std::io;
use std::process::ExitStatus;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use tokio::process::{Child, Command};

#[cfg(target_os = "linux")]
#[path = "oomd_linux.rs"]
mod oomd;

const STDERR_LINES: usize = 64;

pub fn spawn_filtered(mut cmd: omgui_workload::Tracked, keep_stderr: impl FnMut(&[u8]) -> bool + Send + 'static) -> Result<Piped, RpcError> {
    let program = cmd.command_mut().as_std().get_program().to_string_lossy().into_owned();
    let error = |err: io::Error| match err.kind() {
        io::ErrorKind::NotFound => RpcError::NotFound(program),
        _ => RpcError::Io(err),
    };
    #[cfg(unix)]
    let guardian = group_guardian(cmd.command_mut())?;
    #[cfg(target_os = "linux")]
    let launched = oomd::now();
    #[cfg(not(windows))]
    let inner = proc::spawn(&mut cmd).map_err(error)?;
    #[cfg(windows)]
    let inner = {
        proc::pipe_stdio(cmd.command_mut());
        let mut cmd = cmd.wrapped();
        omgui_workload::process::job_tree(&mut cmd);
        retry_busy(|| cmd.spawn()).map_err(error)?
    };
    let mut child = RpcChild {
        #[cfg(target_os = "linux")]
        workload: inner.id().and_then(|pid| oomd::Workload::capture(pid, launched)),
        stop: None,
        inner,
        #[cfg(unix)]
        guardian,
    };
    #[cfg(not(windows))]
    let stdin = child.inner.stdin.take();
    #[cfg(windows)]
    let stdin = child.inner.stdin().take();
    let (stdout, stderr) = take_output(&mut child.inner);
    let (Some(stdin), Some(stdout), Some(stderr)) = (stdin, stdout, stderr) else {
        return Err(RpcError::Protocol("child pipes were not created".to_owned()));
    };
    Ok(Piped { child, stdin, stdout, stderr: StderrTail::spawn_filtered(stderr, STDERR_LINES, keep_stderr) })
}

pub struct RpcChild {
    inner: ManagedChild,
    #[cfg(unix)]
    guardian: Child,
    stop: Option<ExitCause>,
    #[cfg(target_os = "linux")]
    workload: Option<oomd::Workload>,
}

impl RpcChild {
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        #[cfg(not(windows))]
        {
            let status = self.inner.wait().await?;
            #[cfg(target_os = "linux")]
            if std::os::unix::process::ExitStatusExt::signal(&status) == Some(libc::SIGKILL)
                && let Some(workload) = &mut self.workload {
                workload.killed();
            }
            #[cfg(unix)]
            let _ = self.guardian.wait().await;
            Ok(status)
        }
        #[cfg(windows)]
        {
            let status = self.inner.inner_mut().wait().await;
            let _ = self.inner.start_kill();
            status
        }
    }

    pub fn stop(&mut self) {
        self.stop_for(ExitCause::AppShutdown);
    }

    pub(crate) fn stop_for(&mut self, cause: ExitCause) {
        #[cfg(windows)]
        let status = self.inner.inner_mut().try_wait();
        #[cfg(not(windows))]
        let status = self.inner.try_wait();
        if matches!(status, Ok(Some(_))) { return; }
        self.stop.get_or_insert(cause);
        #[cfg(unix)]
        drop(self.guardian.stdin.take());
        let _ = self.inner.start_kill();
    }

    pub(crate) async fn cause(self, status: Option<ExitStatus>, closing: bool) -> ExitCause {
        if self.stop == Some(ExitCause::AppShutdown) { return ExitCause::AppShutdown; }
        #[cfg(unix)]
        if status.and_then(|s| std::os::unix::process::ExitStatusExt::signal(&s)) == Some(libc::SIGKILL) {
            #[cfg(target_os = "linux")]
            if let Some(workload) = self.workload {
                return workload.cause(self.stop).await;
            }
            return self.stop.unwrap_or(ExitCause::UnknownKill);
        }
        self.stop.unwrap_or_else(|| if closing && status.is_some() { ExitCause::AppShutdown } else { ExitCause::Other })
    }
}

#[cfg(unix)]
fn group_guardian(child: &mut Command) -> io::Result<Child> {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "read -r owner; kill -KILL 0"])
        .env_clear().current_dir("/").process_group(0)
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let guardian = retry_busy(|| command.spawn())?;
    let pgid = guardian.id().and_then(|id| i32::try_from(id).ok())
        .ok_or_else(|| io::Error::other("could not identify the new harness process group"))?;
    child.process_group(pgid);
    Ok(guardian)
}
