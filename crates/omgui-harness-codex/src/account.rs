use omgui_backend::account_support::{cli::CliLogin, configdoc::{TomlDoc, ModelFields}, process};
use omgui_account_api::{CommandSpec, LoginKind, ModelSettings, SignInMethod, SignInState};
use omgui_account_api::ports::{AccountFuture, HarnessAccount};
use omgui_harness_runtime::registry::Login;
use omgui_util_api::error::{Errc, Result, fail};
use std::path::PathBuf;

const EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh"];
const MODEL: ModelFields = ModelFields { effort_key: "model_reasoning_effort", efforts: EFFORTS, default_model: None };

#[derive(Clone, Debug)]
pub struct Codex {
    pub program: PathBuf,
    pub config_path: PathBuf,
}

impl Codex {
    pub fn new(program: impl Into<PathBuf>, config_path: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), config_path: config_path.into() }
    }
}

fn sign_in_state(code: Option<i32>, stdout: &str) -> SignInState {
    let lower = stdout.to_ascii_lowercase();
    let method = match () {
        _ if lower.contains("chatgpt") => SignInMethod::Subscription,
        _ if lower.contains("api key") => SignInMethod::ApiKey,
        _ => SignInMethod::Other("unknown".into()),
    };
    match code {
        Some(1) => SignInState::SignedOut,
        Some(0) => SignInState::SignedIn { method, account: None },
        _ => SignInState::Unknown { reason: "codex login status did not complete successfully".into() },
    }
}

impl HarnessAccount<Login> for Codex {
    fn id(&self) -> &'static str {
        super::HARNESS
    }

    fn name(&self) -> &'static str {
        crate::BACKEND.label
    }

    fn sign_in_state(&self) -> AccountFuture<'_, SignInState> {
        Box::pin(async move {
            match process::output(&CommandSpec::new(&self.program, ["login", "status"])).await {
                Ok(out) => sign_in_state(out.code, &out.stdout),
                Err(_) => SignInState::Unknown { reason: "codex login status could not run".into() },
            }
        })
    }

    fn login(&self, kind: LoginKind) -> Result<Box<Login>> {
        let args: &[&str] = match kind {
            LoginKind::Browser => &["login"],
            LoginKind::DeviceCode => &["login", "--device-auth"],
            _ => return fail(Errc::Unsupported, "Codex supports browser and device-code login"),
        };
        Ok(Box::new(CliLogin { command: CommandSpec::new(&self.program, args.iter().copied()) }))
    }

    fn logout_command(&self) -> Option<CommandSpec> {
        Some(CommandSpec::new(&self.program, ["logout"]))
    }

    fn efforts(&self) -> &'static [&'static str] {
        EFFORTS
    }

    fn config_path(&self) -> Option<PathBuf> {
        Some(self.config_path.clone())
    }

    fn read_model(&self) -> Result<ModelSettings> {
        MODEL.read::<TomlDoc>(&self.config_path)
    }

    fn write_model(&self, settings: &ModelSettings) -> Result<()> {
        MODEL.write::<TomlDoc>(&self.config_path, settings)
    }
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
