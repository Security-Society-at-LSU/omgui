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
        Some(entry) if entry["enabled"] == false => "disabled",
        Some(_) => "enabled",
    }
}

fn plugin_scope(action: &Action) -> Result<&str, String> {
    match (action.harness.as_str(), action.scope.as_deref()) {
        ("codex", Some("user")) => Ok("user"),
        ("codex", _) => Err(CODEX_SCOPE.into()),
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
            plugin_scope(&action)?;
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
    match path.components().next() {
        Some(Component::CurDir | Component::ParentDir) => return local_dir(&cwd.join(path), source),
        _ if source.starts_with(".\\") || source.starts_with("..\\") => return local_dir(&cwd.join(path), source),
        Some(Component::RootDir | Component::Prefix(_)) => return local_dir(path, source),
        _ => {}
    }
    if let Some((scheme, rest)) = source.split_once("://") {
        return match scheme.to_ascii_lowercase().as_str() {
            "https" if valid_url(rest) => Ok(source.to_owned()),
            "https" => Err(format!("`{source}` is not a valid https URL.")),
            "http" => Err("Only https:// URLs are accepted; http:// is not secure.".into()),
            other => Err(format!("{other}:// sources are not supported. Use https:// or a local directory.")),
        };
    }
    if let Some(address) = source.strip_prefix("git@") {
        let valid = address.split_once(':').is_some_and(|(host, path)| valid_host(host) && repo_reference(path.trim_end_matches(".git")));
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
    match authority.rsplit_once(':') {
        Some((host, port)) => valid_host(host) && port.bytes().all(|byte| byte.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|port| port != 0),
        None => valid_host(authority),
    }
}

fn valid_host(host: &str) -> bool {
    !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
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
    let mut outcome = outcome_of(&preview);
    let result = match preview.action().harness.as_str() {
        "opencode" => {
            let result = super::opencode::apply(preview).await;
            if result.is_err() { outcome.reload = None; }
            result
        }
        agy::ID => agy::verify(&preview, &mut outcome).await,
        "omp" if preview.action().kind == ActionKind::AddMarketplace => verify_marketplace(&preview, None, &mut outcome).await,
        "omp" | "codex" => verify_plugin(&preview, None, &mut outcome).await,
        "claude" => {
            let config = omgui_exec::paths::home().map(|home| omgui_exec::paths::tool_home("CLAUDE_CONFIG_DIR", &home, ".claude"));
            verify_plugin(&preview, config.as_deref(), &mut outcome).await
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

    async fn plugin_list(&self) -> Result<Value, String> {
        let args = ["plugin".to_owned(), "list".to_owned(), "--json".to_owned()];
        let executed = execute_native(self.program(), &args, self.cwd(), LIST_TIMEOUT, false).await;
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
        let unreadable = |err: String| format!("`{harness} plugin list --json` printed unreadable JSON: {err}");
        if harness == "codex" {
            return super::codex_json(executed.stdout.as_bytes()).map_err(|err| match err.as_str() {
                "no JSON document" => "`codex plugin list --json` printed no JSON.".into(),
                _ => unreadable(err),
            });
        }
        let list: Value = serde_json::from_str(executed.stdout.trim()).map_err(|err| unreadable(err.to_string()))?;
        if harness == "claude" && !list.as_array().is_some_and(|rows| rows.iter().all(claude_list_row)) {
            return Err("Unrecognized Claude Code plugin list output.".into());
        }
        Ok(list)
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
        let executed = execute_native(preview.program(), preview.args(), preview.cwd(), TIMEOUT, false).await;
        let truncated = executed.stdout_truncated || executed.stderr_truncated;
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
            if let Some(row) = &result && row["outcome"] != "ok" {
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
        if self.action.harness == "claude" && result.is_none() {
            return Err("Claude Code reported no result.".into());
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

async fn verify_plugin(preview: &Preview, config: Option<&Path>, outcome: &mut Outcome) -> Result<String, String> {
    let action = preview.action();
    let (id, kind, harness) = (action.target.as_str(), action.kind, action.harness.as_str());
    let scope = plugin_scope(action)?;
    let cwd = preview.cwd();
    let before = preview.plugin_list().await.map_err(not_run)?;
    let (old, other) = plugin_entries(&before, harness, id, scope, cwd).map_err(not_run)?;
    let settings = || claude_other_settings(scope, cwd, config, id);
    let scope_enabled = || super::claude::scope_enabled(scope, cwd, config, id);

    let previous_settings = if harness == "claude" {
        let enabled = scope_enabled();
        match kind {
            ActionKind::Install if old.is_some() => return Err(format!("{id} is already installed at {scope} scope.")),
            ActionKind::Install => {}
            _ if old.is_none() => return Err(format!("{id} is not installed at {scope} scope.")),
            ActionKind::Enable if enabled.is_none() =>
                return Err(format!("Claude Code does not report whether {id} is enabled at {scope} scope.")),
            ActionKind::Enable if enabled == Some(true) => return Err(format!("{id} is already enabled at {scope} scope.")),
            ActionKind::Disable if enabled == Some(false) => return Err(format!("{id} is already disabled at {scope} scope.")),
            _ => {}
        }
        Some(settings())
    } else {
        match (harness, kind) {
            ("codex", ActionKind::Install) if old.is_some() => return Err(format!("{id} is already installed in Codex.")),
            ("codex", ActionKind::Remove) if old.is_none() => return Err(format!("{id} is not installed in Codex.")),
            _ => None,
        }
    };

    let (note, result) = outcome.execute_action(preview).await?;
    let after = preview.plugin_list().await.map_err(|e| preview.unverified(e))?;
    if let Some(previous) = previous_settings
        && (claude_other_scopes(&before, id, scope, cwd) != claude_other_scopes(&after, id, scope, cwd) || previous != settings())
    {
        return Err(format!("Claude Code reported success but {id} at another scope changed unexpectedly."));
    }
    let (target, remaining) = plugin_entries(&after, harness, id, scope, cwd).map_err(|e| preview.unverified(e))?;
    if other != remaining {
        return Err(format!("omp reported success but {id} at the other scope changed unexpectedly."));
    }

    let toggle = match (harness, kind) {
        ("claude", _) => scope_enabled(),
        ("omp", ActionKind::Enable | ActionKind::Disable) => old.zip(target).and_then(|(old, new)| {
            let was = old["enabled"] != false;
            let now = new["enabled"] != false;
            (was != now).then_some(now)
        }),
        _ => None,
    };
    let current = kind == ActionKind::Update && result.as_ref().is_some_and(|row| row["updateOutcome"] == "up_to_date");
    if !verified(kind, old, target, toggle, current) {
        if harness == "codex" {
            let state = if kind == ActionKind::Remove { "still installed" } else { "not installed" };
            return Err(format!("Codex reported success but {id} was {state}.{note}"));
        }
        let state = match kind {
            ActionKind::Remove => "installed",
            ActionKind::Update if old.is_some() && (target.is_some() || harness == "omp") => "unchanged",
            _ if harness == "omp" && kind != ActionKind::Update => observed(target),
            ActionKind::Enable => "disabled",
            ActionKind::Disable => "enabled",
            _ => "not installed",
        };
        let detail = if harness == "omp" { first_output(&outcome.stdout, &outcome.stderr) } else { String::new() };
        return Err(format!("{} reported success but {id} is still {state} at {scope} scope.{detail}{note}", preview.manager()));
    }

    let version = target.and_then(|row| row["version"].as_str());
    if current {
        let version = version.or_else(|| result.as_ref()?["newVersion"].as_str());
        return Ok(with_version(format_args!("Already at the latest version"), version, &note));
    }
    Ok(match kind {
        ActionKind::Install if harness == "codex" => with_version(format_args!("Installed {id} for Codex"), version, &note),
        ActionKind::Install | ActionKind::Update => {
            let done = if kind == ActionKind::Install { "Installed" } else { "Updated" };
            let manager = if harness == "claude" { " for Claude Code" } else { "" };
            with_version(format_args!("{done} {id}{manager} at {scope} scope"), version, &note)
        }
        ActionKind::Remove if harness == "codex" => format!("Removed {id} from Codex.{note}"),
        ActionKind::Remove => format!("Removed {id} from {} at {scope} scope.{note}", preview.manager()),
        ActionKind::Enable => format!("Enabled {id} at {scope} scope.{note}"),
        ActionKind::Disable => format!("Disabled {id} at {scope} scope.{note}"),
        ActionKind::AddMarketplace => unreachable!(),
    })
}

fn with_version(event: std::fmt::Arguments<'_>, version: Option<&str>, note: &str) -> String {
    match version {
        Some(version) => format!("{event} ({version}).{note}"),
        None => format!("{event}.{note}"),
    }
}

fn plugin_entries<'a>(list: &'a Value, harness: &str, id: &str, scope: &str, cwd: &Path) -> Result<(Option<&'a Value>, Vec<&'a Value>), String> {
    if harness == "omp" { return omp_entries(list, id, scope) }
    let mut target = None;
    let codex = harness == "codex";
    let rows: &[Value] = if codex { super::codex_installed_rows(list)? } else { list.as_array().expect("validated Claude inventory") };
    let project = (!codex).then(|| super::canonical(cwd));
    for row in rows {
        let selected = match &project {
            Some(cwd) => claude_is_match(row, id, scope, cwd),
            None => row["installed"] == true && row["pluginId"] == id,
        };
        if selected && target.replace(row).is_some() {
            let at = if codex { String::new() } else { format!(" at {scope} scope") };
            return Err(format!("`{harness} plugin list --json` lists {id} more than once{at}."));
        }
    }
    Ok((target, Vec::new()))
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
    entry["id"] == id && entry["scope"] == scope
        && (!matches!(scope, "project" | "local")
            || entry["projectPath"].as_str().is_some_and(|path| super::canonical(Path::new(path)) == cwd))
}

fn install_owned(entry: &Value) -> String {
    const FIELDS: [&str; 7] = ["id", "scope", "version", "installPath", "installedAt", "lastUpdated", "projectPath"];
    FIELDS.map(|key| entry[key].to_string()).join("\u{1f}")
}

fn claude_other_scopes(list: &Value, id: &str, scope: &str, cwd: &Path) -> Vec<String> {
    let cwd = super::canonical(cwd);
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

async fn execute_native(program: &Path, args: &[String], cwd: &Path, timeout: Duration, agy: bool) -> Executed {
    let mut child = match spawn_child(program, args, cwd, agy) {
        Ok(child) => child,
        Err(err) => return Executed { error: Some(err.to_string()), ..Executed::default() },
    };
    let (stdout, stderr) = take_output(&mut child);
    let collected = tokio::time::timeout(timeout, async {
        let (stdout, stderr) = tokio::join!(drain(stdout), drain(stderr));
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
    let error = loop {
        let read = match pipe.read(&mut chunk).await {
            Ok(0) => break None,
            Ok(read) => read,
            Err(error) => break Some(error.to_string()),
        };
        let keep = read.min(OUTPUT_LIMIT as usize - bytes.len());
        bytes.extend_from_slice(&chunk[..keep]);
        truncated |= keep < read;
    };
    Captured { text: String::from_utf8_lossy_owned(bytes), truncated, error }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
