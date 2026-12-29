use std::path::{Path, PathBuf};

use crate::platform::local_absolute;
use super::{git, git_command, run_git};

const OUTSIDE: &str = "cwd_outside_repository";
const OUTSIDE_FOLDER: &str = "cwd_outside_session_folder";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Checkout {
    pub(super) cwd: PathBuf,
    source: PathBuf,
    repository: Option<Repository>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Repository {
    root: PathBuf,
    common: PathBuf,
}

impl Checkout {
    pub(super) fn resolve(source: &Path, path: &Path, root_only: bool) -> Result<Self, &'static str> {
        let source = directory(source).ok_or("parent_cwd_unavailable")?;
        let cwd = directory(path).ok_or(OUTSIDE)?;
        let mut list = git_command(&source, &["worktree", "list", "--porcelain", "-z"], None);
        list.env("LC_ALL", "C");
        let registered = match run_git(list) {
            Ok(registered) => registered,
            Err(error) if !root_only && outside_git(&source, &error) => {
                let relative = cwd.strip_prefix(&source).map_err(|_| OUTSIDE_FOLDER)?;
                if metadata(relative) { return Err(OUTSIDE_FOLDER); }
                return Ok(Self { cwd, source, repository: None });
            }
            Err(_) => return Err("cwd_repository_unavailable"),
        };
        let root = registered.split("\0\0").filter_map(|record| {
            let mut fields = record.split('\0');
            let path = fields.next()?.strip_prefix("worktree ")?;
            if fields.any(|field| field == "bare" || field == "prunable" || field.starts_with("prunable ")) { return None; }
            directory(Path::new(path)).filter(|root| cwd.starts_with(root))
        }).max_by_key(|root| root.as_os_str().len()).ok_or(OUTSIDE)?;
        let relative = cwd.strip_prefix(&root).map_err(|_| OUTSIDE)?;
        if (root_only && cwd != root) || metadata(relative) { return Err(OUTSIDE); }

        let info = git(&cwd, &["rev-parse", "--path-format=absolute", "--show-toplevel", "--git-common-dir"], None).map_err(|_| OUTSIDE)?;
        let mut paths = info.lines().map(|path| directory(Path::new(path)));
        let common = common_dir(&source).ok_or(OUTSIDE)?;
        if paths.next().flatten().as_ref() != Some(&root) || paths.next().flatten().as_ref() != Some(&common) || paths.next().is_some() {
            return Err(OUTSIDE);
        }
        Ok(Self { cwd, source, repository: Some(Repository { root, common }) })
    }

    pub(super) fn verify(&self) -> Result<(), &'static str> {
        if Self::resolve(&self.source, &self.cwd, false).as_ref() != Ok(self) { return Err("cwd_changed"); }
        Ok(())
    }
}

fn outside_git(source: &Path, error: &str) -> bool {
    error.contains("fatal: not a git repository (or any")
        && source.ancestors().all(|dir| dir.join(".git").symlink_metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound))
}

fn metadata(relative: &Path) -> bool {
    relative.components().any(|part| {
        let name = part.as_os_str();
        name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".agents")
    })
}

fn common_dir(cwd: &Path) -> Option<PathBuf> {
    let path = git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"], None).ok()?;
    directory(Path::new(path.trim_end_matches(['\r', '\n'])))
}

fn directory(path: &Path) -> Option<PathBuf> {
    if !local_absolute(path) { return None; }
    let path = omgui_exec::paths::canonicalize(path).ok()?;
    (local_absolute(&path) && path.is_dir()).then_some(path)
}

#[cfg(test)]
mod tests;
