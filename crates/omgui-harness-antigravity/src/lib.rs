use omgui_backend::account_support::cli::CliLogin;
use omgui_acp::{self as acp, AcpMapper};
use omgui_engine::{Dialect, Start};
use omgui_rpc::rpc::{Inbound, RpcError, StdioRpc};
use async_trait::async_trait;
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_api::{Availability, LaunchReviewFile, unsupported};
use omgui_harness_runtime::{DelegationSupport, SessionConfig, qualification};
use omgui_account_api::{CommandSpec, LoginKind, ModelSettings, SignInMethod, SignInState};
use omgui_account_api::ports::{AccountFuture, HarnessAccount};
use omgui_harness_runtime::registry::Login;
use omgui_util_api::error::{Errc, Error, Result, fail};
use omgui_workload::{Owner, track_tokio};
use serde_json::{Value as Json, json};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

pub mod policy;
pub use policy::{BREAKOUT_CHARS, SUSPICIOUS_CHARS, append_delegated_tool_rules};
mod rate;
pub mod usage;

pub use rate::{RateGuard, default_dir};

pub const HARNESS: &str = "antigravity";
pub const EXECUTABLE: &str = "agy";
pub const APPROVAL_MODES: &[&str] = &["default", "accept-edits", "auto"];
pub(crate) const AUTH_REQUIRED: &str = "-32000";

pub static DIALECT: Dialect<AcpMapper> = Dialect {
    harness: HARNESS,
    launch,
    approval_mode: |m, ceiling| if ceiling { m.caller_mode().map(str::to_owned) } else { m.mode_id().map(str::to_owned) },
    qualify: Some(qualify),
    support: Some(support_info),
    launch_review,
    new_mapper: |root, config| Ok((acp::DIALECT.new_mapper)(root, config)?.with_agent(config, Session::start(config))),
    resume_mapper: |dom, config| Ok((acp::DIALECT.resume_mapper)(dom, config)?.with_agent(config, Session::start(config))),
    ..acp::DIALECT
};

const SETTINGS_FOLDER: &str = "omgui-delegated";
const SETTINGS: &str = r#"{"toolPermission":"strict"}"#;

fn launch(command: &mut Command, config: &SessionConfig, start: &Start<'_>) -> Result<()> {
    acp::check_launch(config, start)?;
    command.arg("acp").env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    if config.delegated_access.is_none() {
        return Ok(());
    }
    let Some(private) = &config.private_dir else {
        return fail(Errc::Unsupported, "target_access_unsupported: a delegated Antigravity session needs a private folder");
    };
    if config.delegated_access == Some(AccessLevel::ReadOnly) {
        check_read_only_startup(&config.cwd)?;
    } else if matches!(start, Start::Resume(_)) && !matches!(launch_review(&config.cwd), Ok(files) if files.is_empty()) {
        return fail(Errc::Unsupported, "launch_review_required: this folder has Antigravity startup files; start a new delegation to review them");
    }
    let gemini = private.join("gemini");
    omgui_fs::write_atomic(&gemini.join(SETTINGS_FOLDER).join("settings.json"), SETTINGS.as_bytes(), None)?;
    let tmp = private.join("tmp");
    remove_dir(&tmp)?;
    std::fs::create_dir_all(&tmp)?;
    command.arg("--gemini-dir").arg(&gemini).arg("--app-data-dir").arg(SETTINGS_FOLDER);
    command.env("TEMP", &tmp).env("TMP", &tmp).env("TMPDIR", &tmp).env_remove("GEMINI_API_KEY").env_remove("GOOGLE_API_KEY");
    Ok(())
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

const STARTUP_FILES: &[&str] = &[".agents/hooks.json", ".agents/mcp_config.json"];

pub fn launch_review(cwd: &Path) -> Result<Vec<LaunchReviewFile>> {
    omgui_backend::launch_review::review(cwd, STARTUP_FILES)
}

pub fn check_read_only_startup(cwd: &Path) -> Result<()> {
    omgui_backend::launch_review::visit(cwd, STARTUP_FILES, |_, _, _|
        fail(Errc::Unsupported, "read_only_startup_files: Antigravity runs repository hooks and MCP servers without asking"))
}

pub(crate) fn check_version(version: Option<&str>, delegated: bool) -> Result<()> {
    if !delegated {
        let mut parts = version.unwrap_or_default().split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse::<u64>().ok());
        if let (Some(major), Some(minor), Some(patch)) = (parts.next(), parts.next(), parts.next()) && (major, minor, patch) < (1, 5, 1) {
            return fail(Errc::Unsupported, "Update agy to 1.5.1 or newer to use Antigravity");
        }
        return Ok(());
    }
    let unverified = || omgui_util_api::error::err(Errc::Unsupported, format!("Couldn't verify the agy version; delegating tasks to Antigravity needs agy {} or newer", version_text(DELEGATED_MIN)));
    let Some(found) = version.and_then(qualification::parse_version) else { return Err(unverified()) };
    if found < DELEGATED_MIN {
        return fail(Errc::Unsupported, format!("Update agy to {} or newer to delegate tasks to Antigravity", version_text(DELEGATED_MIN)));
    }
    Ok(())
}

