use crate::platform::{kill_tree, spawn_child};
use omgui_rpc::platform::take_output;
use super::{Action, ActionKind, Capability, Installed, Outcome, Plugin, Preview};
use std::path::{Component, Path};
use std::time::Duration;
use serde_json::Value;

pub(super) mod agy;

const TIMEOUT: Duration = Duration::from_secs(120);
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_LIMIT: u64 = 1024 * 1024;
const TRUSTED: &str = "Plugins are trusted code: they can run commands, read files and use the network with your permissions.";
const RELOAD_ACTIVE: &str = "Run /reload-plugins in open omp sessions. Restart omp if the plugin adds hooks, tools or extensions.";
const RELOAD_RESTART: &str = "Running omp sessions keep the plugin until they restart.";
const RELOAD_CLAUDE: &str = "Restart Claude Code sessions to load the change.";
const RELOAD_CODEX: &str = "Start a new Codex session to load the change.";
const CODEX_SCOPE: &str = "Codex plugins are installed for your user only.";
const CODEX_UPDATE: &str = "Codex has no plugin update command. Remove and reinstall the plugin to get a newer version.";
const CODEX_TOGGLE: &str = "Codex has no command to turn a plugin on or off. Remove it, or use the Codex app.";
const CODEX_SIGN_IN: &str = "Codex may ask you to sign in to this plugin's service the first time it is used.";

pub fn capabilities(harness: &str, plugin: Option<&Plugin>) -> Vec<Capability> {
    if harness == "opencode" { return super::opencode::capabilities(plugin) }
    let Some(plugin) = plugin else {
        return match harness {
            "omp" => vec![Capability::Native(ActionKind::AddMarketplace)],
            "claude" => vec![Capability::Handoff(ActionKind::AddMarketplace, "Run `claude plugin marketplace add <source>` in a terminal, then Refresh.".into())],
            "codex" => vec![Capability::Unavailable(ActionKind::AddMarketplace, "Codex marketplace plugins are configured with the Codex CLI, not OMGUI.".into())],
            _ => Vec::new(),
        };
    };
    let (installed, enabled) = match plugin.installed {
        Installed::Yes { enabled } => (true, enabled),
        Installed::No => (false, None),
        Installed::Configured => return Vec::new(),
    };
    if harness == agy::ID { return agy::capabilities(plugin) }
    if harness == "codex" {
        return codex_capabilities(plugin, installed, enabled);
    }
    let id = &plugin.id;
    if !matches!(harness, "omp" | "claude") {
        let kind = if installed { ActionKind::Remove } else { ActionKind::Install };
        return vec![Capability::Unavailable(kind, format!("OMGUI cannot manage {harness} plugins."))];
    }
    let native = plugin.catalog.is_some() && !id.ends_with("@builtin");
    let offer = |kind| {
        if native { return Capability::Native(kind) }
        let verb = verb(harness, kind);
        let command = match (harness, plugin.scope.as_deref()) {
            ("omp", Some(scope)) => format!("omp plugin {verb} {id} --scope {scope}"),
            _ => format!("{harness} plugin {verb} {id}"),
        };
        handoff(kind, command)
    };
    if !installed { return vec![offer(ActionKind::Install)] }
    let mut actions = vec![offer(ActionKind::Update), offer(ActionKind::Remove)];
    if enabled.is_some() || (native && harness == "omp") {
        actions.push(offer(toggle(enabled)));
    }
    actions
}

fn handoff(kind: ActionKind, command: String) -> Capability {
    Capability::Handoff(kind, format!("Run `{command}` in a terminal, then Refresh."))
}

fn codex_capabilities(plugin: &Plugin, installed: bool, enabled: Option<bool>) -> Vec<Capability> {
    if installed {
        return vec![
            Capability::Native(ActionKind::Remove),
            Capability::Unavailable(ActionKind::Update, CODEX_UPDATE.into()),
            Capability::Unavailable(toggle(enabled), CODEX_TOGGLE.into()),
        ];
    }
    if let Some(policy) = plugin.install_policy.as_deref().filter(|policy| *policy != "AVAILABLE") {
        return vec![Capability::Unavailable(ActionKind::Install, format!("Codex reports this plugin as {policy}."))];
    }
    if plugin.catalog.is_some() && !plugin.id.ends_with("@builtin") {
        return vec![Capability::Native(ActionKind::Install)];
    }
    vec![handoff(ActionKind::Install, format!("codex plugin add {}", plugin.id))]
}

fn toggle(enabled: Option<bool>) -> ActionKind {
    if enabled == Some(false) { ActionKind::Enable } else { ActionKind::Disable }
}

