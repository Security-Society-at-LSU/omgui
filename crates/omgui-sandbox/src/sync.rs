#[path = "platform/sync.rs"]
mod platform;

use platform::{check_collisions, check_guest_name};
use crate::client::StubClient;
use crate::proto::ExecRequest;
use omgui_util_api::error::{Errc, Error, Result, fail};
use omgui_workload::process::NoWindow;
use omgui_workload::{Owner, track_tokio};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::SystemTime;
use tokio::io::AsyncWriteExt;

const PART: usize = 16 << 20;
const ARCHIVE: &str = ".omgui-sandbox-in.tar";
const PACK: &[&str] = &["-cf", "-", "--exclude=./.git", "--exclude=./.omgui-sandbox-out*", "."];

const MAX_FILES: usize = 20_000;
const MAX_BYTES: u64 = 1 << 30;
const STAGING_PREFIX: &str = ".omgui-sandbox-out";

#[derive(Clone, Copy)]
struct Limits { files: usize, bytes: u64 }
const LIMITS: Limits = Limits { files: MAX_FILES, bytes: MAX_BYTES };

#[derive(Clone, Debug, Default)]
pub struct Manifest { files: BTreeMap<String, Stamp>, dirs: BTreeSet<String> }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp { len: u64, modified: Option<SystemTime> }

fn invalid(message: impl Into<String>) -> Error {
    omgui_util_api::error::err(Errc::InvalidArgument, format!("isolation: {}", message.into()))
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_dir() {
        return None;
    }
    Some(Stamp { len: meta.len(), modified: meta.modified().ok() })
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(invalid(format!("invalid directory entry: {name:?}")));
    }
    Ok(())
}

fn member_names(path: &[u8]) -> Result<Vec<String>> {
    let path = std::str::from_utf8(path).map_err(|_| invalid(format!("non-UTF8 workspace path: {}", String::from_utf8_lossy(path))))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_prefix("./").unwrap_or(path);
    if path.is_empty() || path == "." {
        return Ok(Vec::new());
    }
    path.split('/').map(|name| check_name(name).map(|()| name.to_owned())).collect()
}

fn check_archive(archive: &[u8]) -> Result<()> {
    let mut dirs: HashMap<String, BTreeSet<String>> = HashMap::new();
    for entry in tar::Archive::new(archive).entries()? {
        let entry = entry?;
        let names = member_names(&entry.path_bytes())?;
        let wire = names.join("/");
        match entry.header().entry_type() {
            tar::EntryType::Regular | tar::EntryType::Continuous | tar::EntryType::Directory => {}
            tar::EntryType::Link => drop(member_names(&entry.link_name_bytes().unwrap_or_default())?),
            tar::EntryType::Symlink if !platform::GUEST_LINKS_SUPPORTED => {
                return Err(invalid(format!("guest symlink {wire} can't be copied to Windows; replace it with a regular file or remove it")));
            }
            tar::EntryType::Symlink => {}
            _ => return Err(invalid(format!("unsupported stub entry: {wire}"))),
        }
        for (depth, name) in names.iter().enumerate() {
            check_guest_name(name, depth == 0)?;
            dirs.entry(names[..depth].join("/")).or_default().insert(name.clone());
        }
    }
    for (dir, names) in &dirs {
        check_collisions(names.iter().map(String::as_str), if dir.is_empty() { "." } else { dir })?;
    }
    Ok(())
}

fn refuse_broad(workspace: &Path) -> Result<()> {
    let ws = omgui_exec::paths::canonicalize(workspace)?;
    for (candidate, what) in [
        (omgui_exec::paths::home(), "your home folder or one of its parents"),
        (Some(std::env::temp_dir()), "the temp folder or one of its parents"),
    ] {
        let Some(candidate) = candidate else { continue };
        let Ok(candidate) = omgui_exec::paths::canonicalize(&candidate) else { continue };
        if candidate.starts_with(&ws) {
            return Err(invalid(format!("{} is {what}; run sandbox_task from a project folder", ws.display())));
        }
    }
    if ws.parent().is_none() {
        return Err(invalid(format!("{} is a drive root; run sandbox_task from a project folder", ws.display())));
    }
    Ok(())
}

