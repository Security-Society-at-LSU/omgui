use super::{Arc, Spawned, WaitResult, io, sys};
#[cfg(windows)]
use super::{Duration, LockExt, Mutex, thread};
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
#[cfg(windows)]
use process_wrap::std::{CommandWrap, JobObject};

pub(super) fn command(argv: &[String]) -> io::Result<sys::Command> {
    let (program, args) = argv.split_first().ok_or_else(|| io::Error::other("empty argv"))?;
    #[cfg(windows)]
    let program = if program == "/bin/sh" && args.first().is_some_and(|arg| arg == "-c") {
        if let [_, script, _] = args {
            use std::os::windows::process::CommandExt;
            let mut cmd = sys::Command::new("cmd");
            cmd.args(["/S", "/C"]).raw_arg(format!("\"{script}\""));
            return Ok(cmd);
        }
        omgui_exec::program::posix_sh().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "this request needs Git for Windows (sh.exe)"))?
    } else {
        std::path::PathBuf::from(program)
    };
    let mut cmd = sys::Command::new(program);
    cmd.args(args);
    Ok(cmd)
}

#[cfg(unix)]
pub(super) fn spawn(mut cmd: sys::Command) -> io::Result<Spawned<impl FnOnce() -> WaitResult>> {
    let mut child = cmd.process_group(0).spawn()?;
    let group = i32::try_from(child.id()).unwrap_or(i32::MAX);
    let killer = Arc::new(move || { unsafe { libc::kill(-group, libc::SIGKILL) }; });
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    Ok(Spawned { wait: move || child.wait(), killer, stdin, stdout, stderr })
}

#[cfg(unix)]
pub(super) fn exit_signal(status: &sys::ExitStatus) -> Option<i32> { status.signal() }

#[cfg(windows)]
pub(super) fn spawn(cmd: sys::Command) -> io::Result<Spawned<impl FnOnce() -> WaitResult>> {
    let mut child = CommandWrap::from(cmd).wrap(JobObject).spawn()?;
    let (stdin, stdout, stderr) = (child.stdin().take(), child.stdout().take(), child.stderr().take());
    let job = Arc::new(Mutex::new(child));
    let cancel = job.clone();
    let killer = Arc::new(move || { let _ = cancel.locked().start_kill(); });
    let wait = move || loop {
        let mut child = job.locked();
        if let Some(status) = child.inner_mut().try_wait()? {
            let _ = child.start_kill();
            return Ok(status);
        }
        drop(child);
        thread::sleep(Duration::from_millis(5));
    };
    Ok(Spawned { wait, killer, stdin, stdout, stderr })
}

#[cfg(not(unix))]
pub(super) fn exit_signal(_: &sys::ExitStatus) -> Option<i32> { None }
