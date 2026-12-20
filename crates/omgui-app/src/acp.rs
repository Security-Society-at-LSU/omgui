use omgui_harness_runtime::{Adapter, registry::HarnessEnv};
use std::{path::PathBuf, sync::Arc};

pub const BACKEND: omgui_harness_runtime::registry::Harness = omgui_harness_runtime::registry::Harness {
    id: omgui_acp::HARNESS,
    label: "ACP",
    icon: "harness.acp",
    program: "ACP agent (opencode or gemini from PATH)",
    executable: "",
    traits: omgui_harness_runtime::registry::PLAIN,
    build,
    account: |_| None,
};

const ACP_AGENTS: [(&str, &[&str]); 2] = [("opencode", &["acp"]), ("gemini", &["--experimental-acp"])];

static OPENCODE: omgui_acp::DelegatedAgent = omgui_acp::DelegatedAgent {
    agent: "opencode",
    caveat: omgui_harness_opencode::CAVEAT,
    min_isolation: omgui_harness_opencode::MIN_ISOLATION_VERSION,
    isolation_available: omgui_harness_opencode::isolation_available,
    refuse_startup: omgui_harness_opencode::refuse_startup_files,
    configure: |cmd, config| omgui_harness_opencode::configure_isolated(cmd, config).map(drop),
};

pub fn detected_acp_executable() -> Option<PathBuf> {
    ACP_AGENTS.iter().find_map(|(name, _)| omgui_exec::program::which(name))
}

fn build(_: &HarnessEnv, exe: Option<PathBuf>) -> Arc<dyn Adapter> {
    let (program, missing) = match exe.or_else(detected_acp_executable) {
        Some(program) => (program, None),
        None => {
            let names: Vec<_> = ACP_AGENTS.iter().map(|(name, _)| *name).collect();
            (PathBuf::from(ACP_AGENTS[0].0), Some(format!("no ACP agent on PATH (looked for {})", names.join(", "))))
        }
    };
    let args = program.file_stem().and_then(|name| name.to_str())
        .and_then(|name| ACP_AGENTS.iter().find_map(|(agent, args)| (*agent == name).then_some(*args)))
        .unwrap_or_default();
    let opencode = omgui_acp::acp_agent(&program) == Some("opencode");
    let mut adapter = omgui_engine::EngineAdapter::new(&omgui_acp::DIALECT, program);
    if opencode {
        adapter = adapter.with_hooks(&OPENCODE);
    }
    adapter.args = args.iter().map(|arg| (*arg).to_owned()).collect();
    adapter.missing = missing;
    Arc::new(adapter)
}