fn plugin_id(raw: &str) -> Result<String, String> {
    let valid = |part: &str| !part.is_empty() && !part.starts_with('-')
        && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
    match raw.split_once('@') {
        Some((name, marketplace)) if valid(name) && valid(marketplace) => Ok(raw.to_owned()),
        _ => Err(format!("`{raw}` is not a plugin id. Use name@marketplace.")),
    }
}

fn verb(harness: &str, kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Install => "install",
        ActionKind::Update if harness == "omp" => "upgrade",
        ActionKind::Update => "update",
        ActionKind::Remove => "uninstall",
        ActionKind::Enable => "enable",
        ActionKind::Disable => "disable",
        ActionKind::AddMarketplace => "marketplace add",
    }
}

fn observed(entry: Option<&Value>) -> &'static str {
    match entry {
        None => "not installed",
        Some(entry) if enabled(entry) == Some(false) => "disabled",
        Some(_) => "enabled",
    }
}

fn plugin_scope(action: &Action) -> Result<&str, String> {
    match (action.harness.as_str(), action.scope.as_deref()) {
        (_, Some(scope @ ("user" | "project"))) | ("claude", Some(scope @ "local")) => Ok(scope),
        ("claude", _) => Err("Choose user, project or local scope.".into()),
        _ => Err("Choose user or project scope.".into()),
    }
}

fn claude_settings(scope: &str, cwd: &Path) -> String {
    match scope {
        "project" => format!(
            "Writes enabledPlugins to {}, which is usually committed and shared with your team.",
            cwd.join(".claude").join("settings.json").display()
        ),
        "local" => format!("Writes enabledPlugins to {} (not committed).", cwd.join(".claude").join("settings.local.json").display()),
        _ => "Writes enabledPlugins to Claude Code's user settings.json.".into(),
    }
}

pub fn preview(action: Action, program: &Path, cwd: &Path) -> Result<Preview, String> {
    let (harness, kind) = (action.harness.as_str(), action.kind);
    let mut effects = Vec::new();
    let mut warnings = Vec::new();
    let (args, reload) = match (harness, kind) {
        ("opencode", _) => return super::opencode::preview(action, program, cwd, None, TRUSTED),
        (agy::ID, _) => return agy::preview(action, program, cwd),
        ("omp", ActionKind::AddMarketplace) => {
            let source = marketplace_source(&action.target, cwd)?;
            effects.push(format!("Registers marketplace {source} for omp (user profile {}).", profile()));
            effects.push("Fetches its catalog. Installs nothing.".into());
            effects.push("Claude Code and other harnesses are not changed.".into());
            warnings.push("Catalogs you add can point at third-party code; install only from publishers you trust.".into());
            (vec!["plugin".into(), "marketplace".into(), "add".into(), source], None)
        }
        ("omp" | "claude", _) if kind != ActionKind::AddMarketplace => {
            let claude = harness == "claude";
            let name = if claude { "Claude Code" } else { "omp" };
            let id = plugin_id(&action.target)?;
            if claude && id.ends_with("@builtin") {
                return Err(format!("{id} is a builtin Claude Code plugin; there is no marketplace copy to act on."));
            }
            let scope = plugin_scope(&action)?;
            effects.push(match kind {
                ActionKind::Install => {
                    let at = match scope {
                        "project" => format!("project scope (this workspace: {}).", cwd.display()),
                        "local" => format!("local scope (this workspace only: {}).", cwd.display()),
                        _ => "user scope (every project).".to_owned(),
                    };
                    format!("Installs {id} for {name} at {at}")
                }
                ActionKind::Update => format!("Reinstalls {id} at {scope} scope from its catalog."),
                ActionKind::Remove => format!("Removes {id} from {name} at {scope} scope."),
                ActionKind::Enable => format!("Turns {id} on at {scope} scope without removing it."),
                ActionKind::Disable => format!("Turns {id} off at {scope} scope without removing it."),
                ActionKind::AddMarketplace => unreachable!(),
            });
            if claude {
                if matches!(kind, ActionKind::Install | ActionKind::Enable | ActionKind::Disable) {
                    effects.push(claude_settings(scope, cwd));
                }
                effects.push("omp and other harnesses are not changed.".into());
                effects.push(format!("A copy of {id} at another scope is not changed."));
            } else if kind == ActionKind::Install {
                effects.push("Claude Code and other harnesses are not changed.".into());
                effects.push(format!("A copy of {id} at the other scope is not changed."));
            }
            if matches!(kind, ActionKind::Install | ActionKind::Update) {
                warnings.push(TRUSTED.into());
                if scope == "project" {
                    warnings.push("Project scope controls where the plugin loads, not what it can do.".into());
                }
            }
            let flag = if claude { "-s" } else { "--scope" };
            let mut args = vec!["plugin".into(), verb(harness, kind).into(), id, flag.into(), scope.into()];
            let reload = if claude {
                if kind == ActionKind::Remove { args.push("-y".into()); }
                args.push("--json".into());
                RELOAD_CLAUDE
            } else if matches!(kind, ActionKind::Remove | ActionKind::Disable) {
                RELOAD_RESTART
            } else {
                RELOAD_ACTIVE
            };
            (args, Some(reload))
        }
        ("codex", ActionKind::Install | ActionKind::Remove) => {
            let id = plugin_id(&action.target)?;
            if action.scope.as_deref() != Some("user") { return Err(CODEX_SCOPE.into()) }
            let verb = if kind == ActionKind::Install {
                effects.push(format!("Installs {id} for Codex for your user (every project)."));
                effects.push(format!("Adds `[plugins.\"{id}\"] enabled = true` to Codex's config.toml through the Codex CLI."));
                effects.push("omp, Claude Code and other harnesses are not changed.".into());
                warnings.push(TRUSTED.into());
                warnings.push(CODEX_SIGN_IN.into());
                "add"
            } else {
                effects.push(format!("Uninstalls {id} from Codex and removes its local cache."));
                "remove"
            };
            (vec!["plugin".into(), verb.into(), id, "--json".into()], Some(RELOAD_CODEX))
        }
        _ => return Err(format!(
            "{} is not available natively for {harness} in OMGUI. Run the {harness} command in a terminal instead.",
            kind.label()
        )),
    };
    Ok(Preview {
        action,
        program: omgui_exec::program::resolve(program),
        args,
        cwd: cwd.to_owned(),
        effects,
        warnings,
        reload: reload.map(str::to_owned),
        expected: None,
        opencode_edit: None,
    })
}

