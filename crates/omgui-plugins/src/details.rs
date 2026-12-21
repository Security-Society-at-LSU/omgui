use super::{Component, ComponentKind, Details, Plugin, read_json, string as text};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const UNKNOWN: &str = "Unknown until installed: the bundle is not on this computer.";
const LIMIT: usize = 1000;

pub async fn details(_harness: &str, plugin: &Plugin) -> Details {
    if let Some(details) = &plugin.native_details { return details.clone() }
    let local = plugin.local.clone();
    tokio::task::spawn_blocking(move || inspect(local.as_deref())).await.unwrap_or_default()
}

fn collect<T: Default>(item: Result<T, String>, problems: &mut Vec<String>) -> T {
    item.unwrap_or_else(|problem| {
        problems.push(problem);
        T::default()
    })
}

fn inspect(local: Option<&Path>) -> Details {
    let Some(root) = local.filter(|path| path.is_dir()) else {
        return Details { components: Err(UNKNOWN.into()), ..Details::default() };
    };
    let mut details = Details::default();
    let mut components = BTreeSet::new();
    let mut problems = Vec::new();

    for relative in [".claude-plugin/plugin.json", ".codex-plugin/plugin.json"] {
        let Some(manifest) = collect(object(root, relative), &mut problems) else { continue };
        for (label, value) in [("License", text(&manifest, "license")), ("Repository", repository(&manifest)), ("Keywords", keywords(&manifest))] {
            if let Some(value) = value && !details.facts.iter().any(|(known, _)| *known == label) { details.facts.push((label, value)) }
        }
        components.extend(named(&manifest, "lspServers").into_iter().map(|name| Component { kind: ComponentKind::Lsp, name }));
    }
    if let Some(apps) = collect(object(root, ".app.json"), &mut problems) {
        let apps = named(&apps, "apps");
        if !apps.is_empty() {
            details.warnings.push(format!("Connects to hosted apps: {}. Codex asks you to sign in to them.", listed(&apps)));
            details.facts.push(("Hosted apps", apps.join(", ")));
        }
    }
    for (path, name) in collect(children(root, "skills"), &mut problems) {
        if is_file(&path.join("SKILL.md")) { components.insert(Component { kind: ComponentKind::Skill, name }); }
    }
    for (kind, relative) in [(ComponentKind::Command, "commands"), (ComponentKind::Agent, "agents")] {
        for (path, _) in collect(children(root, relative), &mut problems) {
            if is_file(&path) && path.extension().is_some_and(|extension| extension == "md")
                && let Some(stem) = path.file_stem()
            {
                components.insert(Component { kind, name: stem.to_string_lossy().into_owned() });
            }
        }
    }
    if let Some(hooks) = collect(object(root, "hooks/hooks.json"), &mut problems) {
        for (name, _) in entries(&hooks, "hooks") {
            components.insert(Component { kind: ComponentKind::Hook, name: name.clone() });
        }
        details.warnings.push("Runs hooks: commands execute on harness events.".into());
    }
    if let Some(mcp) = collect(object(root, ".mcp.json"), &mut problems) {
        let mut shown = Vec::new();
        for (name, server) in entries(&mcp, "mcpServers") {
            components.insert(Component { kind: ComponentKind::McpServer, name: name.clone() });
            shown.push(command_line(name, server));
        }
        if !shown.is_empty() { details.warnings.push(format!("Starts MCP servers: {}.", listed(&shown))) }
    }
    if let Some(package) = collect(object(root, "package.json"), &mut problems)
        && let Some(extensions) = package["omp"]["extensions"].as_array().filter(|items| !items.is_empty())
    {
        components.extend(extensions.iter().filter_map(extension_name).map(|name| Component { kind: ComponentKind::Extension, name }));
        details.warnings.push("Loads executable extensions.".into());
    }
    details.components = if problems.is_empty() { Ok(components.into_iter().collect()) } else {
        Err(format!("Could not fully inspect the bundle: {}", problems.join("; ")))
    };
    details
}

fn is_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

fn object(root: &Path, relative: &str) -> Result<Option<Value>, String> {
    let path = omgui_exec::paths::confine(root, Path::new(relative)).map_err(|err| format!("{relative}: {err}"))?;
    match std::fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{relative}: {err}")),
        Ok(meta) if meta.file_type().is_symlink() => return Err(format!("{relative} is a symlink")),
        Ok(meta) if !meta.file_type().is_file() => return Err(format!("{relative} is not a regular file")),
        Ok(_) => {}
    }
    match read_json::<Value>(&path) {
        Ok(Some(value)) if value.is_object() => Ok(Some(value)),
        Ok(Some(_)) => Err(format!("{relative} is not a JSON object")),
        Ok(None) => Ok(None),
        Err(err) => Err(format!("{relative}: {err}", err = err.message)),
    }
}

fn entries<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = (&'a String, &'a Value)> {
    value[key].as_object().or_else(|| value.as_object()).into_iter().flatten().filter(|(name, _)| !name.is_empty())
}

fn repository(manifest: &Value) -> Option<String> {
    let repository = manifest.get("repository")?;
    repository.as_str().map(str::to_owned).or_else(|| text(repository, "url"))
}

fn keywords(manifest: &Value) -> Option<String> {
    let keywords: Vec<_> = manifest.get("keywords")?.as_array()?.iter().filter_map(Value::as_str).map(str::trim).filter(|word| !word.is_empty()).collect();
    (!keywords.is_empty()).then(|| keywords.join(", "))
}

fn extension_name(extension: &Value) -> Option<String> {
    extension.as_str().map(str::to_owned).or_else(|| text(extension, "name")).or_else(|| text(extension, "id"))
}

fn named(value: &Value, key: &str) -> Vec<String> {
    let Some(servers) = value.get(key) else { return Vec::new() };
    match servers {
        Value::Object(fields) => fields.keys().filter(|name| !name.is_empty()).cloned().collect(),
        Value::Array(items) => items.iter().filter_map(|item| item.as_str().map(str::to_owned).or_else(|| text(item, "name"))).collect(),
        _ => Vec::new(),
    }
}

fn command_line(name: &str, server: &Value) -> String {
    let Some(command) = text(server, "command") else { return name.to_owned() };
    let args = server["args"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let line = std::iter::once(command.as_str()).chain(args).collect::<Vec<_>>().join(" ");
    format!("{name} ({line})")
}

fn listed(items: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut text = items[..items.len().min(SHOWN)].join(", ");
    if items.len() > SHOWN { text.push_str(&format!(", and {} more", items.len() - SHOWN)) }
    text
}

fn children(root: &Path, relative: &str) -> Result<Vec<(PathBuf, String)>, String> {
    let dir = omgui_exec::paths::confine(root, Path::new(relative)).map_err(|err| format!("{relative}: {err}"))?;
    match std::fs::symlink_metadata(&dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("{relative}: {err}")),
        Ok(meta) if meta.file_type().is_symlink() => return Err(format!("{relative} is a symlink")),
        Ok(meta) if !meta.file_type().is_dir() => return Err(format!("{relative} is not a directory")),
        Ok(_) => {}
    }
    let entries = std::fs::read_dir(dir).map_err(|err| format!("{relative}: {err}"))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("{relative}: {err}"))?;
        if names.len() >= LIMIT { return Err(format!("{relative} lists more than {LIMIT} entries")) }
        if entry.file_type().is_ok_and(|kind| kind.is_symlink()) { continue }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') { continue }
        names.push((entry.path(), name));
    }
    Ok(names)
}

#[cfg(test)]
#[path = "details_tests.rs"]
mod tests;