const DELEGATED_MIN: (u64, u64, u64) = (1, 5, 25);

pub fn support(os: qualification::Os, version: &str) -> DelegationSupport {
    let delegable = qualification::parse_version(version).is_some_and(|found| found >= DELEGATED_MIN);
    let os_name = qualification::display_os(os);
    qualification::support(os, HARNESS, None, Some(version), |level| {
        if !delegable { return None; }
        Some(match level {
            AccessLevel::Full => (format!("Antigravity {version} on {os_name}: native auto mode may run commands beyond OMGUI's allowlist; not verified"), AccessLevel::Full),
            _ => (format!("Antigravity {version} on {os_name}: delegated enforcement not verified"), level),
        })
    })
}

fn support_info(_: &Path, info: &Json) -> DelegationSupport {
    support(qualification::Os::current(), info["version"].as_str().unwrap_or_default())
}

pub(crate) fn usage_verified(version: &str) -> bool {
    qualification::qualify("antigravity", None, version).available().is_some_and(|profile| profile.usage)
}

fn verified(version: &str) -> bool {
    qualification::qualify(HARNESS, None, version).available().is_some_and(|profile| profile.auto_approval)
}

fn version_text((major, minor, patch): (u64, u64, u64)) -> String {
    format!("{major}.{minor}.{patch}")
}

fn qualify(_: &Path, info: &Json) -> qualification::Qualification {
    qualification::qualify(HARNESS, None, info["version"].as_str().unwrap_or_default())
}

#[cfg(test)]
mod version_tests {
    use super::*;
    use omgui_harness_runtime::LevelStatus;

    #[test]
    fn delegation_and_automatic_approval_have_different_boundaries() {
        for (version, delegated, automatic) in [
            (None, false, false),
            (Some("1.5.24"), false, false),
            (Some("1.5.25"), true, true),
            (Some("1.5.99"), true, true),
            (Some("1.5.18446744073709551615"), true, true),
            (Some("agy_acp_server_1.5.25+build.7"), true, true),
            (Some(" v1.5.26 "), true, true),
            (Some("1.6.0"), true, false),
            (Some("1.6.0+build.7"), true, false),
            (Some("agy_acp_server_1.6.0"), true, false),
            (Some("1.6.1+build"), true, false),
            (Some("1.6.4+build"), true, false),
            (Some("1.6.2"), true, false),
            (Some("1.6.3"), true, false),
            (Some("1.6.5"), true, false),
            (Some("2.0.0"), true, false),
        ] {
            assert_eq!(check_version(version, true).is_ok(), delegated, "{version:?}");
            assert_eq!(version.is_some_and(verified), automatic, "{version:?}");
            assert_eq!(version.is_some_and(usage_verified), automatic, "{version:?}");
        }
        assert!(check_version(Some("1.6.4"), true).is_ok(), "1.6.4 is delegable on every OS");
        for os in [qualification::Os::Windows, qualification::Os::Linux] {
            let support = support(os, "1.6.4");
            assert_eq!(support.status(AccessLevel::ReadOnly), &LevelStatus::Verified, "{os:?}");
            assert_eq!(support.admit(AccessLevel::Full, false).unwrap(), None, "{os:?}");
        }
        for os in [qualification::Os::Macos, qualification::Os::Other] {
            assert!(qualification::qualify_on(os, HARNESS, None, "1.6.4").available().is_none(), "{os:?}");
            for level in AccessLevel::ALL {
                assert!(!matches!(support(os, "1.6.4").status(level), LevelStatus::Verified), "{os:?} {level:?}");
            }
        }
        let qualified = matches!(qualification::Os::current(), qualification::Os::Windows | qualification::Os::Linux);
        assert_eq!(verified("1.6.4"), qualified, "1.6.4 policy qualification follows the current OS");
        assert_eq!(usage_verified("1.6.4"), qualified, "1.6.4 usage qualification follows the current OS");
    }