pub fn preview_with_row(action: Action, program: &Path, cwd: &Path, row: Option<Plugin>) -> Result<Preview, String> {
    if action.harness == "opencode" { return super::opencode::preview(action, program, cwd, row, TRUSTED) }
    let mut plan = preview(action, program, cwd)?;
    if plan.action.harness == "antigravity" && plan.action.kind != ActionKind::Install {
        let row = row.filter(|row| row.id == plan.action.target && row.local.is_some() && matches!(row.installed, Installed::Yes { .. }))
            .ok_or("Refresh the Antigravity inventory and select an installed plugin first.")?;
        if plan.action.kind == ActionKind::Enable && let Some(details) = &row.native_details {
            plan.warnings.extend(details.warnings.iter().cloned());
        }
        plan.expected = Some(Box::new(row));
    }
    Ok(plan)
}

fn profile() -> String {
    let profile = std::env::var("OMP_PROFILE").or_else(|_| std::env::var("PI_PROFILE")).unwrap_or_default();
    let profile = profile.trim();
    if profile.is_empty() || profile == "default" { "default".into() } else { profile.into() }
}

fn marketplace_source(raw: &str, cwd: &Path) -> Result<String, String> {
    let source = raw.trim();
    if source.is_empty() {
        return Err("Enter a marketplace source: owner/repo, a https:// URL, a git address, or a local directory.".into());
    }
    if let Some(control) = source.chars().find(|character| character.is_control()) {
        return Err(format!("The marketplace source contains the control character {control:?}."));
    }
    if source.starts_with('-') {
        return Err("A marketplace source cannot start with `-`.".into());
    }
    if let Some(bad) = source.chars().find(|character| matches!(character, '"' | '%' | '&' | '|' | '<' | '>' | '^' | '!')) {
        return Err(format!("The marketplace source contains `{bad}`, which a Windows command shell would interpret."));
    }
    if source.starts_with('~') {
        if let Some(rest) = source.strip_prefix("~/").or_else(|| source.strip_prefix("~\\")) {
            let home = omgui_exec::paths::home().ok_or_else(|| "Cannot locate the home directory for `~`.".to_owned())?;
            return local_dir(&home.join(rest), source);
        }
        return Err(format!("`{source}` is not a marketplace source. Use ~/directory, not `~` or `~user`."));
    }
    let path = Path::new(source);
    let first = path.components().next();
    let relative = matches!(first, Some(Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        || source.starts_with(".\\") || source.starts_with("..\\");
    if relative {
        let candidate = match first {
            Some(Component::CurDir | Component::ParentDir) => cwd.join(path),
            _ if source.starts_with(".\\") || source.starts_with("..\\") => cwd.join(path),
            _ => path.to_owned(),
        };
        return local_dir(&candidate, source);
    }
    if let Some((scheme, rest)) = source.split_once("://") {
        return match scheme.to_ascii_lowercase().as_str() {
            "https" if valid_url(rest) => Ok(source.to_owned()),
            "https" => Err(format!("`{source}` is not a valid https URL.")),
            "http" => Err("Only https:// URLs are accepted; http:// is not secure.".into()),
            other => Err(format!("{other}:// sources are not supported. Use https:// or a local directory.")),
        };
    }
    if source.starts_with("git@") {
        let valid = source.split_once(':').is_some_and(|(host, path)| valid_git_host(host.strip_prefix("git@").unwrap_or_default()) && valid_repo_path(path));
        return if valid { Ok(source.to_owned()) } else { Err(format!("`{source}` is not a valid git@host:owner/repo address.")) };
    }
    if repo_reference(source) {
        return Ok(source.to_owned());
    }
    Err(format!("`{source}` is not a marketplace source. Use owner/repo, a https:// URL, a git@host:owner/repo address, or a local directory."))
}

fn local_dir(path: &Path, shown: &str) -> Result<String, String> {
    super::proven_dir(path).map(|path| path.to_string_lossy().into_owned()).ok_or_else(|| format!("No directory at {shown}."))
}

fn valid_url(rest: &str) -> bool {
    if rest.chars().any(char::is_whitespace) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port)) => {
            let valid_port = !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u32>().is_ok_and(|port| (1..=65535).contains(&port));
            if !valid_port {
                return false;
            }
            host
        }
        None => authority,
    };
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

