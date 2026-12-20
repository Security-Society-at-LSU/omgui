//! Private-directory creation and Windows ACL/ancestry/reparse helpers shared by every harness crate.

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

const BASE_ENV: &[&str] = &[
    "HOME", "USER", "PATH", "LANG", "TERM", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR", "SystemRoot", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PATHEXT", "COMSPEC",
];
/// Windows system locations that compilers and their linkers need to resolve SDK and build-tool
/// paths (rustc infers the MSVC `link.exe` and Windows SDK from these).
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