    #[test]
    fn padded_versions_are_never_verified() {
        for version in [" 1.6.4", "1.6.4 "] {
            assert!(!verified(version) && !usage_verified(version), "{version:?}");
            for level in AccessLevel::ALL {
                assert!(!matches!(support(qualification::Os::Windows, version).status(level), LevelStatus::Verified), "{version:?} {level:?}");
            }
        }
    }

    #[test]
    fn ambiguous_versions_cannot_arm_the_policy() {
        for version in [
            "unknown1.5.25", "1.5.025", "01.5.25", "1.05.25", "1.5.25-rc.1", "1.5.25.0",
            "1.5.25+", "1.5.25+build.", "1.5.25+a..b", "1.5.18446744073709551616",
            "1.6.0-rc.1", "1.6.0-beta.1",
        ] {
            assert!(check_version(Some(version), true).is_err(), "{version}");
            assert!(!verified(version) && !usage_verified(version), "{version}");
        }
    }
}

pub(crate) fn sign_in_error() -> Error {
    omgui_util_api::error::err(Errc::Rejected, "Sign in to Antigravity through Models → Sign in or run `agy acp --login`")
}

#[derive(Clone, Debug)]
pub struct Antigravity {
    program: PathBuf,
}

impl Antigravity {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into() }
    }

    async fn probe(&self) -> omgui_rpc::rpc::Result<SignInState> {
        let command = omgui_backend::account_support::process::command(&CommandSpec::new(&self.program, ["acp"]));
        let command = track_tokio(command, Owner::Job("Antigravity sign-in status".into())).map_err(RpcError::Io)?;
        let rpc = StdioRpc::spawn(command, DIALECT.framing, Arc::new(StatusProbe))?;
        let query = async {
            rpc.request("initialize", acp::initialize_params(json!({}))).await?;
            match rpc.request("session/list", json!({})).await {
                Ok(_) => Ok(SignInState::SignedIn { method: SignInMethod::Other("unknown".into()), account: None }),
                Err(err) if err.code() == Some(AUTH_REQUIRED) => Ok(SignInState::SignedOut),
                Err(err) => Err(err),
            }
        };
        let state = tokio::time::timeout(Availability::PROBE_TIMEOUT, query).await;
        rpc.shutdown(Duration::ZERO).await;
        state.map_err(|_| RpcError::StartTimeout(Availability::PROBE_TIMEOUT))?
    }
}

struct StatusProbe;

#[async_trait]
impl Inbound for StatusProbe {
    async fn on_notification(&self, _: &str, _: Json) {}
    async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
}