fn valid_git_host(host: &str) -> bool {
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
}

fn valid_repo_path(path: &str) -> bool {
    let path = path.trim_end_matches(".git");
    let mut parts = path.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else { return false };
    valid_repo_part(owner) && valid_repo_part(repo)
}

fn valid_repo_part(part: &str) -> bool {
    !part.is_empty() && part != "." && part != ".." && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn repo_reference(source: &str) -> bool {
    match source.split_once('/') {
        Some((owner, repo)) => valid_repo_part(owner) && valid_repo_part(repo),
        None => false,
    }
}

pub async fn run(preview: Preview) -> Outcome {
    if preview.action().harness == "opencode" { return super::opencode::run(preview).await }
    if preview.action().harness == agy::ID { return agy::run(preview).await }
    let mut outcome = outcome_of(&preview);
    let result = match preview.action().harness.as_str() {
        "omp" if preview.action().kind == ActionKind::AddMarketplace => verify_marketplace(&preview, None, &mut outcome).await,
        "omp" => verify_scoped(&preview, &mut outcome).await,
        "codex" => verify_codex(&preview, &mut outcome).await,
        "claude" => {
            let config = omgui_exec::paths::home().map(|home| omgui_exec::paths::tool_home("CLAUDE_CONFIG_DIR", &home, ".claude"));
            verify_claude(&preview, config.as_deref(), &mut outcome).await
        }
        _ => {
            outcome.reload = None;
            Err("Native plugin actions are unavailable in this build.".into())
        }
    };
    outcome.finish(result)
}

fn outcome_of(preview: &Preview) -> Outcome {
    Outcome {
        action: preview.action().clone(),
        ok: false,
        summary: String::new(),
        code: None,
        stdout: String::new(),
        stderr: String::new(),
        reload: preview.reload().map(str::to_owned),
    }
}

impl Preview {
    fn manager(&self) -> &'static str {
        match self.action().harness.as_str() {
            "omp" => "omp",
            "codex" => "Codex",
            "claude" => "Claude Code",
            _ => unreachable!("only plugin list managers use this command"),
        }
    }

    async fn list_output(&self) -> Result<String, String> {
        let args = ["plugin".to_owned(), "list".to_owned(), "--json".to_owned()];
        let executed = execute(self.program(), &args, self.cwd(), LIST_TIMEOUT).await;
        let harness = &self.action().harness;
        if let Some(error) = executed.error {
            return Err(format!("could not run {}: {error}", self.manager()));
        }
        if executed.timed_out {
            return Err(format!("`{harness} plugin list --json` did not finish within 30 s."));
        }
        if executed.stdout_truncated {
            return Err(format!("`{harness} plugin list --json` printed more than 1 MiB of output."));
        }
        if executed.code != Some(0) {
            let code = executed.code.map_or_else(|| "unknown".into(), |code| code.to_string());
            return Err(format!("`{harness} plugin list --json` exited {code}.{}", first_line(&executed.stderr)));
        }
        Ok(executed.stdout)
    }

    fn unverified(&self, message: String) -> String {
        format!("{} reported success but {message}", self.manager())
    }
}

fn not_run(message: String) -> String { format!("Not run: {message}") }

impl Outcome {
    fn finish(mut self, result: Result<String, String>) -> Self {
        self.ok = result.is_ok();
        self.summary = match result { Ok(summary) | Err(summary) => summary };
        self
    }

