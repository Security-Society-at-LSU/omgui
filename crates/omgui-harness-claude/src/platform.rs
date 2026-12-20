use omgui_harness_runtime::SessionConfig;
use omgui_util_api::error::{Errc, Result};
use std::fs::{File, Metadata};
use std::io;
use std::path::{Path, PathBuf};

pub(super) fn check_managed_settings() -> Result<()> {
    #[cfg(not(windows))]
    {
        check_managed_settings_in(Path::new("/etc/claude-code"))
    }
    #[cfg(windows)]
    {
        use omgui_harness_runtime::platform::windows::{Hive, program_files, registry_value_exists};
        use omgui_util_api::error::fail;
        let Some(dir) = program_files().map(|base| base.join("ClaudeCode")) else {
            return fail(Errc::Unsupported, "Cannot locate the Claude Code managed settings directory");
        };
        if omgui_harness_runtime::platform::windows::reparse_point(&dir) || omgui_harness_runtime::platform::windows::reparse_components(&dir) {
            return fail(Errc::Unsupported, "Claude Code delegated launches do not support local managed settings");
        }
        check_managed_settings_in(&dir)?;
        if registry_value_exists(Hive::LocalMachine, "SOFTWARE\\Policies\\ClaudeCode", "Settings")?
            || registry_value_exists(Hive::CurrentUser, "SOFTWARE\\Policies\\ClaudeCode", "Settings")? {
            return fail(Errc::Unsupported, "Claude Code delegated launches do not support local managed settings");
        }
        Ok(())
    }
}

fn check_managed_settings_in(dir: &Path) -> Result<()> {
    for entry in ["managed-settings.json", "managed-settings.d", "managed-mcp.json"] {
        omgui_backend::target::reject_existing(dir.join(entry), Errc::Unsupported, "Claude Code delegated launches do not support local managed settings")?;
    }
    Ok(())
}

pub(crate) fn project_path(path: &Path) -> &Path {
    #[cfg(windows)]
    { omgui_exec::paths::simplify(path) }
    #[cfg(not(windows))]
    path
}

pub(crate) fn same_snapshot(before: &Metadata, after: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino(), before.ctime(), before.ctime_nsec()) != (after.dev(), after.ino(), after.ctime(), after.ctime_nsec()) {
            return false;
        }
    }
    before.len() == after.len() && before.modified().ok().zip(after.modified().ok()).is_some_and(|(a, b)| a == b)
}

#[cfg(unix)]
pub(crate) fn task_directory(config: &SessionConfig) -> Option<PathBuf> {
    let env = |key| config.env.get(key).map(std::ffi::OsString::from).or_else(|| std::env::var_os(key));
    let configured = env("CLAUDE_CODE_TMPDIR").and_then(|value| {
        let text = value.to_string_lossy();
        (!text.trim().is_empty()).then(|| PathBuf::from(text.trim()))
    });
    let base = if config.delegated_access.is_some() { config.private_dir.clone()? } else { configured.or_else(|| {
        (!cfg!(target_os = "macos")).then(|| {
            ["TMPDIR", "TMP", "TEMP"].into_iter().filter_map(env).find(|value| !value.is_empty()).map(PathBuf::from)
        }).flatten()
    }).unwrap_or_else(|| PathBuf::from("/tmp")) };
    let uid = unsafe { libc::getuid() };
    Some(config.cwd.join(base).join(format!("claude-{uid}")))
}

#[cfg(not(unix))]
pub(crate) fn task_directory(_: &SessionConfig) -> Option<PathBuf> { None }

#[cfg(unix)]
pub(crate) fn owned_directory(path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path)?;
    Ok(metadata.is_dir() && metadata.uid() == unsafe { libc::getuid() })
}

#[cfg(not(unix))]
pub(crate) fn owned_directory(_path: &Path) -> io::Result<bool> { Ok(false) }

#[cfg(unix)]
pub(crate) fn open_output(path: &Path) -> io::Result<(File, Metadata, u64, u64)> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if path.canonicalize()? != path {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() { return Err(io::ErrorKind::InvalidInput.into()) }
    let (device, inode) = (meta.dev(), meta.ino());
    Ok((file, meta, device, inode))
}

#[cfg(not(unix))]
pub(crate) fn open_output(_: &Path) -> io::Result<(File, Metadata, u64, u64)> { Err(io::ErrorKind::Unsupported.into()) }
