use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Availability, AvailabilityStatus, SessionConfig};
use omgui_util::{exec, workload};
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};
use std::{path::Path, sync::{Arc, Mutex}};
use tokio::process::Command;

#[derive(Clone, Debug, Default)]
enum ProbeState {
    #[default]
    Unprobed,
    Qualified(crate::qualification::Profile),
    Unqualified(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Probe(Arc<Mutex<ProbeState>>);

impl Probe {
    pub(crate) fn levels(&self) -> &'static [AccessLevel] {
        match &*self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            ProbeState::Qualified(profile) => profile.target,
            _ => &[],
        }
    }

    /// Why this harness cannot be delegated to, when known: a failed probe or an OS with no profile.
    pub(crate) fn reason(&self, harness: &str) -> Option<String> {
        match &*self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            ProbeState::Qualified(_) => None,
            ProbeState::Unqualified(reason) => Some(reason.clone()),
            ProbeState::Unprobed if !crate::qualification::supported(harness, None) =>
                crate::qualification::qualify(harness, None, "").unavailable().map(str::to_owned),
            ProbeState::Unprobed => None,
        }
    }

    pub(crate) async fn availability(&self, executable: &Path, harness: &str) -> Availability {
        let Some(exe) = exec::which(executable) else {
            let reason = format!("`{}` not found", executable.display());
            *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = ProbeState::Unqualified(reason.clone());
            return Availability::unavailable(AvailabilityStatus::NotInstalled, reason);
        };
        let version = exec::probe_cli(&exe, &["--version"], Availability::PROBE_TIMEOUT).await;
        let state = match &version {
            Ok(line) => match crate::qualification::qualify(harness, None, line) {
                crate::qualification::Qualification::Available(profile) => ProbeState::Qualified(profile),
                crate::qualification::Qualification::Unavailable(reason) => ProbeState::Unqualified(reason),
            },
            Err(error) => ProbeState::Unqualified(error.to_string()),
        };
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = state;
        match version {
            Ok(line) => Availability::ready(Some(exe), exec::parse_version(&line)),
            Err(error) => Availability { executable: Some(exe), ..Availability::unavailable(AvailabilityStatus::Failed, error.to_string()) },
        }
    }
}

async fn version_line(exe: &Path) -> Result<String> {
    let mut cmd = Command::new(exe);
    base_environment(&mut cmd);
    cmd.arg("--version");
    let mut cmd = workload::track_tokio(cmd, workload::Owner::Job("CLI version probe".into()))?;
    let output = tokio::time::timeout(Availability::PROBE_TIMEOUT, exec::output(&mut cmd)).await
        .map_err(|_| omgui_util::error::err(Errc::Io, format!("`{}` didn't answer --version", exe.display())))??;
    if !output.status.success() { return fail(Errc::Io, format!("`{} --version` failed ({})", exe.display(), output.status)); }
    String::from_utf8(output.stdout).map_err(|_| omgui_util::error::err(Errc::Parse, "Invalid CLI version output"))
}

pub(crate) async fn prepare(config: &mut SessionConfig, default: &Path, harness: &str) -> Result<Option<crate::qualification::Profile>> {
    let Some(grant) = config.delegated_access else { return Ok(None) };
    if !crate::qualification::supported(harness, None) {
        let reason = crate::qualification::qualify(harness, None, "").unavailable().map(str::to_owned);
        return fail(Errc::Unsupported, reason.unwrap_or_else(|| "target_access_unsupported".into()));
    }
    let exe = exec::which(config.executable.as_deref().unwrap_or(default))
        .ok_or_else(|| omgui_util::error::err(Errc::NotFound, format!("{harness} executable not found")))?;
    let exe = std::path::absolute(exe)?;
    let profile = match crate::qualification::qualify(harness, None, &version_line(&exe).await?) {
        crate::qualification::Qualification::Available(profile) => profile,
        crate::qualification::Qualification::Unavailable(reason) => return fail(Errc::Unsupported, reason),
    };
    if !profile.target.contains(&grant) { return fail(Errc::Unsupported, "target_access_unsupported"); }
    let dir = config.private_dir.as_deref().filter(|dir| dir.is_absolute())
        .ok_or_else(|| omgui_util::error::err(Errc::InvalidArgument, "Delegated launch requires a private directory"))?;
    let mut builder = crate::platform::private_dir();
    builder.recursive(true).create(dir)?;
    unsafe_private_dir(dir)?;
    config.executable = Some(exe);
    config.env.clear();
    if grant != AccessLevel::Full {
        config.allowed_tools.clear();
        config.host_tools.clear();
        config.mcp_servers.clear();
    }
    Ok(Some(profile))
}