    async fn execute_action(&mut self, preview: &Preview) -> Result<(String, Option<Value>), String> {
        let executed = execute(preview.program(), preview.args(), preview.cwd(), TIMEOUT).await;
        let truncated = executed.truncated();
        self.code = executed.code;
        self.stdout = executed.stdout;
        self.stderr = executed.stderr;
        let name = preview.manager();
        if let Some(error) = executed.error {
            return Err(format!("Could not run {name}: {error}"));
        }
        if executed.timed_out {
            return Err(format!("{name} did not finish within 120 s; its process tree was stopped."));
        }
        if executed.stdout_truncated && self.action.harness != "omp" {
            return Err(format!("{name}'s output exceeded 1 MiB and was truncated; its result cannot be trusted."));
        }
        let id = &self.action.target;
        let kind = self.action.kind;
        let result = if self.action.harness == "claude" {
            let result = last_result(&self.stdout)?;
            if let Some(row) = &result
                && row.get("outcome").and_then(Value::as_str) != Some("ok")
            {
                let message = row.get("message").and_then(Value::as_str).unwrap_or("no message");
                let code = row.get("failureCode").and_then(Value::as_str).map_or_else(String::new, |code| format!(" ({code})"));
                return Err(format!("Claude Code could not {} {id}: {message}{code}", verb("claude", kind)));
            }
            result
        } else {
            None
        };

        if self.code != Some(0) {
            let code = self.code.map_or_else(|| "unknown".into(), |code| code.to_string());
            let operation = match kind {
                ActionKind::AddMarketplace => "add the marketplace".to_owned(),
                _ => format!("{} {id}", preview.args()[1]),
            };
            return Err(format!("{name} could not {operation} (exit {code}).{}", first_line(&self.stderr)));
        }
        let note = if truncated { format!(" {name}'s output exceeded 1 MiB and was truncated.") } else { String::new() };
        Ok((note, result))
    }
}

fn verified(
    kind: ActionKind, before: Option<&Value>, after: Option<&Value>,
    enabled: Option<bool>, up_to_date: bool,
) -> bool {
    match kind {
        ActionKind::Install => before.is_none() && after.is_some(),
        ActionKind::Remove => before.is_some() && after.is_none(),
        ActionKind::Enable | ActionKind::Disable => {
            before.is_some() && after.is_some() && enabled == Some(kind == ActionKind::Enable)
        }
        ActionKind::Update => before.zip(after).is_some_and(|(old, new)| {
            up_to_date || old.get("version") != new.get("version") || old.get("lastUpdated") != new.get("lastUpdated")
        }),
        ActionKind::AddMarketplace => false,
    }
}

async fn verify_codex(preview: &Preview, outcome: &mut Outcome) -> Result<String, String> {
    let action = preview.action();
    if action.scope.as_deref() != Some("user") {
        return Err(CODEX_SCOPE.into());
    }
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = codex_list(preview).await.map_err(not_run)?;
    let before_target = codex_row(&before, id).map_err(not_run)?;
    match kind {
        ActionKind::Install if before_target.is_some() => return Err(format!("{id} is already installed in Codex.")),
        ActionKind::Remove if before_target.is_none() => return Err(format!("{id} is not installed in Codex.")),
        _ => {}
    }
    let (note, _) = outcome.execute_action(preview).await?;
    let after = codex_list(preview).await.map_err(|e| preview.unverified(e))?;
    let target = codex_row(&after, id).map_err(|e| preview.unverified(e))?;
    if !verified(kind, before_target, target, None, false) {
        return Err(match kind {
            ActionKind::Remove => format!("Codex reported success but {id} was still installed.{note}"),
            _ => format!("Codex reported success but {id} was not installed.{note}"),
        });
    }
    Ok(match kind {
        ActionKind::Install => {
            let version = target.and_then(|row| row.get("version")).and_then(Value::as_str);
            match version {
                Some(version) => format!("Installed {id} for Codex ({version}).{note}"),
                None => format!("Installed {id} for Codex.{note}"),
            }
        }
        ActionKind::Remove => format!("Removed {id} from Codex.{note}"),
        _ => unreachable!(),
    })
}

async fn codex_list(preview: &Preview) -> Result<Value, String> {
    let stdout = preview.list_output().await?;
    match super::codex_json(stdout.as_bytes()) {
        Ok(list) => Ok(list),
        Err(err) if err == "no JSON document" => Err("`codex plugin list --json` printed no JSON.".into()),
        Err(err) => Err(format!("`codex plugin list --json` printed unreadable JSON: {err}")),
    }
}

