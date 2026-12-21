use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use omgui_account_api::McpTransport;

use crate::spec::ServerSpec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum App {
    Claude,
    Cursor,
    Codex,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub app: App,
    pub path: PathBuf,
    pub project: Option<PathBuf>,
}

impl Source {
    fn read(&self, found: &mut Vec<Found>) -> Result<(), String> {
        let text = match std::fs::read_to_string(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            read => read.map_err(|e| format!("reading {}: {e}", self.path.display()))?,
        };
        let root = self.parse(&text).map_err(|e| format!("parsing {}: {e}", self.path.display()))?;
        let key = if self.app == App::Codex { "mcp_servers" } else { "mcpServers" };
        let local = self.project.as_ref().map(|project| &root["projects"][project.to_string_lossy().as_ref()]);
        for scope in std::iter::once(&root).chain(local) {
            let Some(servers) = scope[key].as_object() else { continue };
            let mut entries: Vec<_> = servers.iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            found.extend(entries.into_iter().map(|(name, entry)| Found { app: self.app, file: self.path.clone(), name: name.clone(), spec: entry_spec(name, entry) }));
        }
        Ok(())
    }

    fn parse(&self, text: &str) -> Result<Value, String> {
        if self.app == App::Codex {
            let table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
            serde_json::to_value(table).map_err(|e| e.to_string())
        } else {
            serde_json::from_str(text).map_err(|e| e.to_string())
        }
    }
}

fn entry_spec(name: &str, entry: &Value) -> Result<ServerSpec, String> {
    if !entry.is_object() { return Err("the entry isn't an object".into()); }
    let string = |key: &str| match &entry[key] {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.as_str())),
        _ => Err(format!("`{key}` isn't a string")),
    };
    let strings_map = |key: &str| match &entry[key] {
        Value::Null => Ok(BTreeMap::new()),
        Value::Object(items) => items.iter().map(|(name, value)| match value {
            Value::String(text) => Ok((name.clone(), text.clone())),
            Value::Number(_) | Value::Bool(_) => Ok((name.clone(), value.to_string())),
            _ => Err(format!("`{key}.{name}` isn't a string")),
        }).collect(),
        _ => Err(format!("`{key}` isn't a map")),
    };
    let http = match string("type")? {
        Some("http" | "streamable-http" | "streamableHttp") => true,
        None | Some("stdio") => false,
        Some("sse") => return Err("SSE servers aren't supported, only streamable HTTP".into()),
        Some(kind) => return Err(format!("transport `{kind}` isn't supported")),
    };
    if !entry["envFile"].is_null() {
        return Err("`envFile` isn't supported".into());
    }
    if let Some(var) = string("bearer_token_env_var")? {
        return Err(format!("the bearer token comes from the environment variable `{var}`, which isn't supported"));
    }
    if !strings_map("env_http_headers")?.is_empty() {
        return Err("headers taken from environment variables (`env_http_headers`) aren't supported".into());
    }
    if string("cwd")?.is_some() {
        return Err("a working directory (`cwd`) isn't supported".into());
    }
    let transport = match (string("command")?, string("url")?) {
        (Some(command), _) if !http => {
            let args = match &entry["args"] {
                Value::Null => Vec::new(),
                Value::Array(items) => items.iter().map(|item| item.as_str().map(str::to_owned).ok_or("`args` holds a non string")).collect::<Result<_, _>>()?,
                _ => return Err("`args` isn't a list".into()),
            };
            McpTransport::Stdio { command: command.into(), args, env: strings_map("env")? }
        }
        (_, Some(url)) => {
            let mut headers = strings_map("headers")?;
            headers.extend(strings_map("http_headers")?);
            if let Some(token) = string("bearer_token")? {
                headers.insert("Authorization".into(), format!("Bearer {token}"));
            }
            McpTransport::Http { url: url.into(), headers }
        }
        _ => return Err("the entry needs a `command` or a `url`".into()),
    };
    let mut spec = ServerSpec::new(name, transport).map_err(|e| e.message)?;
    spec.enabled = entry["enabled"] != false && entry["disabled"] != true;
    Ok(spec)
}

pub fn defaults(home: &Path, project: Option<&Path>) -> Vec<Source> {
    let source = |app, path: PathBuf, project: Option<&Path>| Source { app, path, project: project.map(Path::to_path_buf) };
    let mut files = vec![source(App::Claude, home.join(".claude.json"), project)];
    if let Some(project) = project {
        files.push(source(App::Claude, project.join(".mcp.json"), None));
    }
    files.push(source(App::Cursor, home.join(".cursor/mcp.json"), None));
    if let Some(project) = project {
        files.push(source(App::Cursor, project.join(".cursor/mcp.json"), None));
    }
    files.push(source(App::Codex, home.join(".codex/config.toml"), None));
    files
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub app: App,
    pub file: PathBuf,
    pub name: String,
    pub spec: Result<ServerSpec, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Imported(ServerSpec),
    Duplicate { existing: String },
    Unsupported { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportEntry {
    pub app: App,
    pub file: PathBuf,
    pub name: String,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    pub file: PathBuf,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub entries: Vec<ImportEntry>,
}

impl ImportReport {
    pub fn imported(&self) -> impl Iterator<Item = &ServerSpec> {
        self.entries.iter().filter_map(|entry| if let Outcome::Imported(spec) = &entry.outcome { Some(spec) } else { None })
    }
}

pub fn plan_found<'a>(existing: impl IntoIterator<Item = &'a ServerSpec>, found: impl IntoIterator<Item = Found>) -> ImportReport {
    let mut entries: Vec<_> = found.into_iter().map(|Found { app, file, name, spec }| {
        let outcome = spec.map_or_else(|reason| Outcome::Unsupported { reason }, Outcome::Imported);
        ImportEntry { app, file, name, outcome }
    }).collect();
    let mut known: Vec<&ServerSpec> = existing.into_iter().collect::<Vec<_>>();
    for entry in &mut entries {
        if let Outcome::Imported(spec) = &entry.outcome
            && let Some(other) = known.iter().find(|other| other.name == spec.name || other.same_server(spec))
        {
            entry.outcome = Outcome::Duplicate { existing: other.name.clone() };
        }
        if let Outcome::Imported(spec) = &entry.outcome { known.push(spec); }
    }
    ImportReport { entries }
}

pub fn scan(files: &[Source]) -> (Vec<Found>, Vec<FileError>) {
    let (mut found, mut errors) = (Vec::new(), Vec::new());
    for file in files {
        if let Err(message) = file.read(&mut found) {
            errors.push(FileError { file: file.path.clone(), message });
        }
    }
    (found, errors)
}
