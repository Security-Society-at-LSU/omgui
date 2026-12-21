use super::{Spawned, io, sys};
#[cfg(windows)]
use super::{Arc, Duration, LockExt, Mutex, thread};
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
#[cfg(windows)]
use process_wrap::std::{ChildWrapper, CommandWrap, JobObject};

#[cfg(unix)]
#[derive(Clone)]
pub(super) struct Killer(i32);

#[cfg(unix)]
pub(super) type Proc = sys::Child;

#[cfg(unix)]
impl Killer {
    pub(super) fn kill(&self) {
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}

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
pub(super) fn spawn(mut cmd: sys::Command) -> io::Result<Spawned> {
    cmd.process_group(0);
    let mut child = cmd.spawn()?;
    let killer = Killer(i32::try_from(child.id()).unwrap_or(i32::MAX));
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    Ok(Spawned { proc: child, killer, stdin, stdout, stderr })
}

#[cfg(unix)]
pub(super) fn exit_signal(status: &sys::ExitStatus) -> Option<i32> { status.signal() }

#[cfg(windows)]
#[derive(Clone)]
pub(super) struct Killer(Arc<Mutex<Box<dyn ChildWrapper>>>);

#[cfg(windows)]
pub(super) type Proc = Killer;

#[cfg(windows)]
impl Killer {
    pub(super) fn kill(&self) {
        let _ = self.0.locked().start_kill();
    }

    pub(super) fn wait(&mut self) -> io::Result<sys::ExitStatus> {
        loop {
            let status = self.0.locked().try_wait()?;
            if let Some(status) = status {
                self.kill();
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(windows)]
pub(super) fn spawn(cmd: sys::Command) -> io::Result<Spawned> {
    let mut child = CommandWrap::from(cmd).wrap(JobObject).spawn()?;
    let (stdin, stdout, stderr) = (child.stdin().take(), child.stdout().take(), child.stderr().take());
    let killer = Killer(Arc::new(Mutex::new(child)));
    Ok(Spawned { proc: killer.clone(), killer, stdin, stdout, stderr })
}

#[cfg(not(unix))]
pub(super) fn exit_signal(_: &sys::ExitStatus) -> Option<i32> { None }
