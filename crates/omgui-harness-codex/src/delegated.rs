use super::{permission::{self, Preset}, str_at};
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_runtime::SessionConfig;
use omgui_harness_runtime::delegation::mode_access;
use omgui_harness_runtime::qualification;
use omgui_harness_api::LaunchReviewFile;
use omgui_util_api::error::{Errc, Result, fail};
use serde_json::{Value as Json, json};
use std::{fs, io::Read, path::{Path, PathBuf}};
use tokio::process::Command;
pub(super) fn launch_review(cwd: &Path) -> Result<Vec<LaunchReviewFile>> {
    omgui_backend::launch_review::review(cwd, &[".codex/config.toml", ".codex/hooks.json"])
}

pub(super) struct Policy {
    pub preset: &'static Preset,
    access: AccessLevel,
    cwd: PathBuf,
    codex_home: Option<PathBuf>,
}

impl Policy {
    pub fn prepare(config: &mut SessionConfig) -> Result<Option<Self>> {
        let Some(access) = config.delegated_access else { return Ok(None) };
        if let Some(name) = config.approval_mode.as_deref().filter(|name| permission::requested(Some(name)).is_some())
            && mode_access(super::HARNESS, Some(name)) < access
        {
            return fail(Errc::Unsupported, "target_access_unsupported");
        }
        let preset = permission::preset(access);
        config.cwd = omgui_exec::paths::canonicalize(&config.cwd)?;
        if config.cwd.to_str().is_none() {
            return fail(Errc::InvalidArgument, "Delegated Codex requires a UTF-8 workspace path");
        }
        launch_review(&config.cwd)?;
        let codex_home = std::env::var_os("CODEX_HOME").filter(|value| !value.is_empty()).map(PathBuf::from);
        if codex_home.as_ref().is_some_and(|dir| !dir.is_absolute() || dir.to_str().is_none()) {
            return fail(Errc::InvalidArgument, "Delegated Codex requires an absolute UTF-8 CODEX_HOME");
        }
        if access != AccessLevel::Full {
            let native_home = if let Some(dir) = &codex_home {
                omgui_exec::paths::canonicalize(dir)?
            } else {
                let Some(home) = std::env::home_dir() else { return fail(Errc::InvalidArgument, "Cannot locate Codex sign-in directory") };
                home.join(".codex")
            };
            omgui_backend::target::reject_existing(
                native_home.join("environments.toml"), Errc::Rejected, "Restricted Codex delegation cannot use configured external environments")?;
            check_native_settings(&native_home)?;
        }
        Ok(Some(Self { preset, access, cwd: config.cwd.clone(), codex_home }))
    }

    pub fn restricted(&self) -> bool {
        self.access != AccessLevel::Full
    }

    pub fn configure(&self, cmd: &mut Command) {
        if let Some(home) = &self.codex_home { cmd.env("CODEX_HOME", home); }
        let boot = if self.restricted() { &permission::READ_ONLY } else { self.preset };
        for (key, value) in [("approval_policy", boot.policy), ("sandbox_mode", boot.sandbox), ("approvals_reviewer", "user")] {
            cmd.args(["-c", &format!("{key}={value:?}")]);
        }
        cmd.args(["-c", "features.hooks=false"]);
        if !self.restricted() { return; }
        #[cfg(windows)]
        cmd.args(["-c", "windows.sandbox=\"unelevated\""]);
        for setting in [
            "sandbox_workspace_write={writable_roots=[],network_access=false,exclude_tmpdir_env_var=true,exclude_slash_tmp=true}",
            "allow_login_shell=false",
            "shell_environment_policy={inherit=\"core\"}",
            "web_search=\"disabled\"",
            "features.apps=false",
            "features.plugins=false",
            "features.browser_use=false",
            "features.computer_use=false",
            "features.image_generation=false",
            "features.multi_agent=false",
            "features.multi_agent_v2=false",
            "features.skill_mcp_dependency_install=false",
            "features.skip_host_skill_discovery=true",
            "features.shell_snapshot=false",
            "features.exec_permission_approvals=false",
            "features.request_permissions_tool=false",
        ] {
            cmd.args(["-c", setting]);
        }
    }

    fn confirmed(&self, settings: &Json, sandbox: &Json) -> bool {
        let workspace = json!({"type": "workspaceWrite", "writableRoots": [], "networkAccess": false, "excludeTmpdirEnvVar": true, "excludeSlashTmp": true});
        str_at(settings, "approvalPolicy") == Some(self.preset.policy)
            && str_at(settings, "approvalsReviewer") == Some("user")
            && str_at(settings, "cwd").map(Path::new) == Some(self.cwd.as_path())
            && settings.get("activePermissionProfile").is_none_or(Json::is_null)
            && *sandbox == match self.access {
                AccessLevel::ReadOnly => json!({"type": "readOnly", "networkAccess": false}),
                AccessLevel::Ask | AccessLevel::Edits => workspace,
                AccessLevel::Full => json!({"type": "dangerFullAccess"}),
            }
    }

    /// Native Codex mappings; Edits uses AUTO, whose workspace shell commands run without approval.
    pub fn native(version: &str, access: AccessLevel) -> Option<(String, AccessLevel)> {
        Some(match access {
            AccessLevel::Edits => ("Workspace shell commands can run without approval".to_owned(), AccessLevel::Full),
            _ => (qualification::unverified_caveat(super::HARNESS, version), access),
        })
    }

