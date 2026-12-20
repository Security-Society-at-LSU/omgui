use omgui_base_api::delegation::AccessLevel;
use omgui_harness_api::LaunchReviewFile;
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::{Dom, attr};
use omgui_util_api::error::{Errc, Result, fail};
use omgui_harness_runtime::qualification;
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn review(cwd: &Path) -> Result<Vec<LaunchReviewFile>> {
    omgui_backend::launch_review::review(cwd, &[".claude/settings.json", ".claude/settings.local.json", ".mcp.json"])
}

pub(super) fn inherit(config: &mut SessionConfig, dom: &Dom) -> Result<()> {
    if let Some(saved) = dom.root().and_then(|root| root.attr(attr::DELEGATED_ACCESS)) {
        let ceiling = AccessLevel::parse(saved.as_str().unwrap_or_default())?;
        config.delegated_access = Some(ceiling.for_child(config.delegated_access, &AccessLevel::ALL)?);
    }
    Ok(())
}

/// Native Claude permission modes for the requested level; every restricted flag remains enforced by `settings`/`add_args`.
pub(super) fn native(version: &str, grant: AccessLevel) -> Option<(String, AccessLevel)> {
    Some((qualification::unverified_caveat(super::HARNESS, version), grant))
}

pub(super) fn prepare(config: &mut SessionConfig, grant: AccessLevel) -> Result<()> {
    #[cfg(not(windows))]
    check_managed_settings(Path::new("/etc/claude-code"))?;
    #[cfg(windows)]
    {
        use omgui_harness_runtime::platform::windows::{Hive, program_files, registry_value_exists};
        let Some(dir) = program_files().map(|base| base.join("ClaudeCode")) else {
            return fail(Errc::Unsupported, "Cannot locate the Claude Code managed settings directory");
        };
        if omgui_harness_runtime::platform::windows::reparse_point(&dir) || omgui_harness_runtime::platform::windows::reparse_components(&dir) {
            return fail(Errc::Unsupported, "Claude Code delegated launches do not support local managed settings");
        }
        check_managed_settings(&dir)?;
        if registry_value_exists(Hive::LocalMachine, "SOFTWARE\\Policies\\ClaudeCode", "Settings")?
            || registry_value_exists(Hive::CurrentUser, "SOFTWARE\\Policies\\ClaudeCode", "Settings")? {
            return fail(Errc::Unsupported, "Claude Code delegated launches do not support local managed settings");
        }
    }
    review(&config.cwd)?;
    config.approval_mode = Some(mode(grant).into());
    Ok(())
}

fn check_managed_settings(dir: &Path) -> Result<()> {
    for entry in ["managed-settings.json", "managed-settings.d", "managed-mcp.json"] {
        omgui_backend::target::reject_existing(dir.join(entry), Errc::Unsupported, "Claude Code delegated launches do not support local managed settings")?;
    }
    Ok(())
}

pub(super) fn mode(grant: AccessLevel) -> &'static str {
    match grant {
        AccessLevel::ReadOnly => "plan",
        AccessLevel::Ask => "default",
        AccessLevel::Edits => "acceptEdits",
        AccessLevel::Full => "bypassPermissions",
    }
}

const READ_TOOLS: &str = "Read,Glob,Grep,AskUserQuestion";
const EDIT_TOOLS: &str = "Read,Glob,Grep,AskUserQuestion,Write,Edit,NotebookEdit,Bash";

pub(super) fn settings(grant: AccessLevel) -> Value {
    let mut settings = json!({"disableAllHooks": true, "autoMemoryEnabled": false});
    if grant != AccessLevel::Full {
        let ask: &[&str] = if grant == AccessLevel::Ask {
            &["Bash", "PowerShell", "Write", "Edit", "MultiEdit", "NotebookEdit"]
        } else {
            &["Bash", "PowerShell"]
        };
        settings["permissions"] = json!({
            "ask": ask,
            "disableBypassPermissionsMode": "disable",
            "disableAutoMode": "disable",
        });
    }
    settings
}

pub(super) fn add_args(args: &mut Vec<String>, grant: AccessLevel, disabled: &[String]) {
    args.extend(["--safe-mode", "--setting-sources", "", "--strict-mcp-config", "--no-chrome", "--disable-slash-commands", "--settings"].map(str::to_owned));
    args.push(settings(grant).to_string());
    if grant != AccessLevel::Full {
        let tools = if grant == AccessLevel::ReadOnly { READ_TOOLS } else { EDIT_TOOLS };
        args.extend(["--restricted", "--tools", tools].map(str::to_owned));
    }
    let denied = if disabled.is_empty() { "EnterPlanMode,ExitPlanMode".into() }
        else { format!("EnterPlanMode,ExitPlanMode,{}", disabled.join(",")) };
    args.extend(["--disallowedTools".into(), denied]);
}

pub(super) fn permits_request(grant: AccessLevel, name: &str) -> bool {
    match grant {
        AccessLevel::ReadOnly => READ_TOOLS.split(',').any(|tool| tool == name),
        AccessLevel::Ask | AccessLevel::Edits => EDIT_TOOLS.split(',').any(|tool| tool == name),
        AccessLevel::Full => !matches!(name, "EnterPlanMode" | "ExitPlanMode"),
    }
}
