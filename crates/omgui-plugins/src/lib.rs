mod platform;
mod actions;
mod claude;
mod details;
mod omp;
mod opencode;

pub use actions::{capabilities, preview, preview_with_row, run};
pub use details::details;

pub const AGY_MARKETPLACE: &str = "https://antigravity.google/docs/marketplace/#browse-marketplace-plugins";

pub use actions::agy::executable as agy_executable;

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct InstalledRegistry<T> {
    version: serde_json::Value,
    plugins: BTreeMap<String, T>,
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub rows: Vec<Plugin>,
    pub notices: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub catalog: Option<String>,
    pub version: Option<String>,
    pub scope: Option<String>,
    pub description: Option<String>,
    pub publisher: Option<String>,
    #[serde(skip)]
    pub category: Option<String>,
    pub homepage: Option<String>,
    pub source: Option<Source>,
    pub installed: Installed,
    #[serde(skip)]
    pub local: Option<PathBuf>,
    #[serde(skip)]
    pub install_policy: Option<String>,
    #[serde(skip)]
    pub auth_policy: Option<String>,
    #[serde(skip)]
    pub native_details: Option<Details>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Installed {
    #[default]
    No,
    Configured,
    Yes { enabled: Option<bool> },
}

impl Serialize for Installed {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            Self::No => "no",
            Self::Configured => "configured",
            Self::Yes { enabled: Some(true) } => "enabled",
            Self::Yes { enabled: Some(false) } => "disabled",
            Self::Yes { enabled: None } => "installed",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Path(PathBuf),
    Git { url: String, reference: Option<String>, subdir: Option<String> },
    Npm(String),
    Other(String),
}

impl Serialize for Source {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl std::fmt::Display for Source {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => write!(formatter, "{}", path.display()),
            Self::Git { url, reference, subdir } => {
                write!(formatter, "git {url}")?;
                match (reference, subdir) {
                    (Some(reference), Some(path)) => write!(formatter, " (ref {reference}, path {path})"),
                    (Some(reference), None) => write!(formatter, " (ref {reference})"),
                    (None, Some(path)) => write!(formatter, " (path {path})"),
                    (None, None) => Ok(()),
                }
            }
            Self::Npm(package) => write!(formatter, "npm {package}"),
            Self::Other(text) => formatter.write_str(text),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ComponentKind { Skill, Command, Agent, Rule, McpServer, Hook, Lsp, Extension }

impl ComponentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Skill => "Skills",
            Self::Command => "Commands",
            Self::Agent => "Agents",
            Self::Rule => "Rules",
            Self::McpServer => "MCP servers",
            Self::Hook => "Hooks",
            Self::Lsp => "LSP servers",
            Self::Extension => "Extensions",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Component {
    pub kind: ComponentKind,
    pub name: String,
}

impl Serialize for Component {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Row<'a> { kind: ComponentKind, label: &'static str, name: &'a str }
        Row { kind: self.kind, label: self.kind.label(), name: &self.name }.serialize(serializer)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Details {
    #[serde(flatten, serialize_with = "serialize_components")]
    pub components: Result<Vec<Component>, String>,
    pub facts: Vec<(&'static str, String)>,
    pub warnings: Vec<String>,
}

fn serialize_components<S: serde::Serializer>(components: &Result<Vec<Component>, String>, serializer: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct State<'a> { components: Option<&'a [Component]>, components_error: Option<&'a String> }
    State { components: components.as_deref().ok(), components_error: components.as_ref().err() }.serialize(serializer)
}

impl Default for Details {
    fn default() -> Self {
        Self { components: Err(String::new()), facts: Vec::new(), warnings: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionKind { AddMarketplace, Install, Update, Remove, Enable, Disable }

impl ActionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::AddMarketplace => "Add marketplace",
            Self::Install => "Install",
            Self::Update => "Update",
            Self::Remove => "Remove",
            Self::Enable => "Enable",
            Self::Disable => "Disable",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capability {
    Native(ActionKind),
    Handoff(ActionKind, String),
    Unavailable(ActionKind, String),
}

impl Serialize for Capability {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Row<'a> { kind: ActionKind, label: &'static str, mode: &'static str, text: Option<&'a str> }
        let (kind, mode, text) = match self {
            Self::Native(kind) => (*kind, "native", None),
            Self::Handoff(kind, text) => (*kind, "handoff", Some(text.as_str())),
            Self::Unavailable(kind, text) => (*kind, "unavailable", Some(text.as_str())),
        };
        Row { kind, label: kind.label(), mode, text }.serialize(serializer)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub harness: String,
    pub kind: ActionKind,
    pub target: String,
    pub scope: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    action: Action,
    program: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
    effects: Vec<String>,
    warnings: Vec<String>,
    reload: Option<&'static str>,
    expected: Option<Box<Plugin>>,
    opencode_edit: Option<opencode::Edit>,
}

impl Preview {
    pub fn action(&self) -> &Action { &self.action }
    pub fn cwd(&self) -> &Path { &self.cwd }
    pub fn effects(&self) -> &[String] { &self.effects }
    pub fn warnings(&self) -> &[String] { &self.warnings }
    pub fn reload(&self) -> Option<&str> { self.reload }

    pub fn command(&self) -> String {
        if self.opencode_edit.is_some() {
            return format!("Edit {}", self.program.display());
        }
        let program = self.program.to_string_lossy();
        std::iter::once(program.as_ref()).chain(self.args.iter().map(String::as_str))
            .map(|word| if shell_safe(word) { Cow::Borrowed(word) } else { Cow::Owned(omgui_exec::exec::shell_quote(word)) })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn program(&self) -> &Path { &self.program }
    fn args(&self) -> &[String] { &self.args }
}

fn shell_safe(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"@%_+=:,./-".contains(&byte))
}

fn serialize_harness<S: serde::Serializer>(action: &Action, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&action.harness)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Outcome {
    #[serde(rename = "harness", serialize_with = "serialize_harness")]
    pub action: Action,
    pub ok: bool,
    pub summary: String,
    pub code: Option<i32>,
    #[serde(skip)]
    pub stdout: String,
    pub stderr: String,
    pub reload: Option<String>,
}

type CatalogReader<'a> = dyn FnMut(&mut Listing, &Path, &str, Option<&Path>) + 'a;

impl Listing {
    fn metadata<T: serde::de::DeserializeOwned>(&mut self, path: &Path, label: impl std::fmt::Display) -> Option<T> {
        read_json(path).unwrap_or_else(|err| {
            self.notices.push(format!("Could not read {label}: {}", err.message));
            None
        })
    }

    fn noticed(message: String) -> Self {
        Self { rows: Vec::new(), notices: vec![message] }
    }

    fn with_catalog(mut self, available: bool, read: impl FnOnce(&mut Listing, &mut CatalogReader<'_>)) -> Self {
        if !available && self.rows.is_empty() { return self; }
        let mut catalog = Listing::default();
        if available && !self.notices.is_empty() {
            catalog.notices.push("Install state is incomplete; catalog results may include installed plugins.".into());
        }
        read(&mut catalog, &mut catalog_reader(&mut self.rows, available));
        if available { catalog } else { self }
    }
}

impl Plugin {
    fn installed(id: String, version: Option<String>, scope: Option<String>, enabled: Option<bool>, local: Option<PathBuf>) -> Self {
        let (name, catalog) = id.rsplit_once('@').filter(|(name, catalog)| !name.is_empty() && !catalog.is_empty())
            .map_or_else(|| (id.clone(), None), |(name, catalog)| (name.to_owned(), Some(catalog.to_owned())));
        Self { id, name, catalog, version, scope, local, installed: Installed::Yes { enabled }, ..Self::default() }
    }
}

fn valid_part(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn valid_repo_part(part: &str) -> bool {
    part != "." && part != ".." && valid_part(part)
}

fn canonical(path: &Path) -> PathBuf { omgui_exec::paths::canonicalize(path).unwrap_or_else(|_| path.to_owned()) }

fn proven_dir(path: &Path) -> Option<PathBuf> {
    let path = omgui_exec::paths::canonicalize(path).ok()?;
    path.is_dir().then_some(path)
}

fn resolve_local(root: Option<&Path>, source: &Path) -> Option<PathBuf> {
    let root = root?;
    if source.is_absolute()
        || !source.components().all(|part| matches!(part, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        return None;
    }
    omgui_exec::paths::confine(root, source).ok().filter(|path| path.is_dir())
}

pub async fn inventory(id: &str, program: &Path, cwd: &Path, available: bool) -> Listing {
    let read: fn(&Path, &Path, bool) -> Listing = match id {
        "opencode" if available => return Listing::noticed("No OpenCode gallery is available here. Enter an exact npm name, name@1.2.3, or an absolute local plugin path. OpenCode resolves it after restart.".into()),
        "opencode" => return opencode::installed(program, cwd).await,
        actions::agy::ID if available => return Listing::noticed(format!("Browse Antigravity's native catalog at {AGY_MARKETPLACE}.")),
        actions::agy::ID => return actions::agy::installed(program, cwd).await,
        "codex" => return codex(program, cwd, available).await.unwrap_or_else(Listing::noticed),
        "claude" => claude::list,
        "omp" => omp::list,
        _ => return Listing::noticed(format!("Plugin inventory is unsupported for {id}.")),
    };
    let Some(home) = omgui_exec::paths::home() else { return Listing::noticed("Cannot locate the harness home directory.".into()) };
    let cwd = cwd.to_owned();
    tokio::task::spawn_blocking(move || read(&home, &cwd, available))
        .await
        .unwrap_or_else(|err| Listing::noticed(err.to_string()))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> omgui_util_api::error::Result<Option<T>> {
    use omgui_util_api::error::{Context, fail};
    use omgui_util_api::error::Errc;
    use std::io::Read;

    const LIMIT: u64 = 8 * 1024 * 1024;
    let Some(meta) = omgui_fs::optional(path.metadata()).context(path.display())? else { return Ok(None) };
    if !meta.is_file() { return fail(Errc::Parse, format!("{} is not a regular metadata file", path.display())) }
    let options = crate::platform::metadata_options(true);
    let file = options.open(path).context(path.display())?;
    if !file.metadata().context(path.display())?.is_file() {
        return fail(Errc::Parse, format!("{} is not a regular metadata file", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).context(path.display())?;
    if bytes.len() as u64 > LIMIT { return fail(Errc::Parse, format!("{} exceeds the plugin metadata size limit", path.display())) }
    serde_json::from_slice(&bytes).map(Some).context(path.display())
}

fn catalog_reader(installed: &mut [Plugin], available: bool) -> impl FnMut(&mut Listing, &Path, &str, Option<&Path>) {
    let mut catalogs = HashMap::<String, HashMap<String, Vec<&mut Plugin>>>::new();
    let mut seen = HashSet::new();
    for row in installed {
        if let Some(market) = &row.catalog {
            let names = catalogs.entry(market.clone()).or_default();
            names.entry(row.name.clone()).or_default().push(row);
        }
    }
    move |out, path, catalog_name, root| {
        use serde_json::Value;
        let mut scopes = catalogs.get_mut(catalog_name);
        if !available && scopes.is_none() { return; }
        let manifest = match read_json::<Value>(path) {
            Ok(Some(manifest)) => manifest,
            Ok(None) => return out.notices.push(format!("No cached catalog for {catalog_name}. Refresh it in the harness.")),
            Err(err) => return out.notices.push(format!("Could not read catalog {catalog_name}: {err}")),
        };
        let Some(entries) = manifest["plugins"].as_array() else { return };
        let mut invalid = 0;
        for entry in entries {
            let Some(name) = field(entry, "name").filter(|_| entry["version"].is_null() || entry["version"].is_string()) else {
                invalid += 1;
                continue;
            };
            let installed_rows = scopes.as_mut().and_then(|scope| scope.get_mut(name));
            let is_available = installed_rows.is_none();
            if is_available != available { continue; }
            let source = entry.get("source").and_then(parse_source);
            let local = match &source {
                Some(Source::Path(path)) => resolve_local(root, path),
                _ => None,
            };
            let enrich = |row: &mut Plugin| {
                if row.version.is_none() { row.version = string(entry, "version"); }
                if row.description.is_none() { row.description = string(entry, "description"); }
                if row.publisher.is_none() { row.publisher = string_or_field(&entry["author"], "name"); }
                if row.category.is_none() { row.category = string(entry, "category"); }
                if row.homepage.is_none() { row.homepage = string(entry, "homepage"); }
            };
            if let Some(rows) = installed_rows {
                for row in rows {
                    enrich(row);
                    if row.source.is_none() { row.source.clone_from(&source); }
                    if row.local.is_none() { row.local.clone_from(&local); }
                }
            } else {
                let id = format!("{name}@{catalog_name}");
                if !seen.insert(id.clone()) { continue; }
                let mut row = Plugin {
                    id, name: name.into(), catalog: Some(catalog_name.into()),
                    source, local, ..Plugin::default()
                };
                enrich(&mut row);
                out.rows.push(row);
            }
        }
        if invalid != 0 { out.notices.push(format!("Skipped {invalid} invalid entries in catalog {catalog_name}.")); }
    }
}

fn field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(str::trim).filter(|text| !text.is_empty())
}

fn string(value: &serde_json::Value, key: &str) -> Option<String> {
    field(value, key).map(str::to_owned)
}

fn string_or_field(value: &serde_json::Value, key: &str) -> Option<String> {
    value.as_str().map(str::to_owned).or_else(|| string(value, key))
}

fn parse_source(value: &serde_json::Value) -> Option<Source> {
    if let Some(text) = value.as_str().map(str::trim).filter(|text| !text.is_empty()) {
        return Some(Source::Path(text.into()));
    }
    let get = |key| string(value, key);
    match value["source"].as_str()? {
        "git-subdir" | "git" | "github" => Some(Source::Git {
            url: get("url").or_else(|| field(value, "repo").map(|repo| format!("https://github.com/{repo}")))?,
            reference: get("ref").or_else(|| get("sha")).or_else(|| get("commit")),
            subdir: get("path"),
        }),
        "npm" => get("package").or_else(|| get("name")).map(Source::Npm),
        "" => None,
        other => Some(Source::Other(other.into())),
    }
}

fn codex_bundles(rows: &mut [Plugin], codex: &Path) {
    let part = |part: &str| {
        let mut components = Path::new(part).components();
        matches!(components.next(), Some(std::path::Component::Normal(_))) && components.next().is_none()
    };
    for row in rows.iter_mut().filter(|row| matches!(row.installed, Installed::Yes { .. })) {
        if row.local.is_none() && let (Some(catalog), Some(version)) = (row.catalog.as_deref(), row.version.as_deref())
            && [catalog, row.name.as_str(), version].into_iter().all(part) {
            let relative: PathBuf = ["plugins", "cache", catalog, row.name.as_str(), version].iter().collect();
            row.local = omgui_exec::paths::confine(codex, &relative).ok().filter(|path| path.is_dir());
        }
        let Some(manifest) = row.local.as_deref()
            .and_then(|root| omgui_exec::paths::confine(root, Path::new(".codex-plugin/plugin.json")).ok())
            .and_then(|path| read_json::<serde_json::Value>(&path).ok().flatten()) else { continue };
        let interface = &manifest["interface"];
        row.description = row.description.take().or_else(|| string(&manifest, "description")).or_else(|| string(interface, "shortDescription"));
        row.publisher = row.publisher.take().or_else(|| string(&manifest["author"], "name")).or_else(|| string(interface, "developerName"));
        row.homepage = row.homepage.take().or_else(|| string(&manifest, "homepage"));
        row.category = row.category.take().or_else(|| string(interface, "category"));
    }
}

async fn codex(program: &Path, cwd: &Path, available: bool) -> Result<Listing, String> {
    use omgui_exec::exec::{output, track_job};
    use std::io::ErrorKind;
    use std::time::Duration;

    let mut cmd = tokio::process::Command::new(omgui_exec::program::resolve(program));
    cmd.current_dir(cwd).args(["plugin", "list"]);
    let (seconds, timed_out, unsupported) = if available {
        cmd.arg("--available");
        (30, "Codex catalog download timed out after 30 s.", "This Codex version cannot list catalog plugins.")
    } else {
        (10, "Codex plugin discovery timed out.", "This Codex version does not support JSON plugin discovery.")
    };
    cmd.arg("--json");
    let failed = |error| format!("Could not run Codex plugin discovery: {error}");
    let mut cmd = track_job(cmd, "Codex plugin discovery".into()).map_err(failed)?;
    let output = tokio::time::timeout(Duration::from_secs(seconds), output(&mut cmd)).await
        .map_err(|_| timed_out)?.map_err(|error| match error.kind() {
            ErrorKind::NotFound => "Codex executable not found.".into(),
            _ => failed(error),
        })?;
    drop(cmd);
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(if message.contains("unrecognized subcommand") || message.contains("unexpected argument") {
            unsupported.into()
        } else if message.contains("failed to load configured marketplace") {
            "Codex could not load a configured marketplace. Check the catalog with the Codex CLI.".into()
        } else {
            format!("Codex plugin discovery failed ({}).", output.status)
        });
    }
    let mut listing = parse_codex(&output.stdout, available)?;
    if available {
        if String::from_utf8_lossy(&output.stderr).contains("failed to list remote marketplace") {
            listing.notices.push("Codex could not read its remote catalog; local results are shown.".into());
        }
        if listing.rows.is_empty() && listing.notices.is_empty() {
            listing.notices.push("Codex returned no plugins from its marketplaces.".into());
        }
        return Ok(listing);
    }
    drop(output);
    let Some(home) = omgui_exec::paths::home() else { return Ok(listing) };
    let codex = omgui_exec::paths::tool_home("CODEX_HOME", &home, ".codex");
    tokio::task::spawn_blocking(move || {
        codex_bundles(&mut listing.rows, &codex);
        listing
    }).await.map_err(|err| err.to_string())
}

fn codex_json(stdout: &[u8]) -> Result<serde_json::Value, String> {
    let text = String::from_utf8_lossy(stdout);
    let start = if text.starts_with('{') { 0 } else { text.find("\n{").ok_or("no JSON document")? + 1 };
    let payload = &text[start..];
    let json = if payload.contains("\r\n") {
        Cow::Owned(payload.replace("\r\n", "\n"))
    } else { Cow::Borrowed(payload) };
    serde_json::from_str(json.strip_suffix('\n').unwrap_or(&json)).map_err(|err| err.to_string())
}

fn parse_codex(stdout: &[u8], available: bool) -> Result<Listing, String> {
    let list: CodexList = codex_json(stdout).and_then(|json| serde_json::from_value(json).map_err(|err| err.to_string()))
        .map_err(|err| format!("Invalid Codex plugin inventory: {err}"))?;
    let (field, rows) = if available { ("available", list.available) } else { ("installed", list.installed) };
    let rows = rows.ok_or_else(|| format!("Invalid Codex plugin inventory: missing `{field}`."))?;
    Ok(Listing {
        rows: rows.into_iter().map(|row| {
            let local_source = row.source.filter(|source| source.source.as_deref() == Some("local"));
            let (local, source) = match local_source.and_then(|source| source.path) {
                Some(path) => (proven_dir(&path), Source::Path(path)),
                None => (None, Source::Other(format!("marketplace {}", row.marketplace_name))),
            };
            let installed = if row.installed.unwrap_or(!available) { Installed::Yes { enabled: row.enabled } } else { Installed::No };
            Plugin {
                id: row.plugin_id,
                name: row.name,
                catalog: Some(row.marketplace_name),
                version: row.version,
                scope: Some("user".into()),
                installed,
                source: Some(source),
                local,
                install_policy: row.install_policy,
                auth_policy: row.auth_policy,
                ..Plugin::default()
            }
        }).collect(),
        notices: Vec::new(),
    })
}

#[derive(Deserialize)]
struct CodexList {
    installed: Option<Vec<CodexRow>>,
    available: Option<Vec<CodexRow>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexRow {
    plugin_id: String,
    name: String,
    marketplace_name: String,
    version: Option<String>,
    installed: Option<bool>,
    enabled: Option<bool>,
    source: Option<CodexSource>,
    install_policy: Option<String>,
    auth_policy: Option<String>,
}

#[derive(Deserialize)]
struct CodexSource {
    source: Option<String>,
    path: Option<PathBuf>,
}

#[cfg(test)]
mod tests;