fn codex_row<'a>(list: &'a Value, id: &str) -> Result<Option<&'a Value>, String> {
    let mut matches = super::codex_installed_rows(list)?.iter().filter(|row| row["installed"] == true && row["pluginId"] == id);
    let Some(first) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(format!("`codex plugin list --json` lists {id} more than once."));
    }
    Ok(Some(first))
}

async fn verify_marketplace(
    preview: &Preview, paths: Option<super::omp::MarketplacePaths>, outcome: &mut Outcome,
) -> Result<String, String> {
    let paths = paths.or_else(|| omgui_exec::paths::home().and_then(|home| super::omp::marketplace_paths(&home).ok()))
        .ok_or("Cannot locate omp's configuration directory.")?;
    let before = super::omp::marketplace_names(&paths).map_err(not_run)?;
    let (note, _) = outcome.execute_action(preview).await?;
    let after = super::omp::marketplace_names(&paths)
        .map_err(|message| format!("omp reported success but its marketplace registry could not be read: {message}"))?;
    match after.difference(&before).map(String::as_str).collect::<Vec<_>>().as_slice() {
        [name] => Ok(format!("Added marketplace {name}.{note}")),
        [] => Err("omp reported success but no new marketplace was registered.".into()),
        names => Err(format!("omp reported success but registered several marketplaces: {}.", names.join(", "))),
    }
}

async fn verify_scoped(preview: &Preview, outcome: &mut Outcome) -> Result<String, String> {
    let action = preview.action();
    let scope = plugin_scope(action)?;
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = plugin_list(preview).await.map_err(not_run)?;
    let (before_target, other) = omp_entries(&before, id, scope).map_err(not_run)?;
    let (note, _) = outcome.execute_action(preview).await?;
    let after = plugin_list(preview).await.map_err(|e| preview.unverified(e))?;
    let (target, remaining) = omp_entries(&after, id, scope).map_err(|e| preview.unverified(e))?;
    if other != remaining {
        return Err(format!("omp reported success but {id} at the other scope changed unexpectedly."));
    }
    let toggle = match kind {
        ActionKind::Enable | ActionKind::Disable => before_target.zip(target).and_then(|(old, new)| {
            let was = enabled(old) != Some(false);
            let now = enabled(new) != Some(false);
            (was != now).then_some(now)
        }),
        _ => None,
    };
    if !verified(kind, before_target, target, toggle, false) {
        let state = match kind {
            ActionKind::Remove => "installed",
            ActionKind::Update if before_target.is_none() => "not installed",
            ActionKind::Update => "unchanged",
            _ => observed(target),
        };
        return Err(format!(
            "omp reported success but {id} is still {state} at {scope} scope.{}{note}",
            first_output(&outcome.stdout, &outcome.stderr),
        ));
    }
    Ok(scoped_summary(preview, scope, target, &note))
}

fn scoped_summary(preview: &Preview, scope: &str, target: Option<&Value>, note: &str) -> String {
    let Action { target: id, kind, .. } = preview.action();
    match kind {
        ActionKind::Install | ActionKind::Update => {
            let done = if *kind == ActionKind::Install { "Installed" } else { "Updated" };
            let manager = if preview.action().harness == "claude" { " for Claude Code" } else { "" };
            match target.and_then(|entry| entry.get("version")).and_then(Value::as_str) {
                Some(version) => format!("{done} {id}{manager} at {scope} scope ({version}).{note}"),
                None => format!("{done} {id}{manager} at {scope} scope.{note}"),
            }
        }
        ActionKind::Remove => format!("Removed {id} from {} at {scope} scope.{note}", preview.manager()),
        ActionKind::Enable => format!("Enabled {id} at {scope} scope.{note}"),
        ActionKind::Disable => format!("Disabled {id} at {scope} scope.{note}"),
        ActionKind::AddMarketplace => unreachable!(),
    }
}

async fn plugin_list(preview: &Preview) -> Result<Value, String> {
    let stdout = preview.list_output().await?;
    serde_json::from_str(stdout.trim()).map_err(|err| format!("`omp plugin list --json` printed unreadable JSON: {err}"))
}

fn omp_entries<'a>(list: &'a Value, id: &str, scope: &str) -> Result<(Option<&'a Value>, Vec<&'a Value>), String> {
    let invalid = "Unrecognized omp plugin list output.";
    let mut target = None;
    let mut other = Vec::new();
    let mut duplicate = false;
    for item in list["marketplace"].as_array().ok_or(invalid)? {
        let entries = item["entries"].as_array().ok_or(invalid)?;
        if item["id"] != id { continue }
        let fallback = item["scope"].as_str();
        for entry in entries {
            if entry["scope"].as_str().or(fallback) == Some(scope) {
                duplicate |= target.replace(entry).is_some();
            } else {
                other.push(entry);
            }
        }
    }
    if duplicate { return Err(format!("`omp plugin list --json` lists {id} more than once at {scope} scope.")) }
    Ok((target, other))
}

