
#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub fn private_dir() -> std::fs::DirBuilder {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    builder
}

#[cfg(windows)]
pub fn private_dir() -> windows::PrivateDir {
    windows::PrivateDir::new()
}

#[cfg(not(any(unix, windows)))]
pub fn private_dir() -> std::fs::DirBuilder {
    std::fs::DirBuilder::new()
}

#[cfg(unix)]
pub(crate) fn file_identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
pub(crate) fn file_identity(meta: &std::fs::Metadata) -> (u64, u64) {
    let modified = meta.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |elapsed| elapsed.as_nanos() as u64);
    (meta.len(), modified)
}

const BASE_ENV: &[&str] = &[
    "HOME", "USER", "PATH", "LANG", "TERM", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR", "SystemRoot", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PATHEXT", "COMSPEC",
];
const WINDOWS_BASE_ENV: &[&str] = &[
    "SystemDrive", "ProgramData", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432",
    "CommonProgramFiles", "CommonProgramFiles(x86)", "HOMEDRIVE", "HOMEPATH",
];

pub fn base_environment(cmd: &mut tokio::process::Command) {
    cmd.env_clear();
    let windows: &[&str] = if cfg!(windows) { WINDOWS_BASE_ENV } else { &[] };
    for key in BASE_ENV.iter().chain(windows) {
        if let Some(value) = std::env::var_os(key) { cmd.env(key, value); }
    }
}

pub fn current_os() -> crate::qualification::Os {
    #[cfg(windows)]
    { crate::qualification::Os::Windows }
    #[cfg(target_os = "macos")]
    { crate::qualification::Os::Macos }
    #[cfg(target_os = "linux")]
    { crate::qualification::Os::Linux }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    { crate::qualification::Os::Other }
}

pub fn verify_private_dir(path: &std::path::Path, message: &str) -> omgui_util_api::error::Result<()> {
    #[cfg(not(windows))]
    if !std::fs::symlink_metadata(path)?.is_dir() {
        return Err(omgui_util_api::error::err(omgui_util_api::error::Errc::InvalidArgument, message));
    }
    #[cfg(windows)]
    let _ = (path, message);
    Ok(())
}