impl HarnessAccount<Login> for Antigravity {
    fn id(&self) -> &'static str {
        HARNESS
    }

    fn name(&self) -> &'static str {
        BACKEND.label
    }

    fn sign_in_state(&self) -> AccountFuture<'_, SignInState> {
        Box::pin(async move {
            match self.probe().await {
                Ok(state) => state,
                Err(err) => SignInState::Unknown { reason: format!("cannot check Antigravity sign-in: {err}") },
            }
        })
    }

    fn login(&self, kind: LoginKind) -> Result<Box<Login>> {
        Errc::Unsupported.reject_if(kind != LoginKind::Browser,
            "Antigravity supports browser login only")?;
        Ok(Box::new(CliLogin { command: CommandSpec::new(&self.program, ["acp", "--login"]) }))
    }

    fn logout_command(&self) -> Option<CommandSpec> {
        None
    }

    fn efforts(&self) -> &'static [&'static str] {
        &[]
    }

    fn config_path(&self) -> Option<PathBuf> {
        None
    }

    fn read_model(&self) -> Result<ModelSettings> {
        Err(unsupported(HARNESS, "model settings"))
    }

    fn write_model(&self, _: &ModelSettings) -> Result<()> {
        Err(unsupported(HARNESS, "model settings"))
    }
}

pub const BACKEND: omgui_harness_runtime::registry::Harness = omgui_harness_runtime::registry::Harness {
    id: HARNESS,
    label: "Antigravity",
    icon: "harness.antigravity",
    program: "agy (from PATH)",
    executable: EXECUTABLE,
    traits: omgui_account_api::HarnessTraits { approval_modes: APPROVAL_MODES, ..omgui_harness_runtime::registry::PLAIN },
    build: |env, exe| {
        let adapter = omgui_engine::EngineAdapter::new(&DIALECT, exe.unwrap_or_else(|| EXECUTABLE.into()));
        if env.agy_rate_dir.as_os_str().is_empty() {
            return Arc::new(adapter);
        }
        Arc::new(adapter.with_guard(Arc::new(RateGuard::new(env.agy_rate_dir.clone()))))
    },
    account: |exe| Some(Arc::new(Antigravity::new(exe.unwrap_or_else(|| EXECUTABLE.into())))),
};

mod platform;
mod external_usage;
#[cfg(test)]
mod turn_tests;

use omgui_acp::agent::{Agent, Decision, PolicyRequest, Profile};
use policy::Policy;

struct Session {
    policy: Policy,
    verified: bool,
    usage: Option<usage::Recorder>,
}

impl Session {
    fn start(config: &SessionConfig) -> Box<Self> {
        Box::new(Self { policy: Policy::before_setup(config), verified: false, usage: usage::Recorder::for_config(config) })
    }
}

impl Agent for Session {
    fn profile(&self) -> &'static Profile {
        &Profile {
            harness: HARNESS,
            label: BACKEND.label,
            approval_modes: APPROVAL_MODES,
            policy_name: "antigravity-policy",
            startup_error: |stage, error| {
                if error.code() == Some(AUTH_REQUIRED) { sign_in_error() }
                else { omgui_rpc::rpc::startup_error(BACKEND.label, stage, error) }
            },
            check_read_only: check_read_only_startup,
        }
    }

    fn initialize(&mut self, config: &SessionConfig, version: Option<&str>) -> Result<Option<String>> {
        let delegated = config.delegated_access.is_some();
        check_version(version, delegated)?;
        self.verified = delegated && version.is_some_and(verified);
        if let Some(usage) = &mut self.usage { usage.set_version(version); }
        Ok(None)
    }

    fn ready(&mut self, config: &SessionConfig, default_mode: bool) -> Result<()> {
        if self.verified {
            if default_mode {
                self.policy = Policy::for_config(config);
            } else if self.policy.is_read_only() {
                return fail(Errc::Unsupported, "target_access_unsupported: could not establish default mode for a read-only Antigravity session");
            }
        }
        Ok(())
    }

    fn permission(&self, root: &Path, request: Option<&PolicyRequest<'_>>) -> Decision {
        match request {
            Some(request) => self.policy.classify(root, request),
            None => self.policy.unverified_request(),
        }
    }

    fn turn_end(&mut self, conversation: Option<&str>, model: Option<&str>) {
        if let Some(usage) = &mut self.usage { usage.turn_end(conversation, model); }
    }
}