fn enabled(entry: &Value) -> Option<bool> {
    entry.get("enabled").and_then(Value::as_bool)
}

async fn verify_claude(preview: &Preview, config: Option<&Path>, outcome: &mut Outcome) -> Result<String, String> {
    let action = preview.action();
    let scope = plugin_scope(action)?;
    let (id, kind) = (action.target.as_str(), action.kind);
    let before = claude_list(preview).await.map_err(not_run)?;
    let before_target = claude_entry(&before, id, scope, preview.cwd()).map_err(not_run)?;
    let before_enabled = super::claude::scope_enabled(scope, preview.cwd(), config, id);
    match kind {
        ActionKind::Install if before_target.is_some() => return Err(format!("{id} is already installed at {scope} scope.")),
        ActionKind::Install => {}
        _ if before_target.is_none() => return Err(format!("{id} is not installed at {scope} scope.")),
        ActionKind::Enable if before_enabled.is_none() =>
            return Err(format!("Claude Code does not report whether {id} is enabled at {scope} scope.")),
        ActionKind::Enable if before_enabled == Some(true) => return Err(format!("{id} is already enabled at {scope} scope.")),
        ActionKind::Disable if before_enabled == Some(false) => return Err(format!("{id} is already disabled at {scope} scope.")),
        _ => {}
    }
    let before_other_settings = claude_other_settings(scope, preview.cwd(), config, id);
    let (note, result) = outcome.execute_action(preview).await?;
    let result = result.ok_or("Claude Code reported no result.")?;
    let after = claude_list(preview).await.map_err(|e| preview.unverified(e))?;
    if claude_other_scopes(&before, id, scope, preview.cwd()) != claude_other_scopes(&after, id, scope, preview.cwd())
        || before_other_settings != claude_other_settings(scope, preview.cwd(), config, id)
    {
        return Err(format!("Claude Code reported success but {id} at another scope changed unexpectedly."));
    }
    let target = claude_entry(&after, id, scope, preview.cwd()).map_err(|e| preview.unverified(e))?;
    let after_enabled = super::claude::scope_enabled(scope, preview.cwd(), config, id);
    let up_to_date = kind == ActionKind::Update
        && before_target.is_some()
        && target.is_some()
        && result.get("updateOutcome").and_then(Value::as_str) == Some("up_to_date");
    if !verified(kind, before_target, target, after_enabled, up_to_date) {
        let state = match kind {
            ActionKind::Remove => "installed",
            ActionKind::Enable => "disabled",
            ActionKind::Disable => "enabled",
            ActionKind::Update if target.is_some() => "unchanged",
            _ => "not installed",
        };
        return Err(format!("Claude Code reported success but {id} is still {state} at {scope} scope.{note}"));
    }
    if up_to_date {
        let version = target.and_then(|entry| entry["version"].as_str()).or_else(|| result["newVersion"].as_str());
        return Ok(match version {
            Some(version) => format!("Already at the latest version ({version}).{note}"),
            None => format!("Already at the latest version.{note}"),
        });
    }
    Ok(scoped_summary(preview, scope, target, &note))
}

async fn claude_list(preview: &Preview) -> Result<Value, String> {
    let stdout = preview.list_output().await?;
    let list: Value = serde_json::from_str(stdout.trim())
        .map_err(|err| format!("`claude plugin list --json` printed unreadable JSON: {err}"))?;
    if !list.as_array().is_some_and(|rows| rows.iter().all(claude_list_row)) {
        return Err("Unrecognized Claude Code plugin list output.".into());
    }
    Ok(list)
}

fn claude_list_row(entry: &Value) -> bool {
    let Some(id) = entry.get("id").and_then(Value::as_str) else { return false };
    if id.ends_with("@builtin") {
        return true;
    }
    entry["enabled"].is_boolean() && match entry["scope"].as_str() {
        Some("user" | "managed") => true,
        Some("project" | "local") => entry["projectPath"].is_string(),
        _ => false,
    }
}

fn last_result(stdout: &str) -> Result<Option<Value>, String> {
    let Some(line) = stdout.lines().rev().map(str::trim).find(|line| line.starts_with('{')) else {
        return Ok(None);
    };
    serde_json::from_str(line).map(Some).map_err(|err| format!("Claude Code's result line is unreadable JSON: {err}"))
}