fn manifest(root: &Path, limits: Limits) -> Result<Manifest> {
    fn walk(root: &Path, dir: &Path, rel: &str, limits: Limits, out: &mut Manifest, files: &mut usize, bytes: &mut u64) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if rel.is_empty() && (platform::is_git(&name) || name.starts_with(STAGING_PREFIX) || name == ARCHIVE) {
                continue;
            }
            let child_rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            let meta = std::fs::symlink_metadata(entry.path())?;
            if meta.is_dir() {
                out.dirs.insert(child_rel.clone());
                walk(root, &entry.path(), &child_rel, limits, out, files, bytes)?;
            } else {
                *files += 1;
                *bytes += meta.len();
                if *files > limits.files || *bytes > limits.bytes {
                    return Err(invalid(format!("{} holds more than {} files or {} MiB; run sandbox_task from a smaller project folder", root.display(), limits.files, limits.bytes >> 20)));
                }
                out.files.insert(child_rel, Stamp { len: meta.len(), modified: meta.modified().ok() });
            }
        }
        Ok(())
    }
    let mut out = Manifest::default();
    let mut files = 0usize;
    let mut bytes = 0u64;
    walk(root, root, "", limits, &mut out, &mut files, &mut bytes)?;
    Ok(out)
}

async fn tar(dir: &Path, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
    let mut command = tokio::process::Command::new("tar");
    command.no_window().args(args).current_dir(dir).kill_on_drop(true);
    let mut command = track_tokio(command, Owner::Job("Sandbox archive".into()))?;
    command.command_mut().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let feed = async move { stdin.write_all(input).await };
    let (fed, output) = tokio::join!(feed, child.wait_with_output());
    let output = output?;
    if !output.status.success() {
        return fail(Errc::Io, format!("isolation: tar failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    fed?;
    Ok(output.stdout)
}

pub async fn copy_in(client: &StubClient, workspace: &Path) -> Result<Manifest> {
    refuse_broad(workspace)?;
    let base = manifest(workspace, LIMITS)?;
    let excludes = platform::archive_excludes(workspace)?;
    let args: Vec<&str> = PACK[..PACK.len() - 1].iter().copied().chain(excludes.iter().map(String::as_str)).chain(PACK.last().copied()).collect();
    let archive = tar(workspace, &args, &[]).await?;
    for (index, part) in archive.chunks(PART).enumerate() {
        let redirect = if index == 0 { ">" } else { ">>" };
        client.run(ExecRequest { stdin: Some(part.to_vec()), ..ExecRequest::shell(&format!("cat {redirect} \"$1\""), &[ARCHIVE]) }).await?;
    }
    client.run(ExecRequest::shell(r#"tar -xf "$1" && rm -f "$1""#, &[ARCHIVE])).await.map(drop)?;
    Ok(base)
}

pub async fn copy_out(client: &StubClient, workspace: &Path, base: &Manifest) -> Result<()> {
    copy_out_checked(client, workspace, base, || Ok(())).await
}

pub(crate) async fn copy_out_checked(
    client: &StubClient,
    workspace: &Path,
    base: &Manifest,
    before_apply: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let archive = client.run(ExecRequest { argv: ["tar"].iter().chain(PACK).map(|arg| (*arg).to_owned()).collect(), ..ExecRequest::default() }).await?;
    unpack_checked(workspace, &archive, base, before_apply).await
}

async fn unpack_checked(
    workspace: &Path,
    archive: &[u8],
    base: &Manifest,
    before_apply: impl FnOnce() -> Result<()>,
) -> Result<()> {
    check_archive(archive)?;
    let unchanged = unchanged_files(workspace, archive)?;
    let changed = if unchanged.is_empty() { None } else { Some(without(archive, &unchanged)?) };
    let staging = tempfile::Builder::new().prefix(STAGING_PREFIX).tempdir_in(workspace)?;
    tar(staging.path(), &["-xf", "-", "--no-same-owner"], changed.as_deref().unwrap_or(archive)).await?;
    before_apply()?;
    apply(workspace, staging.path(), base, &unchanged).map_err(|mut error| {
        let kept = staging.keep();
        error.message = format!("{}; the sandbox's copy of the workspace is kept in {}", error.message, kept.display());
        error
    })
}

fn unchanged_files(workspace: &Path, archive: &[u8]) -> Result<HashMap<String, u64>> {
    let mut unchanged = HashMap::new();
    for entry in tar::Archive::new(archive).entries()? {
        let entry = entry?;
        let rel = member_names(&entry.path_bytes())?.join("/");
        match entry.header().entry_type() {
            tar::EntryType::Link => return Ok(HashMap::new()),
            tar::EntryType::Regular | tar::EntryType::Continuous => {}
            _ => {
                unchanged.remove(&rel);
                continue;
            }
        }
        let start = usize::try_from(entry.raw_file_position()).map_err(|_| invalid("guest archive is too large"))?;
        let data = usize::try_from(entry.size()).ok().and_then(|size| start.checked_add(size)).and_then(|end| archive.get(start..end))
            .ok_or_else(|| invalid(format!("guest archive entry {rel} is truncated")))?;
        if same_contents(data, &workspace.join(&rel)) {
            unchanged.insert(rel, data.len() as u64);
        } else {
            unchanged.remove(&rel);
        }
    }
    Ok(unchanged)
}

fn without(archive: &[u8], unchanged: &HashMap<String, u64>) -> Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());
    for entry in tar::Archive::new(archive).entries()? {
        let mut entry = entry?;
        let rel = member_names(&entry.path_bytes())?.join("/");
        let kind = entry.header().entry_type();
        if rel.is_empty() || matches!(kind, tar::EntryType::Regular | tar::EntryType::Continuous) && unchanged.contains_key(&rel) {
            continue;
        }
        let mut header = entry.header().clone();
        if kind == tar::EntryType::Symlink {
            let target = entry.link_name()?.ok_or_else(|| invalid(format!("guest symlink {rel} has no target")))?.into_owned();
            builder.append_link(&mut header, &rel, target)?;
        } else {
            builder.append_data(&mut header, &rel, &mut entry)?;
        }
    }
    Ok(builder.into_inner()?)
}

fn check_workspace_parents(root: &Path, relative: &str, removed_files: &BTreeSet<&str>) -> std::io::Result<()> {
    let Some((parents, _)) = relative.rsplit_once('/') else { return Ok(()) };
    let mut dir = root.to_path_buf();
    let mut rel = String::new();
    for part in parents.split('/') {
        if !rel.is_empty() {
            rel.push('/');
        }
        rel.push_str(part);
        dir.push(part);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() && !crate::isolation::is_link(&meta) => {}
            Ok(_) if removed_files.contains(rel.as_str()) => return Ok(()),
            Ok(_) => return Err(std::io::Error::new(std::io::ErrorKind::NotADirectory, "a workspace parent is no longer a directory")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn rewrite_dir_prefix(manifest: &mut Manifest, old_dir: &str, new_dir: &str) {
    let old_prefix = format!("{old_dir}/");
    manifest.dirs = std::mem::take(&mut manifest.dirs)
        .into_iter()
        .map(|dir| {
            if dir == old_dir {
                new_dir.to_owned()
            } else if let Some(rest) = dir.strip_prefix(&old_prefix) {
                format!("{new_dir}/{rest}")
            } else {
                dir
            }
        })
        .collect();
    manifest.files = std::mem::take(&mut manifest.files)
        .into_iter()
        .map(|(file, stamp)| {
            let file = if let Some(rest) = file.strip_prefix(&old_prefix) {
                format!("{new_dir}/{rest}")
            } else {
                file
            };
            (file, stamp)
        })
        .collect();
}

fn reconcile_aliases(workspace: &Path, base: &mut Manifest, returned: &Manifest, problems: &mut Vec<String>) -> HashSet<String> {
    let mut skip_files = HashSet::new();
    let mut new_dirs: Vec<&String> = returned.dirs.iter().filter(|dir| !base.dirs.contains(*dir)).collect();
    new_dirs.sort_by_key(|dir| dir.matches('/').count());
    for new_dir in new_dirs {
        let new_lower = new_dir.to_lowercase();
        let Some(old_dir) = base.dirs.iter().find(|dir| !returned.dirs.contains(*dir) && dir.to_lowercase() == new_lower).cloned() else {
            continue;
        };
        if let Err(error) = check_workspace_parents(workspace, &old_dir, &BTreeSet::new()) {
            problems.push(format!("{old_dir}: {error}"));
            continue;
        }
        if let Err(error) = check_workspace_parents(workspace, new_dir, &BTreeSet::new()) {
            problems.push(format!("{new_dir}: {error}"));
            continue;
        }
        let (old_path, new_path) = (workspace.join(&old_dir), workspace.join(new_dir));
        match std::fs::symlink_metadata(&old_path) {
            Ok(meta) if meta.is_dir() && !crate::isolation::is_link(&meta) => {
                if let Err(error) = std::fs::rename(&old_path, &new_path) {
                    problems.push(format!("{new_dir}: {error}"));
                } else {
                    rewrite_dir_prefix(base, &old_dir, new_dir);
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                rewrite_dir_prefix(base, &old_dir, new_dir);
            }
            Err(error) => problems.push(format!("{new_dir}: {error}")),
        }
    }

    let returned_lower: HashMap<String, &String> = returned
        .files
        .keys()
        .filter(|rel| !base.files.contains_key(*rel))
        .map(|rel| (rel.to_lowercase(), rel))
        .collect();
    let file_aliases: Vec<(String, String, Stamp)> = base
        .files
        .iter()
        .filter(|(rel, _)| !returned.files.contains_key(*rel))
        .filter_map(|(old_rel, &was)| {
            returned_lower.get(&old_rel.to_lowercase()).map(|&new_rel| (old_rel.clone(), new_rel.clone(), was))
        })
        .collect();
    for (old_rel, new_rel, was) in file_aliases {
        if let Err(error) = check_workspace_parents(workspace, &old_rel, &BTreeSet::new()) {
            problems.push(format!("{old_rel}: {error}"));
            skip_files.insert(new_rel);
            continue;
        }
        if let Err(error) = check_workspace_parents(workspace, &new_rel, &BTreeSet::new()) {
            problems.push(format!("{new_rel}: {error}"));
            skip_files.insert(new_rel);
            continue;
        }
        let (old_path, new_path) = (workspace.join(&old_rel), workspace.join(&new_rel));
        match stamp(&old_path) {
            Some(now) if now == was => {
                base.files.remove(&old_rel);
                if let Err(error) = std::fs::rename(&old_path, &new_path) {
                    problems.push(format!("{new_rel}: {error}"));
                    base.files.insert(new_rel, was);
                } else {
                    let current = stamp(&new_path).unwrap_or(was);
                    base.files.insert(new_rel, current);
                }
            }
            _ => {
                base.files.remove(&old_rel);
                problems.push(format!("{old_rel} changed on this machine during the run"));
                skip_files.insert(new_rel);
            }
        }
    }
    skip_files
}

fn dir_clears(root: &Path, rel: &str, removed_files: &BTreeSet<&str>, removed_dirs: &BTreeSet<&str>) -> bool {
    let Ok(entries) = std::fs::read_dir(root.join(rel)) else { return false };
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = format!("{rel}/{name}");
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { return false };
        if meta.is_dir() && !crate::isolation::is_link(&meta) {
            if !removed_dirs.contains(child.as_str()) || !dir_clears(root, &child, removed_files, removed_dirs) {
                return false;
            }
        } else if !removed_files.contains(child.as_str()) {
            return false;
        }
    }
    true
}

enum Action {
    RemoveFile,
    RemoveDir,
    CreateDir,
    MoveFile(PathBuf),
}

impl Action {
    fn apply(self, dst: &Path) -> std::io::Result<()> {
        match self {
            Self::RemoveFile => std::fs::remove_file(dst),
            Self::RemoveDir => {
                let _ = std::fs::remove_dir(dst);
                Ok(())
            }
            Self::CreateDir => std::fs::create_dir_all(dst),
            Self::MoveFile(src) => {
                if let Some(parent) = dst.parent().filter(|path| !path.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(src, dst)
            }
        }
    }
}

fn apply(workspace: &Path, staging: &Path, base: &Manifest, unchanged: &HashMap<String, u64>) -> Result<()> {
    let mut returned = manifest(staging, Limits { files: usize::MAX, bytes: u64::MAX })?;
    returned.files.extend(unchanged.iter().map(|(rel, len)| (rel.clone(), Stamp { len: *len, modified: None })));
    for rel in unchanged.keys() {
        returned.dirs.extend(rel.match_indices('/').map(|(index, _)| rel[..index].to_owned()));
    }
    let mut base = base.clone();
    let mut problems = Vec::new();
    let mut removed_files = BTreeSet::new();
    let mut removed_dirs = BTreeSet::new();
    let mut actions = Vec::new();
    let skip_files = if platform::CASE_ALIASES {
        reconcile_aliases(workspace, &mut base, &returned, &mut problems)
    } else {
        HashSet::new()
    };
    let checked = |rel: &str, removed: &BTreeSet<&str>, problems: &mut Vec<String>| {
        check_workspace_parents(workspace, rel, removed)
            .inspect_err(|error| problems.push(format!("{rel}: {error}"))).is_ok()
    };

    for (rel, was) in &base.files {
        if returned.files.contains_key(rel) || !checked(rel, &removed_files, &mut problems) { continue; }
        let dst = workspace.join(rel);
        match stamp(&dst) {
            Some(now) if now == *was => {
                removed_files.insert(rel.as_str());
                actions.push((rel, dst, Action::RemoveFile));
            }
            Some(_) => problems.push(format!("{rel} changed on this machine during the run")),
            None => {}
        }
    }

    let mut dropped: Vec<_> = base.dirs.difference(&returned.dirs).collect();
    dropped.sort_by_key(|rel| std::cmp::Reverse(rel.matches('/').count()));
    let dirs = dropped.into_iter().map(|rel| (rel, false)).chain(returned.dirs.iter().map(|rel| (rel, true)));
    for (rel, keep) in dirs {
        if !checked(rel, &removed_files, &mut problems) { continue; }
        let dst = workspace.join(rel);
        match std::fs::symlink_metadata(&dst) {
            Ok(meta) if meta.is_dir() && !crate::isolation::is_link(&meta) => {
                if keep { continue; }
                removed_dirs.insert(rel.as_str());
                if dir_clears(workspace, rel, &removed_files, &removed_dirs) {
                    actions.push((rel, dst, Action::RemoveDir));
                } else {
                    problems.push(format!("{rel} contains files that changed on this machine during the run"));
                }
            }
            Ok(_) if keep && removed_files.contains(rel.as_str()) => actions.push((rel, dst, Action::CreateDir)),
            Ok(_) => problems.push(format!("{rel} changed on this machine during the run")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if keep { actions.push((rel, dst, Action::CreateDir)); }
            }
            Err(error) => problems.push(format!("{rel}: {error}")),
        }
    }

    for rel in returned.files.keys() {
        if skip_files.contains(rel) {
            continue;
        }
        let (src, dst) = (staging.join(rel), workspace.join(rel));
        if unchanged.contains_key(rel) || same(&src, &dst) || !checked(rel, &removed_files, &mut problems) { continue; }
        if stamp(&dst) != base.files.get(rel).copied()
            || (std::fs::symlink_metadata(&dst).is_ok_and(|meta| meta.is_dir() && !crate::isolation::is_link(&meta))
                && !removed_dirs.contains(rel.as_str()))
        {
            problems.push(format!("{rel} changed on this machine during the run"));
        } else {
            actions.push((rel, dst, Action::MoveFile(src)));
        }
    }

    if !problems.is_empty() {
        return Err(omgui_util_api::error::err(Errc::Conflict, format!("isolation: no sandbox changes were applied, because these conflict with this machine: {}", problems.join("; "))));
    }

    for (rel, dst, action) in actions {
        if let Err(error) = action.apply(&dst) {
            problems.push(format!("{rel}: {error}"));
        }
    }
    if !problems.is_empty() {
        return Err(omgui_util_api::error::err(Errc::Conflict, format!("isolation: the other sandbox changes were applied, but these failed: {}", problems.join("; "))));
    }
    Ok(())
}

fn same_contents(data: &[u8], path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
    if meta.file_type().is_symlink() || meta.len() != data.len() as u64 {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else { return false };
    let mut reader = std::io::BufReader::new(file);
    let mut buf = [0u8; 64 << 10];
    for expected in data.chunks(buf.len()) {
        if reader.read_exact(&mut buf[..expected.len()]).is_err() || buf[..expected.len()] != *expected {
            return false;
        }
    }
    true
}

fn same(a: &Path, b: &Path) -> bool {
    let (Ok(am), Ok(bm)) = (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) else { return false };
    if am.file_type().is_symlink() || bm.file_type().is_symlink() {
        return match (std::fs::read_link(a), std::fs::read_link(b)) {
            (Ok(target_a), Ok(target_b)) => target_a == target_b,
            _ => false,
        };
    }
    if am.len() != bm.len() {
        return false;
    }
    let (Ok(ar), Ok(br)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let (mut ar, mut br) = (std::io::BufReader::new(ar), std::io::BufReader::new(br));
    let mut buf_a = [0u8; 64 << 10];
    let mut buf_b = [0u8; 64 << 10];
    let mut remaining = am.len();
    while remaining > 0 {
        let chunk = remaining.min(buf_a.len() as u64) as usize;
        if ar.read_exact(&mut buf_a[..chunk]).is_err() || br.read_exact(&mut buf_b[..chunk]).is_err() {
            return false;
        }
        if buf_a[..chunk] != buf_b[..chunk] {
            return false;
        }
        remaining -= chunk as u64;
    }
    true
}

#[cfg(test)]
mod tests;
