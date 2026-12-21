use omgui_rpc::platform::{PATH_OPENER, opener_command};
pub mod cli;
pub mod configdoc;
pub mod process;

use omgui_account_api::UrlOpener;
use omgui_util_api::error::{Context, Errc, Result, fail};
use std::{path::Path, process::{Command, Stdio}};

pub fn validate_model_name(field: &str, name: &str) -> Result<()> {
    match name {
        "" => fail(Errc::InvalidArgument, format!("{field}: model name is empty")),
        _ if name.contains(|c: char| c.is_whitespace() || c.is_control()) =>
            fail(Errc::InvalidArgument, format!("{field}: model name contains whitespace or control characters")),
        _ => Ok(()),
    }
}

pub fn validate_effort(field: &str, effort: Option<&str>, allowed: &[&str]) -> Result<()> {
    match effort.filter(|e| !allowed.contains(e)) {
        Some(effort) => fail(Errc::InvalidArgument, format!("{field}: {effort:?} is not one of {}", allowed.join(", "))),
        None => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemUrlOpener;

impl UrlOpener for SystemUrlOpener {
    fn open_url(&self, url: &str) -> Result<()> {
        if !omgui_util_api::text::is_http_url(url) {
            return fail(Errc::InvalidArgument, format!("refusing to open a non-web URL: {url}"));
        }
        let (program, args) = opener_command(url);
        spawn_opener(program, &args)
    }

    fn open_path(&self, path: &Path) -> Result<()> {
        std::fs::metadata(path).with_context(|| format!("can't stat {}", path.display()))?;
        if path.is_absolute() { return spawn_opener(PATH_OPENER, &[path]); }
        let cwd = std::env::current_dir().context("can't get the working directory")?;
        spawn_opener(PATH_OPENER, &[cwd.join(path)])
    }
}

fn spawn_opener(program: &str, args: &[impl AsRef<std::ffi::OsStr>]) -> Result<()> {
    let mut child = Command::new(program).args(args)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().context("starting the opener")?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(any(test, feature = "testing"))]
pub fn fake_program(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    omgui_exec::exec::write_executable(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    omgui_exec::program::resolve(&path)
}

#[cfg(test)]
mod tests;
