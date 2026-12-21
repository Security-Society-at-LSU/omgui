use std::{fs, io::{self, Read}, path::{Path, PathBuf}};

use omgui_harness_api::LaunchReviewFile;
use omgui_util_api::error::{Errc, Error, Result, err};

pub fn review(cwd: &Path, project_files: &[&str]) -> Result<Vec<LaunchReviewFile>> {
    let mut files = Vec::new();
    visit(cwd, project_files, |level, path, meta| {
        files.push(LaunchReviewFile { level, content: content(&path, &meta)?, path });
        Ok(())
    })?;
    Ok(files)
}

pub fn visit(cwd: &Path, project_files: &[&str], mut found: impl FnMut(usize, PathBuf, fs::Metadata) -> Result<()>) -> Result<()> {
    if crate::platform::reparse_components(cwd) {
        return Err(special(cwd, true));
    }
    let cwd = omgui_exec::paths::canonicalize(cwd)?;
    fn parent(name: &str) -> Option<&Path> {
        Path::new(name).parent().filter(|dir| !dir.as_os_str().is_empty())
    }
    for (level, ancestor) in cwd.ancestors().enumerate() {
        for group in project_files.chunk_by(|a, b| parent(a) == parent(b)) {
            if let Some(dir) = parent(group[0]) && entry(&ancestor.join(dir), true)?.is_none() {
                continue;
            }
            for relative in group {
                let path = ancestor.join(relative);
                if let Some(meta) = entry(&path, false)? { found(level, path, meta)?; }
            }
        }
    }
    Ok(())
}

fn special(path: &Path, directory: bool) -> Error {
    let kind = if directory { "folder" } else { "file" };
    err(Errc::InvalidArgument, format!("{} isn't a plain {kind}; a delegated launch won't run a linked or special startup file", path.display()))
}

fn entry(path: &Path, directory: bool) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !crate::platform::is_linked(&meta) && (if directory { meta.is_dir() } else { meta.is_file() }) => Ok(Some(meta)),
        Ok(_) => Err(special(path, directory)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(err(Errc::Io, format!("{}: {e}", path.display()))),
    }
}


const REVIEW_LIMIT: u64 = 64 * 1024;

fn content(path: &Path, meta: &fs::Metadata) -> Result<String> {
    let too_large = |size: u64| err(Errc::InvalidArgument, format!("{} is {size} bytes; a startup file shown for approval must be at most 64 KiB", path.display()));
    if meta.len() > REVIEW_LIMIT { return Err(too_large(meta.len())); }
    let mut bytes = Vec::new();
    fs::File::open(path).and_then(|file| file.take(REVIEW_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|e| err(Errc::Io, format!("{}: {e}", path.display())))?;
    if bytes.len() as u64 > REVIEW_LIMIT { return Err(too_large(bytes.len() as u64)); }
    String::from_utf8(bytes).map_err(|_| err(Errc::Parse, format!("{} isn't valid UTF-8", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &[&str] = &[".claude/settings.json", ".claude/settings.local.json", ".mcp.json", ".codex/config.toml", ".codex/hooks.json"];

    #[test]
    fn startup_files_include_ancestors_and_exclude_context_files() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("project");
        fs::create_dir_all(cwd.join(".claude")).unwrap();
        fs::create_dir(root.path().join(".codex")).unwrap();
        for path in FILES.iter().copied().chain(["CLAUDE.md", "AGENTS.md"]) {
            let base = if path.starts_with(".codex/") { root.path() } else { &cwd };
            fs::write(base.join(path), path).unwrap();
        }
        let found = review(&cwd, FILES).unwrap();
        assert_eq!(found.iter().map(|file| (file.level, file.content.as_str())).collect::<Vec<_>>(), [
            (0, ".claude/settings.json"), (0, ".claude/settings.local.json"), (0, ".mcp.json"),
            (1, ".codex/config.toml"), (1, ".codex/hooks.json"),
        ]);
    }

    #[test]
    fn refuses_special_and_oversized_files_without_truncating() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(".mcp.json");
        fs::create_dir(&path).unwrap();
        assert_eq!(review(root.path(), FILES).unwrap_err().code, Errc::InvalidArgument);
        fs::remove_dir(&path).unwrap();
        let bytes = vec![b' '; REVIEW_LIMIT as usize + 1];
        fs::write(&path, &bytes[..REVIEW_LIMIT as usize]).unwrap();
        assert_eq!(review(root.path(), FILES).unwrap()[0].content.len(), REVIEW_LIMIT as usize);
        fs::write(&path, bytes).unwrap();
        assert!(review(root.path(), FILES).unwrap_err().message.contains("at most 64 KiB"));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn refuses_linked_settings_files_and_directories() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        let link = root.path().join(".claude");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("settings.json"), "{}").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&real).status().unwrap().success());
        assert!(review(root.path(), FILES).unwrap_err().message.contains("isn't a plain folder"));
        #[cfg(windows)]
        fs::remove_dir(&link).unwrap();
        #[cfg(unix)]
        {
            fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(real.join("settings.json"), root.path().join(".mcp.json")).unwrap();
            assert!(review(root.path(), FILES).unwrap_err().message.contains("isn't a plain file"));
        }
    }
}
