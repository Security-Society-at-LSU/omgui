pub mod provider;

use omgui_account_api::{McpServerSpec, McpTransport};
use omgui_util_api::error::{Errc, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const DEFAULT_TOOLS: &[&str] = &["read", "edit", "ast_grep", "ast_edit", "lsp", "debug"];
pub const SERVER_NAME: &str = "omp";

#[derive(Debug, Clone)]
pub struct OmpBridgeConfig {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
    pub tools: Vec<String>,
    pub config_overlays: Vec<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
}

impl OmpBridgeConfig {
    pub fn new(cwd: impl Into<PathBuf>, state_dir: impl Into<PathBuf>) -> Self {
        let tools = DEFAULT_TOOLS.iter().map(|tool| (*tool).to_owned()).collect();
        Self { program: "omp".into(), cwd: cwd.into(), state_dir: state_dir.into(), tools, config_overlays: Vec::new(), env: Vec::new() }
    }

    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let invalid = |msg: String| omgui_util_api::error::err(Errc::InvalidArgument, msg);
        let mut config = Self::new(PathBuf::new(), PathBuf::new());
        let (mut cwd, mut state) = (None, None);
        while let Some(flag) = args.next() {
            let value = args.next().ok_or_else(|| invalid(format!("{flag} needs a value")))?;
            match flag.as_str() {
                "--state-dir" => state = Some(value.into()),
                "--cwd" => cwd = Some(value.into()),
                "--omp" => config.program = value.into(),
                "--tools" => config.tools = value.split(',').map(str::to_owned).collect(),
                "--config" => config.config_overlays.push(value.into()),
                other => return Err(invalid(format!("unknown argument `{other}`"))),
            }
        }
        config.cwd = cwd.map_or_else(std::env::current_dir, Ok)?;
        config.state_dir = state.ok_or_else(|| invalid("--state-dir is required".into()))?;
        Ok(config)
    }

    pub fn session_spec(&self, program: &Path, prefix: &[&str]) -> McpServerSpec {
        let path = |p: &Path| p.to_string_lossy().into_owned();
        let mut args: Vec<_> = prefix.iter().map(|arg| (*arg).to_owned()).collect();
        args.extend(["--state-dir".into(), path(&self.state_dir), "--cwd".into(), path(&self.cwd)]);
        args.extend(["--omp".into(), path(&self.program), "--tools".into(), self.tools.join(",")]);
        for overlay in &self.config_overlays {
            args.extend(["--config".into(), path(overlay)]);
        }
        let env = self.env.iter().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
        McpServerSpec { name: SERVER_NAME.into(), transport: McpTransport::Stdio { command: path(program), args, env } }
    }
}
