use omgui_settings_api::front_matter::{FrontMatter, split_front_matter};
use std::path::{Path, PathBuf};

use omgui_util_api::error::{Context, Errc, Error, Result, fail};
use omgui_fs::write_atomic;

use omgui_settings_api::selector::invalid;
use omgui_settings_api::selector::THINKING_LEVELS;
use super::yaml::{Yaml, YamlDocument, load_root, ystr, ystrs};

const MAX_NAME_LEN: usize = 64;

#[derive(Debug, Clone)]
pub struct AgentDefinition {
    open: String,
    close: String,
    front: YamlDocument,
    body: String,
}

impl AgentDefinition {
    pub fn new(name: &str, description: &str) -> Result<Self> {
        let front = YamlDocument::parse("", "agent")?;
        let mut def = Self { open: "---\n".into(), close: "---\n".into(), front, body: String::new() };
        def.set_name(name)?;
        def.set_description(description)?;
        Ok(def)
    }

    pub fn name(&self) -> &str { self.str_key("name").unwrap_or("") }
    pub fn description(&self) -> &str { self.str_key("description").unwrap_or("") }
    pub fn thinking_level(&self) -> Option<&str> { self.str_key("thinkingLevel") }
    pub fn tools(&self) -> Option<Vec<String>> { self.list_key("tools") }
    pub fn spawns(&self) -> Option<Vec<String>> { self.list_key("spawns") }
    pub fn body(&self) -> &str { &self.body }
    pub fn set_name(&mut self, name: &str) -> Result<()> { self.set("name", Some(ystr(name))) }
    pub fn set_description(&mut self, description: &str) -> Result<()> { self.set("description", Some(ystr(description))) }
    pub fn set_thinking_level(&mut self, level: Option<&str>) -> Result<()> { self.set("thinkingLevel", level.map(ystr)) }
    pub fn set_tools(&mut self, tools: Option<Vec<String>>) -> Result<()> { self.set("tools", tools.map(ystrs)) }
    pub fn set_spawns(&mut self, spawns: Option<Vec<String>>) -> Result<()> { self.set("spawns", spawns.map(ystrs)) }
    pub fn set_body(&mut self, body: impl Into<String>) { self.body = body.into() }

    pub fn model(&self) -> Option<Vec<String>> { self.list_key("model") }

    pub fn set_model(&mut self, mut models: Vec<String>) -> Result<()> {
        if self.front.strings(&["model"]).into_iter().flatten().eq(models.iter().map(String::as_str)) {
            return Ok(());
        }
        let value = match models.len() {
            0 => None,
            1 => models.pop().map(ystr),
            _ => Some(ystrs(models)),
        };
        self.set("model", value)
    }

    pub fn to_text(&self) -> String {
        let front = self.front.text();
        let crlf = self.open.ends_with("\r\n").then(|| front.replace('\n', "\r\n"));
        let front = crlf.as_deref().unwrap_or(front);
        format!("{}{front}{}{}", self.open, self.close, self.body)
    }

    fn set(&mut self, key: &str, value: Option<Yaml>) -> Result<()> {
        self.front.update(&[key], value).map(drop)
    }

    fn str_key(&self, key: &str) -> Option<&str> {
        self.front.get(&[key])?.as_str()
    }

    fn list_key(&self, key: &str) -> Option<Vec<String>> {
        Some(self.front.strings(&[key])?.map(str::to_owned).collect())
    }
}

const FRONT: &str = "agent frontmatter";

pub fn parse(text: &str) -> Result<AgentDefinition> {
    let FrontMatter { open, close, body, front, .. } = split_front_matter(text)?;
    let front = YamlDocument::parse(front, FRONT)?;
    Ok(AgentDefinition { open: open.to_owned(), close: close.to_owned(), front, body: body.to_owned() })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSource {
    User,
    Project,
}

#[derive(Debug, Clone)]
pub struct AgentFile {
    pub definition: AgentDefinition,
    pub path: PathBuf,
    pub source: AgentSource,
    pub enabled: bool,
}

pub struct AgentSummary {
    pub name: String,
    pub path: PathBuf,
    pub enabled: bool,
}

type Broken = Vec<(PathBuf, Error)>;
type Listing<T> = (Vec<T>, Broken);

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| path.display())
}

