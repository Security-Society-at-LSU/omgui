use std::{collections::VecDeque, ffi::OsStr, io, path::Path, process::Stdio, time::Duration};

use tokio::{io::{AsyncBufReadExt, AsyncRead, BufReader}, process::Command, sync::watch};

use crate::program::{is_path_var, resolve, resolve_in};
use omgui_workload::process::NoWindow;
use omgui_util_api::error::{Errc, Result, err};

pub fn retry_busy<T>(mut spawn: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for attempt in 0..11 {
        match spawn() {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis((2_u64 << attempt).min(50))),
            other => return other,
        }
    }
    spawn()
}

pub use crate::platform::exec::*;

pub fn command(program: &Path, args: &[String], env: &[(String, String)], current_dir: Option<&Path>) -> Command {
    let mut command = Command::new(resolve(program));
    command.no_window().args(args).envs(env.iter().map(|(k, v)| (k, v)));
    if let Some(dir) = current_dir {
        command.current_dir(dir);
    }
    command
}

pub fn command_with_env<K: AsRef<str> + AsRef<OsStr>, V: AsRef<OsStr>>(program: &Path, env: impl IntoIterator<Item = (K, V)> + Clone) -> Command {
    let path_var = env.clone().into_iter().filter(|(key, _)| is_path_var(AsRef::<str>::as_ref(key))).last();
    let mut command = Command::new(resolve_in(program, path_var.as_ref().map(|(_, value)| value.as_ref())));
    command.envs(env);
    command
}

pub fn parse_version(text: &str) -> Option<String> {
    text.match_indices(|c: char| c.is_ascii_digit()).find_map(|(start, _)| {
        let (prefix, rest) = text.split_at(start);
        if prefix.strip_suffix('v').unwrap_or(prefix).ends_with(|c: char| c.is_ascii_alphanumeric()) {
            return None;
        }
        let core = rest.split(|c: char| !c.is_ascii_digit() && c != '.').next()?.trim_end_matches('.');
        core.find('.')?;
        let version = if rest[core.len()..].starts_with(['-', '+']) {
            rest.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '+' | '.')).next()?.trim_end_matches('.')
        } else { core };
        Some(version.to_owned())
    })
}

pub fn track_job(command: Command, label: String) -> io::Result<omgui_workload::Tracked> {
    omgui_workload::track_tokio(command, omgui_workload::Owner::Job(label))
}

pub fn job_tree(command: Command, label: String) -> io::Result<process_wrap::tokio::CommandWrap> {
    let mut command = track_job(command, label)?.wrapped();
    omgui_workload::process::tree(&mut command);
    command.wrap(process_wrap::tokio::KillOnDrop);
    Ok(command)
}

pub fn spawn_job_tree(command: Command, label: String) -> io::Result<Box<dyn process_wrap::tokio::ChildWrapper>> {
    job_tree(command, label)?.spawn()
}

pub async fn probe_cli(exe: &Path, args: &[&str], timeout: Duration) -> io::Result<String> {
    let shown = exe.display();
    let mut command = Command::new(exe);
    command.args(args);
    let name = exe.file_name().unwrap_or(exe.as_os_str()).to_string_lossy();
    let mut command = track_job(command, format!("{name} version probe"))?;
    match tokio::time::timeout(timeout, output(&mut command)).await {
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, format!("`{shown}` didn't answer {}", args.join(" ")))),
        Ok(Err(err)) => Err(io::Error::new(err.kind(), format!("`{shown}` didn't run: {err}"))),
        Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy_owned(out.stdout)),
        Ok(Ok(out)) => Err(io::Error::other(format!("`{shown} {}` failed ({}): {}", args.join(" "), out.status, first_stderr(&out.stderr)))),
    }
}

pub async fn run_checked(cmd: impl Into<omgui_workload::Tracked>) -> Result<String> {
    let out = output(&mut cmd.into()).await?;
    out.status.success().then(|| String::from_utf8_lossy_owned(out.stdout))
        .ok_or_else(|| err(Errc::Io, format!("{}: {}", out.status, first_stderr(&out.stderr))))
}

pub async fn output(cmd: &mut omgui_workload::Tracked) -> io::Result<std::process::Output> {
    cmd.command_mut().no_window().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    retry_busy(|| cmd.spawn())?.wait_with_output().await
}

fn first_stderr(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr).trim_start().lines().next().unwrap_or("no output").trim_end().to_owned()
}

pub async fn read_lines(input: impl AsyncRead + Unpin, capacity: usize, mut consume: impl AsyncFnMut(&[u8])) -> io::Result<()> {
    let (mut reader, mut line) = (BufReader::new(input), Vec::with_capacity(capacity));
    while reader.read_until(b'\n', &mut line).await? != 0 {
        consume(&line).await;
        line.clear();
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct StderrTail(watch::Receiver<VecDeque<String>>);

impl StderrTail {
    pub fn spawn(r: impl AsyncRead + Unpin + Send + 'static, lines: usize) -> Self {
        Self::spawn_filtered(r, lines, |_| true)
    }

    pub fn spawn_filtered(
        r: impl AsyncRead + Unpin + Send + 'static, lines: usize, mut keep: impl FnMut(&[u8]) -> bool + Send + 'static,
    ) -> Self {
        let (ring, tail) = watch::channel(VecDeque::new());
        tokio::spawn(read_lines(r, 0, async move |line: &[u8]| {
            if keep(line) { push(&ring, line, lines); }
        }));
        Self(tail)
    }

    pub fn spawn_reader(r: impl std::io::Read + Send + 'static, lines: usize) -> Self {
        let (ring, tail) = watch::channel(VecDeque::new());
        let _ = std::thread::Builder::new().name("stderr-tail".into()).spawn(move || {
            use std::io::BufRead;
            std::io::BufReader::new(r).split(b'\n').map_while(io::Result::ok).for_each(|line| push(&ring, &line, lines));
        });
        Self(tail)
    }

    pub fn joined(&self) -> String { self.0.borrow().iter().map(String::as_str).collect::<Vec<_>>().join("\n") }

    pub fn last_nonempty(&self) -> Option<String> {
        self.0.borrow().iter().rev().find(|line| !line.is_empty()).cloned()
    }

    pub async fn closed(&self) {
        let mut tail = self.0.clone();
        while tail.changed().await.is_ok() {}
    }
}

fn push(tail: &watch::Sender<VecDeque<String>>, line: &[u8], lines: usize) {
    tail.send_modify(|ring| {
        if ring.len() >= lines.max(1) { ring.pop_front(); }
        ring.push_back(String::from_utf8_lossy(line).trim_end().to_owned());
    });
}

pub fn shell_quote(s: &str) -> String { format!("'{}'", s.replace('\'', r"'\''")) }

#[cfg(test)]
mod tests;
