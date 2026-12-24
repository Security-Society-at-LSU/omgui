use omgui_base_api::delegation::AccessLevel;
use omgui_harness_api::{Availability, AvailabilityStatus};
use omgui_harness_runtime::{DelegationSupport, SessionConfig, platform, qualification};
use omgui_exec::exec;
use omgui_util_api::{LockExt, error::{Context, Errc, OrCode, Result, err, fail}};
use std::{fs, path::Path, sync::{Arc, Mutex}};
use tokio::process::Command;

#[derive(Clone, Debug, Default)]
pub enum ProbeState {
    #[default]
    Unprobed,
    Probed { version: String, profile: Option<qualification::Profile> },
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub struct Probe(Arc<Mutex<ProbeState>>);

pub fn probeable() -> bool {
    qualification::Os::current() != qualification::Os::Other
}

fn version_support(harness: &str, version: &str, native: impl Fn(&str, AccessLevel) -> Option<(String, AccessLevel)>) -> DelegationSupport {
    let version = version.trim_end_matches(['\r', '\n']);
    qualification::support(qualification::Os::current(), harness, None, Some(version), |level| native(version, level))
}

impl Probe {
    pub fn state(&self) -> ProbeState {
        self.0.locked().clone()
    }

    pub fn levels(&self) -> &'static [AccessLevel] {
        let ProbeState::Probed { profile: Some(profile), .. } = &*self.0.locked() else { return &[] };
        profile.target
    }

    pub fn support(&self, harness: &str, native: impl Fn(&str, AccessLevel) -> Option<(String, AccessLevel)>) -> DelegationSupport {
        match self.state() {
            ProbeState::Unprobed => DelegationSupport::unsupported("not probed"),
            ProbeState::Failed(reason) => DelegationSupport::unsupported(&reason),
            ProbeState::Probed { version, .. } => version_support(harness, &version, native),
        }
    }

    pub fn reason(&self, harness: &str, native: impl Fn(&str, AccessLevel) -> Option<(String, AccessLevel)>) -> Option<String> {
        match self.state() {
            ProbeState::Unprobed if probeable() => None,
            ProbeState::Unprobed => qualification::qualify(harness, None, "").unavailable().map(str::to_owned),
            ProbeState::Failed(reason) => Some(reason),
            ProbeState::Probed { version, .. } => version_support(harness, &version, native).reason(),
        }
    }

    pub async fn availability(&self, executable: &Path, harness: &str) -> Availability {
        self.probe(executable, harness, |_, error| error.to_string()).await
    }

    pub async fn probe(&self, executable: &Path, harness: &str, failure: impl Fn(&Path, &std::io::Error) -> String) -> Availability {
        let failed = |status, reason: String, executable| {
            *self.0.locked() = ProbeState::Failed(reason.clone());
            Availability { executable, ..Availability::unavailable(status, reason) }
        };
        let Some(exe) = omgui_exec::program::which(executable) else {
            return failed(AvailabilityStatus::NotInstalled, format!("`{}` not found", executable.display()), None);
        };
        match exec::probe_cli(&exe, &["--version"], Availability::PROBE_TIMEOUT).await {
            Ok(line) => {
                let version = line.trim_end_matches(['\r', '\n']).to_owned();
                let profile = qualification::qualify(harness, None, &version).available().cloned();
                *self.0.locked() = ProbeState::Probed { version, profile };
                Availability::ready(Some(exe), exec::parse_version(&line))
            }
            Err(error) => failed(AvailabilityStatus::Failed, failure(&exe, &error), Some(exe)),
        }
    }
}

async fn version_line(exe: &Path) -> Result<String> {
    let mut cmd = Command::new(exe);
    platform::base_environment(cmd.arg("--version"));
    let mut cmd = exec::track_job(cmd, "CLI version probe".into())?;
    let output = tokio::time::timeout(Availability::PROBE_TIMEOUT, exec::output(&mut cmd)).await
        .map_err(|_| err(Errc::Io, format!("`{}` didn't answer --version", exe.display())))??;
    if !output.status.success() { return fail(Errc::Io, format!("`{} --version` failed ({})", exe.display(), output.status)); }
    String::from_utf8(output.stdout).map_err(|_| err(Errc::Parse, "Invalid CLI version output"))
}

pub async fn prepare(config: &mut SessionConfig, default: &Path, harness: &str, native: impl Fn(&str, AccessLevel) -> Option<(String, AccessLevel)>) -> Result<()> {
    let Some(grant) = config.delegated_access else { return Ok(()) };
    let exe = omgui_exec::program::which(config.executable.as_deref().unwrap_or(default))
        .ok_or_else(|| err(Errc::NotFound, format!("{harness} executable not found")))?;
    let exe = std::path::absolute(exe)?;
    let version = version_line(&exe).await.or_code(Errc::Unsupported).context("target_access_unsupported")?;
    qualification::admit(&version_support(harness, &version, native), config, grant)?;
    let dir = config.private_dir.as_deref().filter(|dir| dir.is_absolute())
        .ok_or_else(|| err(Errc::InvalidArgument, "Delegated launch requires a private directory"))?;
    platform::private_dir().recursive(true).create(dir)?;
    platform::verify_private_dir(dir, "Unsafe delegated session directory")?;
    config.executable = Some(exe);
    config.env.clear();
    if grant != AccessLevel::Full {
        config.allowed_tools.clear();
        config.host_tools.clear();
        config.mcp_servers.clear();
    }
    Ok(())
}