fn claude_is_match(entry: &Value, id: &str, scope: &str, cwd: &Path) -> bool {
    entry.get("id").and_then(Value::as_str) == Some(id)
        && entry.get("scope").and_then(Value::as_str) == Some(scope)
        && (!matches!(scope, "project" | "local") || claude_project(entry, cwd))
}

fn claude_project(entry: &Value, cwd: &Path) -> bool {
    let Some(project) = entry.get("projectPath").and_then(Value::as_str) else { return false };
    let project = Path::new(project);
    omgui_exec::paths::canonicalize(project).unwrap_or_else(|_| project.to_owned()) == cwd
}

fn claude_entry<'a>(list: &'a Value, id: &str, scope: &str, cwd: &Path) -> Result<Option<&'a Value>, String> {
    let cwd = omgui_exec::paths::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let mut matches = list.as_array().into_iter().flatten().filter(|entry| claude_is_match(entry, id, scope, &cwd));
    let Some(first) = matches.next() else { return Ok(None) };
    if matches.next().is_some() {
        return Err(format!("`claude plugin list --json` lists {id} more than once at {scope} scope."));
    }
    Ok(Some(first))
}

fn install_owned(entry: &Value) -> String {
    const FIELDS: [&str; 7] = ["id", "scope", "version", "installPath", "installedAt", "lastUpdated", "projectPath"];
    FIELDS.map(|key| entry[key].to_string()).join("\u{1f}")
}

fn claude_other_scopes(list: &Value, id: &str, scope: &str, cwd: &Path) -> Vec<String> {
    let cwd = omgui_exec::paths::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let mut rows: Vec<String> = list.as_array().into_iter().flatten().filter(|entry| {
        entry.get("id").and_then(Value::as_str) == Some(id) && !claude_is_match(entry, id, scope, &cwd)
    }).map(install_owned).collect();
    rows.sort();
    rows
}

fn claude_other_settings(scope: &str, cwd: &Path, config: Option<&Path>, id: &str) -> Vec<(&'static str, Option<bool>)> {
    ["user", "project", "local"]
        .into_iter()
        .filter(|other| *other != scope)
        .map(|other| (other, super::claude::scope_enabled(other, cwd, config, id)))
        .collect()
}

fn first_line(stderr: &str) -> String {
    stderr.lines().map(str::trim).find(|line| !line.is_empty()).map_or_else(String::new, |line| format!(" {line}"))
}

fn first_output(stdout: &str, stderr: &str) -> String {
    let line = first_line(stdout);
    if line.is_empty() { first_line(stderr) } else { line }
}

#[derive(Default)]
struct Executed {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
    timed_out: bool,
    error: Option<String>,
}

impl Executed {
    fn truncated(&self) -> bool {
        self.stdout_truncated || self.stderr_truncated
    }
}

async fn execute(program: &Path, args: &[String], cwd: &Path, timeout: Duration) -> Executed {
    execute_native(program, args, cwd, timeout, false).await
}

async fn execute_native(program: &Path, args: &[String], cwd: &Path, timeout: Duration, agy: bool) -> Executed {
    let mut child = match spawn_child(program, args, cwd, agy) {
        Ok(child) => child,
        Err(err) => return Executed { error: Some(err.to_string()), ..Executed::default() },
    };
    let (mut stdout, mut stderr) = take_output(&mut child);
    let collected = tokio::time::timeout(timeout, async {
        let (stdout, stderr) = tokio::join!(drain(stdout.take()), drain(stderr.take()));
        (stdout, stderr, child.wait().await)
    })
    .await;
    match collected {
        Ok((stdout, stderr, status)) => {
            let error = stdout.error.or(stderr.error).map(|error| format!("reading the native command's output failed: {error}"));
            Executed {
                code: status.ok().and_then(|status| status.code()),
                stdout: stdout.text,
                stderr: stderr.text,
                stdout_truncated: stdout.truncated,
                stderr_truncated: stderr.truncated,
                timed_out: false,
                error,
            }
        }
        Err(_) => {
            kill_tree(&mut child).await;
            Executed { timed_out: true, ..Executed::default() }
        }
    }
}

#[derive(Default)]
struct Captured {
    text: String,
    truncated: bool,
    error: Option<String>,
}

async fn drain(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> Captured {
    use tokio::io::AsyncReadExt;
    let Some(mut pipe) = pipe else { return Captured::default() };
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    let mut error = None;
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) => break,
            Ok(read) => {
                let room = OUTPUT_LIMIT as usize - bytes.len();
                if room > 0 {
                    bytes.extend_from_slice(&chunk[..read.min(room)]);
                }
                truncated |= read > room;
            }
            Err(err) => {
                error = Some(err.to_string());
                break;
            }
        }
    }
    Captured { text: String::from_utf8_lossy(&bytes).into_owned(), truncated, error }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
