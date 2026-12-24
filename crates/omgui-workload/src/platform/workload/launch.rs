use super::{Owner, io};
#[cfg(any(windows, target_os = "linux"))]
use super::backend;
use std::process;
#[cfg(windows)]
use std::process::Stdio;
use tokio::process::{Child, Command};
use process_wrap::tokio::CommandWrap;

#[must_use]
pub struct Launch<C> {
    command: C,
    #[cfg(windows)]
    group: Option<super::Enrollment>,
}

pub type Tracked = Launch<Command>;

impl From<Command> for Tracked {
    fn from(command: Command) -> Self { Self { command, #[cfg(windows)] group: None } }
}

pub fn track(command: &mut process::Command, owner: Owner) -> io::Result<Launch<&mut process::Command>> {
    #[cfg(not(windows))]
    if let Some(group) = super::enroll(owner)? { group.attach(command)?; }
    Ok(Launch { command, #[cfg(windows)] group: super::enroll(owner)? })
}

pub fn track_tokio(mut command: Command, owner: Owner) -> io::Result<Tracked> {
    let Launch { #[cfg(windows)] group, .. } = track(command.as_std_mut(), owner)?;
    Ok(Tracked { command, #[cfg(windows)] group })
}

pub struct AnalyzerReservation {
    #[cfg(target_os = "linux")]
    _reservation: backend::Reservation,
}

pub fn track_analyzer(command: Command) -> io::Result<(Tracked, AnalyzerReservation)> {
    let owner = Owner::Job("OMP LSP mux".into());
    #[cfg(target_os = "linux")]
    {
        let mut command = command;
        let reservation = backend::reserve_analyzer(command.as_std_mut(), owner)?;
        Ok((command.into(), AnalyzerReservation { _reservation: reservation }))
    }
    #[cfg(windows)]
    {
        let group = backend::reserve(owner, true)?;
        Ok((Tracked { command, group }, AnalyzerReservation {}))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    Ok((track_tokio(command, owner)?, AnalyzerReservation {}))
}

impl Tracked {
    pub fn command_mut(&mut self) -> &mut Command { &mut self.command }

    pub fn wrapped(self) -> CommandWrap {
        let command = CommandWrap::from(self.command);
        #[cfg(windows)]
        if let Some(group) = self.group {
            let mut command = command;
            command.wrap(group);
            return command;
        }
        command
    }

    pub fn spawn(&mut self) -> io::Result<Child> {
        #[cfg(windows)]
        if let Some(group) = &self.group {
            self.command.creation_flags(backend::SUSPENDED);
            let mut child = self.command.spawn()?;
            group.start(&mut child, true)?;
            return Ok(child);
        }
        self.command.spawn()
    }
}

impl Launch<&mut process::Command> {
    pub fn spawn(self) -> io::Result<process::Child> {
        #[cfg(windows)]
        if let Some(group) = self.group {
            use std::os::windows::{io::AsRawHandle, process::CommandExt};
            let mut child = self.command.creation_flags(backend::SUSPENDED).spawn()?;
            if let Err(error) = group.assign(child.as_raw_handle(), true) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            return Ok(child);
        }
        self.command.spawn()
    }

    pub fn output(self) -> io::Result<process::Output> {
        #[cfg(windows)]
        if self.group.is_some() {
            self.command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
            return self.spawn()?.wait_with_output();
        }
        self.command.output()
    }
}