fn unsafe_private_dir(dir: &Path) -> Result<()> {
    #[cfg(windows)]
    crate::platform::windows::check_private_dir(dir)?;
    #[cfg(not(windows))]
    if !std::fs::symlink_metadata(dir)?.is_dir() { return fail(Errc::InvalidArgument, "Unsafe delegated session directory"); }
    Ok(())
}

const BASE_ENV: &[&str] = &[
    "HOME", "USER", "PATH", "LANG", "TERM", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR", "SystemRoot", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "PATHEXT", "COMSPEC",
];
/// Windows system locations that compilers and their linkers need to resolve SDK and build-tool
/// paths (rustc infers the MSVC `link.exe` and Windows SDK from these).
#[cfg(windows)]
const WINDOWS_BASE_ENV: &[&str] = &[
    "SystemDrive", "ProgramData", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432",
    "CommonProgramFiles", "CommonProgramFiles(x86)", "HOMEDRIVE", "HOMEPATH",
];

pub(crate) fn base_environment(cmd: &mut Command) {
    cmd.env_clear();
    #[cfg(windows)]
    for key in BASE_ENV.iter().chain(WINDOWS_BASE_ENV) {
        if let Some(value) = std::env::var_os(key) { cmd.env(key, value); }
    }
    #[cfg(not(windows))]
    for key in BASE_ENV {
        if let Some(value) = std::env::var_os(key) { cmd.env(key, value); }
    }
}

pub(crate) fn isolate(cmd: &mut Command, config: &SessionConfig) {
    if config.delegated_access.is_none() { return; }
    base_environment(cmd);
    let dir = config.private_dir.as_deref().expect("prepared delegated session");
    cmd.env("TMPDIR", dir).env("TMP", dir).env("TEMP", dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qualification::{Os, qualify_on};

    #[cfg(windows)]
    #[test]
    fn isolated_environment_keeps_windows_toolchain_locations() {
        let mut cmd = Command::new("cmd");
        base_environment(&mut cmd);
        let env: std::collections::HashMap<_, _> = cmd.as_std().get_envs().collect();
        for key in ["SystemDrive", "ProgramData", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432",
            "CommonProgramFiles", "CommonProgramFiles(x86)", "HOMEDRIVE", "HOMEPATH"] {
            if std::env::var_os(key).is_some() {
                assert!(env.contains_key(std::ffi::OsStr::new(key)), "{key} is retained");
            }
        }
        assert!(env.contains_key(std::ffi::OsStr::new("SystemRoot")));
        assert!(!env.contains_key(std::ffi::OsStr::new("OPENAI_API_KEY")));
    }

    #[test]
    fn an_unprobed_os_target_has_no_levels_and_explains_why() {
        let probe = Probe::default();
        assert!(probe.levels().is_empty());
        #[cfg(target_os = "linux")]
        assert_eq!(probe.reason("codex"), None);
        #[cfg(not(target_os = "linux"))]
        assert!(probe.reason("codex").is_some_and(|reason| reason.contains("has not been qualified for delegated access")));
        assert!(qualify_on(Os::Windows, "codex", None, "codex-cli 0.177.3").unavailable().is_some());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_replaced_cli_loses_its_grant_even_after_a_successful_probe() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("codex");
        let private = dir.path().join("child");
        let mut config = SessionConfig { delegated_access: Some(AccessLevel::Full), private_dir: Some(private.clone()), ..Default::default() };
        let probe = Probe::default();
        exec::write_executable(&exe, "#!/bin/sh\necho 'codex-cli 0.177.3'\n").unwrap();
        assert!(probe.availability(&exe, "codex").await.is_ready());
        let levels = probe.levels();
        assert_eq!(levels, crate::qualification::CODEX_TARGET);
        assert!(prepare(&mut config, &exe, "codex").await.unwrap().is_some());
        let mut cmd = Command::new("/bin/sh");
        cmd.env("ANTHROPIC_API_KEY", "fixture").env("OPENAI_API_KEY", "fixture").env("BASH_ENV", "fixture");
        isolate(&mut cmd, &config);
        let output = cmd.args(["-c", "test -z \"${ANTHROPIC_API_KEY+x}${OPENAI_API_KEY+x}${BASH_ENV+x}\" && printf %s \"$TMPDIR\""]).output().await.unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, private.as_os_str().as_encoded_bytes());
        exec::write_executable(&exe, "#!/bin/sh\necho 'codex-cli 0.178.0'\n").unwrap();
        assert_eq!(prepare(&mut config, &exe, "codex").await.unwrap_err().code, Errc::Unsupported);
        assert!(probe.availability(&exe, "codex").await.is_ready(), "ordinary sessions still work");
        assert!(probe.levels().is_empty());
        assert_eq!(probe.reason("codex").as_deref(), Some("Codex codex-cli 0.178.0 on Linux has not been qualified for delegated access"));
    }
}