    fn single_workspace(&self, value: &Json) -> bool {
        value.as_array().is_some_and(|roots| matches!(roots.as_slice(), [root] if root.as_str().map(Path::new) == Some(self.cwd.as_path())))
    }

    fn local_environment(&self, value: &Json) -> bool {
        value.as_array().is_some_and(|envs| matches!(envs.as_slice(), [env]
            if str_at(env, "environmentId") == Some("local")
            && str_at(env, "cwd").map(Path::new) == Some(self.cwd.as_path())
            && self.single_workspace(&env["runtimeWorkspaceRoots"])))
    }

    pub fn confirmed_open(&self, result: &Json) -> bool {
        self.confirmed(result, &result["sandbox"])
            && self.single_workspace(&result["runtimeWorkspaceRoots"])
            && self.local_environment(&result["thread"]["environments"])
    }

    pub fn confirmed_update(&self, params: &Json) -> bool {
        let settings = &params["threadSettings"];
        str_at(params, "threadId").is_some()
            && self.confirmed(settings, &settings["sandboxPolicy"])
            && self.local_environment(&settings["environments"])
    }

    pub fn refused_request(&self, method: &str, params: &Json, thread: Option<&str>) -> Option<Json> {
        let wrong_thread = thread.is_none() || thread != str_at(params, "threadId");
        match method {
            "item/permissions/requestApproval" => Some(json!({"permissions": {}, "scope": "turn"})),
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval"
                if wrong_thread || self.access == AccessLevel::ReadOnly => Some(json!({"decision": "decline"})),
            "item/tool/call" if wrong_thread || self.restricted() => Some(json!({"contentItems": [], "success": false})),
            "mcpServer/elicitation/request" if wrong_thread || self.restricted() => Some(json!({"action": "decline", "content": null})),
            _ => None,
        }
    }
}

fn reject_rules(rules: &Path, found: &'static str, unsafe_dir: &'static str) -> Result<()> {
    match fs::symlink_metadata(rules) {
        Ok(meta) if meta.is_dir() => {
            for entry in fs::read_dir(rules)? {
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

/// Codex itself writes `[projects.'<path>'] trust_level = "trusted"` into `config.toml` after any use.
/// Allow that table only when every entry contains nothing but `trust_level`; anything else is rejected.
fn trust_only(item: &toml_edit::Item) -> bool {
    let Some(projects) = item.as_table() else { return false };
    projects.iter().all(|(_, entry)| {
        entry.as_table().is_some_and(|table| {
            let mut keys = table.iter().map(|(key, _)| key);
            keys.next() == Some("trust_level") && keys.next().is_none()
        })
    })
}

fn check_native_settings(home: &Path) -> Result<()> {
    const SYSTEM_CONFIG: &str = "Restricted Codex delegation does not support system Codex configuration";
    let config = home.join("config.toml");
    let unsafe_config = || fail(Errc::Rejected, "Restricted Codex delegation cannot run with this native config.toml; use a Codex home configured only for native sign-in and preferences");
    match fs::symlink_metadata(&config) {
        Ok(meta) => {
            const LIMIT: u64 = 64 * 1024;
            if !meta.is_file() || meta.len() > LIMIT { return unsafe_config(); }
            let mut contents = String::new();
            fs::File::open(&config)?.take(LIMIT + 1).read_to_string(&mut contents)?;
            if contents.len() as u64 > LIMIT { return unsafe_config(); }
            let Ok(document) = contents.parse::<toml_edit::DocumentMut>() else { return unsafe_config() };
            if !document.iter().all(|(key, item)| matches!(key,
                "model" | "model_reasoning_effort" | "model_reasoning_summary" | "model_verbosity" |
                "cli_auth_credentials_store" | "forced_chatgpt_workspace_id" | "forced_login_method" |
                "approval_policy" | "approvals_reviewer" | "sandbox_mode" | "sandbox_workspace_write" |
                "personality" | "service_tier" | "tui" | "notice" | "history" |
                "suppress_unstable_features_warning" | "check_for_update_on_startup"
            ) || (key == "projects" && trust_only(item))) { return unsafe_config(); }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    reject_rules(&home.join("rules"), "Restricted Codex delegation cannot load native exec-policy rules", "Restricted Codex delegation cannot use an unsafe native rules directory")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_table_is_allowed_only_when_it_holds_nothing_but_trust_level() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let config = home.join("config.toml");
        // Codex itself writes this after any use; restricted delegation must still be accepted.
        std::fs::write(&config, "model = \"gpt-5\"\n[projects.\x27/Users/me/work\x27]\ntrust_level = \"trusted\"\n").unwrap();
        assert!(check_native_settings(home).is_ok(), "trust_level-only projects table is accepted");
        // Any other key inside a project entry is still rejected.
        std::fs::write(&config, "[projects.\x27/Users/me/work\x27]\ntrust_level = \"trusted\"\napproval_policy = \"never\"\n").unwrap();
        assert!(check_native_settings(home).is_err(), "a project entry with any extra key is rejected");
        // A trust_level entry that is not a table, or a projects value that is not a table, is rejected.
        std::fs::write(&config, "projects = [\"trusted\"]\n").unwrap();
        assert!(check_native_settings(home).is_err());
        std::fs::write(&config, "[projects]\n\x27/work\x27 = \"trusted\"\n").unwrap();
        assert!(check_native_settings(home).is_err());
    }
}