fn by_name<T>((mut files, mut broken): Listing<T>, name: impl Fn(&T) -> &str) -> Listing<T> {
    files.sort_by_cached_key(|item| name(item).to_lowercase());
    broken.sort_by(|a, b| a.0.cmp(&b.0));
    (files, broken)
}

fn scan(
    agent_dir: &Path,
    project: Option<&Path>,
    mut select: Option<&mut dyn FnMut(&Path) -> bool>,
    mut visit: impl FnMut(PathBuf, AgentSource, bool, std::fs::Metadata, &mut Broken),
) -> (Broken, Option<Vec<PathBuf>>) {
    let mut broken = Vec::new();
    let mut deferred = Some(Vec::new());
    let mut matched = false;
    let dirs = [(agent_dir.join("agents"), AgentSource::User)].into_iter().chain(project.map(|p| (p.join(".omp").join("agents"), AgentSource::Project)));
    for (dir, source) in dirs {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                broken.push((dir, Error::from(e)));
                deferred = None;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else { deferred = None; continue };
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
            let enabled = name.ends_with(".md");
            if !(enabled || name.ends_with(".md.disabled")) { continue }
            if let Some(matches) = &mut select {
                if entry.file_type().is_ok_and(|kind| !kind.is_file()) {
                    if deferred.is_some() && path.symlink_metadata().is_err() { deferred = None; }
                    continue;
                }
                if matched || !matches(&path) {
                    if let Some(paths) = &mut deferred { paths.push(path); }
                    continue;
                }
                matched = true;
            }
            let Ok(meta) = path.symlink_metadata() else { deferred = None; continue };
            if meta.is_file() { visit(path, source, enabled, meta, &mut broken); }
        }
    }
    (broken, deferred)
}

pub fn find_path(
    agent_dir: &Path, project: Option<&Path>, mut matches: impl FnMut(&Path) -> bool,
) -> Option<(PathBuf, impl FnOnce() -> bool)> {
    let mut selected = None;
    let (_, deferred) = scan(agent_dir, project, Some(&mut matches), |path, _, _, _, _| selected = Some(path));
    let complete = move || deferred.is_some_and(|paths| paths.iter().all(|path| path.symlink_metadata().is_ok()));
    Some((selected?, complete))
}

pub fn list(agent_dir: &Path, project: Option<&Path>) -> Listing<AgentFile> {
    let mut files = Vec::new();
    let (broken, _) = scan(agent_dir, project, None, |path, source, enabled, _, broken| {
        match read(&path).and_then(|text| parse(&text)) {
            Ok(definition) => files.push(AgentFile { definition, path, source, enabled }),
            Err(e) => broken.push((path, e)),
        }
    });
    files.sort_by(|a, b| a.path.cmp(&b.path));
    by_name((files, broken), |file| file.definition.name())
}

pub struct Discovery {
    entries: Vec<(PathBuf, bool, std::fs::Metadata)>,
    broken: Broken,
    complete: bool,
}

pub fn discover(agent_dir: &Path, project: Option<&Path>) -> Discovery {
    let mut entries = Vec::new();
    let (broken, deferred) = scan(agent_dir, project, None, |path, _, enabled, meta, _| entries.push((path, enabled, meta)));
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Discovery { entries, broken, complete: deferred.is_some() }
}

impl Discovery {
    pub fn metadata(&self) -> Option<impl Iterator<Item = (&Path, &std::fs::Metadata)>> {
        self.complete.then(|| self.entries.iter().map(|(path, _, meta)| (path.as_path(), meta)))
    }

