use omgui_util_api::error::{Errc, Result, fail};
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
                    return fail(Errc::Rejected, found);
                }
            }
            Ok(())
        }
        Ok(_) => fail(Errc::Rejected, unsafe_dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn reject_project_rules(cwd: &Path, native_home: Option<&Path>) -> Result<()> {
    const FOUND: &str = "Restricted Codex delegation cannot load project exec-policy rules";
    const UNSAFE: &str = "Restricted Codex delegation cannot use an unsafe project rules directory";
    for ancestor in cwd.ancestors() {
        let codex = ancestor.join(".codex");
        if native_home.is_some_and(|home| same_path(&codex, home)) { continue; }
        match std::fs::symlink_metadata(&codex) {
            Ok(meta) if omgui_backend::platform::is_linked(&meta) => return fail(Errc::Rejected, UNSAFE),
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
        let rules = codex.join("rules");
        match std::fs::symlink_metadata(&rules) {
            Ok(meta) if omgui_backend::platform::is_linked(&meta) => return fail(Errc::Rejected, UNSAFE),
            Ok(_) => reject_rules(&rules, FOUND, UNSAFE)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || match (omgui_exec::paths::canonicalize(a), omgui_exec::paths::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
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
