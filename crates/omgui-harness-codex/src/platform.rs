use omgui_util_api::error::{Errc, Result};
use std::path::Path;
use tokio::process::Command;

pub(super) const SYSTEM_CONFIG: &str = "Restricted Codex delegation does not support system Codex configuration";

pub(super) fn unelevated_sandbox(cmd: &mut Command) {
    #[cfg(windows)]
    cmd.args(["-c", "windows.sandbox=\"unelevated\""]);
    #[cfg(not(windows))]
    let _ = cmd;
}

pub(super) fn reject_rules(rules: &Path, found: &'static str, unsafe_dir: &'static str) -> Result<()> {
    match std::fs::symlink_metadata(rules) {
        Ok(meta) if meta.is_dir() => {
            for entry in std::fs::read_dir(rules)? {
                if entry?.path().extension().is_some_and(|ext| ext == "rules") {
                    return omgui_util_api::error::fail(Errc::Rejected, found);
                }
            }
            Ok(())
        }
        Ok(_) => omgui_util_api::error::fail(Errc::Rejected, unsafe_dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn check_system_config() -> Result<()> {
    #[cfg(not(windows))]
    {
        omgui_backend::target::reject_existing("/etc/codex", Errc::Rejected, SYSTEM_CONFIG)
    }
    #[cfg(windows)]
    {
        use omgui_harness_runtime::platform::windows::{Hive, program_data, registry_value_exists};
        use omgui_util_api::error::fail;
        let Some(system_dir) = program_data().map(|base| base.join("OpenAI").join("Codex")) else {
            return fail(Errc::Rejected, "Cannot locate the system Codex configuration directory");
        };
        if omgui_harness_runtime::platform::windows::reparse_point(&system_dir) || omgui_harness_runtime::platform::windows::reparse_components(&system_dir) {
            return fail(Errc::Rejected, SYSTEM_CONFIG);
        }
        for entry in ["config.toml", "requirements.toml"] {
            omgui_backend::target::reject_existing(system_dir.join(entry), Errc::Rejected, SYSTEM_CONFIG)?;
        }
        reject_rules(&system_dir.join("rules"), SYSTEM_CONFIG, "Restricted Codex delegation cannot use an unsafe system rules directory")?;
        if registry_value_exists(Hive::LocalMachine, "SOFTWARE\\Policies\\OpenAI\\Codex", "RequirementsPath")? {
            return fail(Errc::Rejected, SYSTEM_CONFIG);
        }
        Ok(())
    }
}