pub fn unlinked(path: &Path, code: Errc, message: &'static str) -> Result<Option<fs::Metadata>> {
    let meta = omgui_fs::optional(fs::symlink_metadata(path))?;
    code.reject_if(meta.as_ref().is_some_and(omgui_fs::is_link), message)?;
    Ok(meta)
}

pub fn reject_existing(path: impl AsRef<Path>, code: Errc, message: &str) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => fail(code, message),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn isolate(cmd: &mut Command, config: &SessionConfig) {
    if config.delegated_access.is_none() { return; }
    platform::base_environment(cmd);
    let dir = config.private_dir.as_deref().expect("prepared delegated session");
    cmd.env("TMPDIR", dir).env("TMP", dir).env("TEMP", dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_harness_runtime::LevelStatus;

    #[cfg(windows)]
    #[test]
    fn isolated_environment_keeps_windows_toolchain_locations() {
        let mut cmd = Command::new("cmd");
        platform::base_environment(&mut cmd);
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
        assert_eq!(probe.reason("codex", |_, _| None), None, "a probe-able OS is not refused before probing");
        assert!(probe.support("codex", |_, _| None).0.iter().all(|status| matches!(status, LevelStatus::Unsupported { .. })));
        assert!(qualification::qualify_on(qualification::Os::Windows, "codex", None, "codex-cli 0.177.3").unavailable().is_some());
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[tokio::test]
    async fn a_replaced_cli_loses_its_grant_even_after_a_successful_probe() {
        let (dir, exe) = omgui_fs::testing::temporary_path("codex");
        let private = dir.path().join("child");
        let mut config = SessionConfig { delegated_access: Some(AccessLevel::Full), private_dir: Some(private.clone()), ..Default::default() };
        let probe = Probe::default();
        let shipped = if cfg!(windows) { "codex-cli 0.179.0" } else { "codex-cli 0.177.3" };
        let unlisted = if cfg!(windows) { "codex-cli 0.181.0" } else { "codex-cli 0.178.0" };
        let install = |version: &str| {
            #[cfg(windows)]
            {
                let mut name = exe.as_os_str().to_owned();
                name.push(".cmd");
                fs::write(std::path::PathBuf::from(name), format!(
                    "@echo off\r\nif \"%~1\"==\"--version\" echo {version}\r\n")).unwrap();
            }
            #[cfg(not(windows))]
            exec::write_executable(&exe, format!("#!/bin/sh\necho '{version}'\n")).unwrap();
        };
        install(shipped);
        assert!(probe.availability(&exe, "codex").await.is_ready());
        assert_eq!(probe.levels(), qualification::CODEX_TARGET);
        prepare(&mut config, &exe, "codex", |_, _| None).await.unwrap();
        #[cfg(windows)]
        let output = {
            let mut cmd = Command::new("cmd.exe");
            cmd.env("ANTHROPIC_API_KEY", "fixture").env("OPENAI_API_KEY", "fixture");
            isolate(&mut cmd, &config);
            cmd.args(["/d", "/c", "set"]).output().await.unwrap()
        };
        #[cfg(not(windows))]
        let output = {
            let mut cmd = Command::new("/bin/sh");
            cmd.env("ANTHROPIC_API_KEY", "fixture").env("OPENAI_API_KEY", "fixture").env("BASH_ENV", "fixture");
            isolate(&mut cmd, &config);
            cmd.args(["-c", "test -z \"${ANTHROPIC_API_KEY+x}${OPENAI_API_KEY+x}${BASH_ENV+x}\" && printf %s \"$TEMP:$TMP:$TMPDIR\""]).output().await.unwrap()
        };
        assert!(output.status.success());
        #[cfg(windows)]
        {
            let text = String::from_utf8_lossy(&output.stdout);
            let env: std::collections::BTreeMap<String, String> = text.lines()
                .filter_map(|line| line.split_once('=').map(|(key, value)| (key.to_ascii_uppercase(), value.trim_end_matches('\r').to_owned())))
                .collect();
            for key in ["ANTHROPIC_API_KEY", "OPENAI_API_KEY"] {
                assert!(!env.contains_key(key), "{key} is dropped");
            }
            for key in ["TEMP", "TMP", "TMPDIR"] {
                assert_eq!(env.get(key).map(String::as_str), private.to_str(), "{key} points at the private directory");
            }
        }
        #[cfg(not(windows))]
        assert_eq!(String::from_utf8_lossy(&output.stdout), format!("{0}:{0}:{0}", private.display()));
        install(unlisted);
        assert_eq!(prepare(&mut config, &exe, "codex", |_, _| None).await.unwrap_err().code, Errc::Unsupported);
        assert!(probe.availability(&exe, "codex").await.is_ready(), "ordinary sessions still work");
        assert!(probe.levels().is_empty());
        let unverified = |version: &str, level| Some((qualification::unverified_caveat("codex", version), level));
        assert_eq!(probe.reason("codex", unverified), None, "an unlisted valid version stays unverified, not unavailable");
    }
}
