use tokio::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
pub fn job_tree(cmd: &mut process_wrap::tokio::CommandWrap) { tree(cmd.wrap(process_wrap::tokio::KillOnDrop)) }

pub fn tree(cmd: &mut process_wrap::tokio::CommandWrap) {
    #[cfg(windows)]
    cmd.wrap(process_wrap::tokio::JobObject).wrap(process_wrap::tokio::CreationFlags(CREATE_NO_WINDOW));
    #[cfg(unix)]
    cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
}

/// Waits for the leader without waiting for or terminating other job members.
pub async fn wait_leader(child: &mut dyn process_wrap::tokio::ChildWrapper) -> std::io::Result<std::process::ExitStatus> {
    #[cfg(windows)]
    let child = child.inner_mut();
    child.wait().await
}

pub async fn wait_leader_and_kill_job(child: &mut dyn process_wrap::tokio::ChildWrapper) -> std::io::Result<std::process::ExitStatus> {
    let status = wait_leader(child).await;
    #[cfg(windows)]
    let _ = child.start_kill();
    status
}

/// Polls the leader process, killing any surviving descendants on Windows once it has exited.
pub fn try_wait_leader(child: &mut dyn process_wrap::tokio::ChildWrapper) -> std::io::Result<Option<std::process::ExitStatus>> {
    #[cfg(windows)]
    {
        let status = child.inner_mut().try_wait();
        if matches!(status, Ok(Some(_))) {
            let _ = child.start_kill();
        }
        status
    }
    #[cfg(not(windows))]
    child.try_wait()
}

pub trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindow for Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(CREATE_NO_WINDOW);
        self
    }
}

impl NoWindow for std::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(self, CREATE_NO_WINDOW);
        self
    }
}