    pub fn load(self) -> Listing<AgentSummary> {
        let mut broken = self.broken;
        let mut files = Vec::with_capacity(self.entries.len());
        for (path, enabled, _) in self.entries {
            let name = match path.symlink_metadata() {
                Ok(meta) if meta.is_file() => read(&path).and_then(|text| {
                    let root = load_root(&split_front_matter(&text)?.front, FRONT)?;
                    Ok(root["name"].as_str().unwrap_or_default().to_owned())
                }),
                Ok(_) => Err(invalid("agent", "not a regular file")),
                Err(e) => Err(Error::from(e)),
            };
            match name {
                Ok(name) => files.push(AgentSummary { name, path, enabled }),
                Err(e) => broken.push((path, e)),
            }
        }
        by_name((files, broken), |file| &file.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub message: String,
}

fn name_problem(name: &str) -> Option<String> {
    match name {
        "" => Some("is required".into()),
        _ if name.len() > MAX_NAME_LEN => Some(format!("must be at most {MAX_NAME_LEN} characters")),
        _ if name.starts_with('.') => Some("must not start with '.'".into()),
        _ if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) => Some("may only contain ASCII letters, digits, '-', '_' and '.'".into()),
        _ => None,
    }
}

pub fn validate(def: &AgentDefinition, known_tools: &[String], known_agents: &[String]) -> Vec<FieldError> {
    let mut errors = Vec::new();
    let mut push = |field: &'static str, message: String| errors.push(FieldError { field, message });
    let name = def.name();
    if let Some(problem) = name_problem(name) {
        push("name", format!("name {problem}"));
    }
    if def.description().trim().is_empty() {
        push("description", "description is required".into());
    }
    for (key, kind, known) in [("tools", "tool", known_tools), ("spawns", "agent", known_agents)] {
        for item in def.front.strings(&[key]).into_iter().flatten() {
            if key == "spawns" && item == name {
                push(key, "an agent cannot spawn itself".into());
            } else if !known.is_empty() && !known.iter().any(|entry| entry == item) {
                push(key, format!("unknown {kind} '{item}'"));
            }
        }
    }
    if let Some(level) = def.thinking_level().filter(|l| !THINKING_LEVELS.contains(l)) {
        push("thinkingLevel", format!("unknown thinking level '{level}'"));
    }
    if let Some(models) = def.front.strings(&["model"]) {
        let mut models = models.peekable();
        if models.peek().is_none() || models.any(|m| m.trim().is_empty()) {
            push("model", "model entries must not be empty".into());
        }
    }
    errors
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overwrite {
    No,
    Yes,
}

fn refuse_existing(path: &Path) -> Result<()> {
    if path.symlink_metadata().is_ok() {
        return fail(Errc::AlreadyExists, format!("{} already exists", path.display()));
    }
    Ok(())
}

pub fn write(dir: &Path, def: &AgentDefinition, overwrite: Overwrite) -> Result<PathBuf> {
    if let Some(problem) = name_problem(def.name()) {
        return Err(invalid("name", problem));
    }
    let path = dir.join(format!("{}.md", def.name()));
    if overwrite == Overwrite::No {
        refuse_existing(&path)?;
        refuse_existing(&path.with_added_extension("disabled"))?;
    }
    write_atomic(&path, def.to_text().as_bytes(), None).with_context(|| path.display())?;
    Ok(path)
}

pub fn set_enabled(path: &Path, enabled: bool) -> Result<PathBuf> {
    let name = path.to_string_lossy();
    let target = match name.strip_suffix(".disabled") {
        Some(stripped) if enabled && stripped.ends_with(".md") => PathBuf::from(stripped),
        None if !enabled && name.ends_with(".md") => path.with_added_extension("disabled"),
        _ => return Ok(path.to_owned()),
    };
    refuse_existing(&target)?;
    std::fs::rename(path, &target).with_context(|| path.display())?;
    Ok(target)
}

pub fn delete(path: &Path) -> Result<()> {
    std::fs::remove_file(path).with_context(|| path.display())
}

#[cfg(test)]
mod tests;
