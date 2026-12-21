use super::{Inventory, Listing, Plugin, catalog, read_json};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) fn list(home: &Path, cwd: &Path) -> Inventory {
    let config = omgui_exec::paths::tool_home("CLAUDE_CONFIG_DIR", home, ".claude");
    let cache = omgui_exec::paths::tool_home("CLAUDE_CODE_PLUGIN_CACHE_DIR", &config, "plugins");
    list_at(&config, &cache, cwd)
}

fn list_at(config: &Path, plugins: &Path, cwd: &Path) -> Inventory {
    let mut inventory = Inventory::default();
    read_installed(&plugins.join("installed_plugins.json"), config, cwd, &mut inventory.installed);
    if !inventory.installed.notices.is_empty() {
        inventory.available.notices.push("Install state is incomplete; catalog results may include installed plugins.".into());
    }
    if config.join("plugins/synced").read_dir().is_ok_and(|mut entries| entries.next().is_some()) {
        inventory
            .installed
            .notices
            .push("Plugins synced from claude.ai are not listed: Claude keeps no local install records for them.".into());
    }
    read_catalogs(&plugins.join("known_marketplaces.json"), &mut inventory.installed.rows, &mut inventory.available);
    inventory
}

fn read_installed(path: &Path, config: &Path, cwd: &Path, out: &mut Listing) {
    let value = match read_json::<Value>(path) {
        Ok(Some(value)) => value,
        Ok(None) => return,
        Err(err) => return out.notices.push(format!("Could not read Claude's installed plugin registry: {err}", err = err.message)),
    };
    let cwd = omgui_exec::paths::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let git = git_root(&cwd);
    let mut add = |id: String, install: Install| {
        let enabled = scope_enabled(install.scope.as_deref().unwrap_or("user"), install.project_path.as_deref().unwrap_or(&cwd), Some(config), &id);
        let local = install.install_path.as_deref().and_then(super::proven_dir);
        out.rows.push(Plugin::installed(id, install.version, install.scope, enabled, local));
    };
    let result = match value.get("version").and_then(Value::as_u64) {
        Some(2) => serde_json::from_value::<Registry>(value).map(|registry| {
            for (id, installs) in registry.plugins {
                if id.ends_with("@builtin") { continue }
                for install in installs.into_iter().filter(|install| visible(install, &cwd, git)) {
                    add(id.clone(), install);
                }
            }
        }),
        Some(1) => serde_json::from_value::<LegacyRegistry>(value).map(|registry| {
            for (id, install) in registry.plugins {
                if !id.ends_with("@builtin") {
                    add(id, Install { scope: Some("user".into()), project_path: None, version: install.version, install_path: install.install_path });
                }
            }
        }),
        Some(version) => return out.notices.push(format!("Claude's installed plugin registry uses unsupported version {version}.")),
        None => return out.notices.push("Claude's installed plugin registry has no supported version.".into()),
    };
    if let Err(err) = result { out.notices.push(format!("Invalid Claude plugin registry: {err}")); }
}

fn enabled(settings: &Path, id: &str) -> Option<bool> {
    match read_json::<Value>(settings) {
        Ok(None) => Some(true),
        Ok(Some(value)) => match value.get("enabledPlugins") {
            None => Some(true),
            Some(Value::Object(plugins)) => match plugins.get(id) {
                None => Some(true),
                Some(Value::Bool(enabled)) => Some(*enabled),
                Some(_) => None,
            },
            Some(_) => None,
        },
        Err(_) => None,
    }
}

pub(super) fn scope_enabled(scope: &str, cwd: &Path, config: Option<&Path>, id: &str) -> Option<bool> {
    let path = match scope {
        "project" => cwd.join(".claude").join("settings.json"),
        "local" => cwd.join(".claude").join("settings.local.json"),
        _ => config?.join("settings.json"),
    };
    enabled(&path, id)
}

fn read_catalogs(path: &Path, installed: &mut [Plugin], out: &mut Listing) {
    let marketplaces = match read_json::<BTreeMap<String, Value>>(path) {
        Ok(Some(marketplaces)) if !marketplaces.is_empty() => marketplaces,
        Ok(_) => return out.notices.push("No Claude plugin marketplaces are cached.".into()),
        Err(err) => return out.notices.push(format!("Could not read Claude's plugin marketplaces: {err}", err = err.message)),
    };
    for (name, marketplace) in marketplaces {
        let Some(location) = marketplace.get("installLocation").and_then(Value::as_str).map(Path::new).filter(|p| p.is_absolute()) else {
            out.notices.push(format!("No local catalog for marketplace {name}."));
            continue;
        };
        let source = &marketplace["source"];
        let path = if source["source"] == "file" || location.is_file() {
            location.to_owned()
        } else {
            let manifest = Path::new(source["path"].as_str().unwrap_or(".claude-plugin/marketplace.json"));
            if manifest.is_absolute() || manifest.components().any(|component| component == std::path::Component::ParentDir) {
                out.notices.push(format!("Invalid manifest path for marketplace {name}."));
                continue;
            }
            location.join(manifest)
        };
        let root = if location.is_dir() { location.to_owned() } else { path.parent().map_or_else(|| location.to_owned(), Path::to_owned) };
        catalog(out, &path, &name, installed, Some(&root));
        out.rows.retain(|plugin| !plugin.id.ends_with("@builtin"));
    }
}

fn visible(install: &Install, cwd: &Path, git: Option<&Path>) -> bool {
    match (install.scope.as_deref(), &install.project_path) {
        (Some("project" | "local"), Some(project)) => {
            let project = omgui_exec::paths::canonicalize(project).unwrap_or_else(|_| project.clone());
            cwd.starts_with(&project) || git.is_some_and(|git| git_root(&project) == Some(git))
        }
        (Some("project" | "local"), None) => false,
        _ => true,
    }
}

fn git_root(path: &Path) -> Option<&Path> {
    path.ancestors().find(|dir| {
        let git = dir.join(".git");
        git.join("HEAD").is_file() || git.is_file()
    })
}

#[derive(Deserialize)]
struct Registry {
    plugins: BTreeMap<String, Vec<Install>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Install {
    scope: Option<String>,
    project_path: Option<PathBuf>,
    version: Option<String>,
    #[serde(rename = "installPath", default)]
    install_path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct LegacyRegistry {
    plugins: BTreeMap<String, LegacyInstall>,
}

#[derive(Deserialize)]
struct LegacyInstall {
    version: Option<String>,
    #[serde(rename = "installPath", default)]
    install_path: Option<PathBuf>,
}

#[cfg(test)]
#[path = "claude_tests.rs"]
mod tests;
