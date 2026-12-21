use super::{Installed, InstalledRegistry, Inventory, Listing, Plugin, catalog_reader, read_json};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub(super) fn list(home: &Path, cwd: &Path) -> Inventory {
    let config = omgui_exec::paths::tool_home("CLAUDE_CONFIG_DIR", home, ".claude");
    let cache = omgui_exec::paths::tool_home("CLAUDE_CODE_PLUGIN_CACHE_DIR", &config, "plugins");
    list_at(&config, &cache, cwd)
}

fn list_at(config: &Path, plugins: &Path, cwd: &Path) -> Inventory {
    let mut installed = Listing::default();
    read_installed(&plugins.join("installed_plugins.json"), config, cwd, &mut installed);
    let mut inventory = Inventory::from_installed(installed);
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
    let Some(value) = out.metadata::<Value>(path, "Claude's installed plugin registry") else { return };
    let cwd = super::canonical(cwd);
    let git = git_root(&cwd);
    let mut by_settings = HashMap::<PathBuf, Vec<usize>>::new();
    let mut add = |id: String, install: Install| {
        let scope = install.scope.as_deref().unwrap_or("user");
        let path = settings_path(scope, install.project_path.as_deref().unwrap_or(&cwd), Some(config)).expect("configured Claude home");
        by_settings.entry(path).or_default().push(out.rows.len());
        let local = install.install_path.as_deref().and_then(super::proven_dir);
        out.rows.push(Plugin::installed(id, install.version, install.scope, None, local));
    };
    let result = match value.get("version").and_then(Value::as_u64) {
        Some(2) => serde_json::from_value::<InstalledRegistry<Vec<Install>>>(value).map(|registry| {
            for (id, installs) in registry.plugins.into_iter().filter(|(id, _)| !id.ends_with("@builtin")) {
                for install in installs.into_iter().filter(|install| visible(install, &cwd, git)) {
                    add(id.clone(), install);
                }
            }
        }),
        Some(1) => serde_json::from_value::<InstalledRegistry<LegacyInstall>>(value).map(|registry| {
            for (id, install) in registry.plugins.into_iter().filter(|(id, _)| !id.ends_with("@builtin")) {
                add(id, Install { scope: Some("user".into()), project_path: None, version: install.version, install_path: install.install_path });
            }
        }),
        Some(version) => return out.notices.push(format!("Claude's installed plugin registry uses unsupported version {version}.")),
        None => return out.notices.push("Claude's installed plugin registry has no supported version.".into()),
    };
    if let Err(err) = result { out.notices.push(format!("Invalid Claude plugin registry: {err}")); }
    for (path, indices) in by_settings {
        let enabled = read_enabled(&path);
        for index in indices {
            let row = &mut out.rows[index];
            row.installed = Installed::Yes { enabled: enabled(&row.id) };
        }
    }
}

fn settings_path(scope: &str, cwd: &Path, config: Option<&Path>) -> Option<PathBuf> {
    Some(match scope {
        "project" => cwd.join(".claude").join("settings.json"),
        "local" => cwd.join(".claude").join("settings.local.json"),
        _ => config?.join("settings.json"),
    })
}

fn read_enabled(path: &Path) -> impl Fn(&str) -> Option<bool> {
    let settings = read_json::<Value>(path).ok().map(Option::unwrap_or_default);
    move |id| match settings.as_ref()?.get("enabledPlugins") {
        Some(plugins) => plugins.as_object()?.get(id).map_or(Some(true), Value::as_bool),
        None => Some(true),
    }
}

pub(super) fn scope_enabled(scope: &str, cwd: &Path, config: Option<&Path>, id: &str) -> Option<bool> {
    read_enabled(&settings_path(scope, cwd, config)?)(id)
}

fn read_catalogs(path: &Path, installed: &mut [Plugin], out: &mut Listing) {
    let marketplaces = match read_json::<BTreeMap<String, Value>>(path) {
        Ok(Some(marketplaces)) if !marketplaces.is_empty() => marketplaces,
        Ok(_) => return out.notices.push("No Claude plugin marketplaces are cached.".into()),
        Err(err) => return out.notices.push(format!("Could not read Claude's plugin marketplaces: {err}", err = err.message)),
    };
    let mut catalog = catalog_reader(installed);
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
        let root = if location.is_dir() { location } else { path.parent().unwrap_or(location) };
        catalog(out, &path, &name, Some(root));
    }
    out.rows.retain(|plugin| !plugin.id.ends_with("@builtin"));
}

fn visible(install: &Install, cwd: &Path, git: Option<&Path>) -> bool {
    match (install.scope.as_deref(), &install.project_path) {
        (Some("project" | "local"), Some(project)) => {
            let project = super::canonical(project);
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
#[serde(rename_all = "camelCase")]
struct Install {
    scope: Option<String>,
    project_path: Option<PathBuf>,
    version: Option<String>,
    install_path: Option<PathBuf>,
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
