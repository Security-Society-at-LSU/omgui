use super::{Installed, Inventory, Listing, Plugin, Source, canonical, catalog, proven_dir, read_json};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct InstalledRegistry {
    version: serde_json::Value,
    plugins: BTreeMap<String, Vec<InstalledEntry>>,
}

#[derive(Deserialize)]
struct InstalledEntry {
    scope: Option<String>,
    version: Option<String>,
    #[serde(rename = "installPath")]
    install_path: Option<String>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct RuntimeConfig {
    plugins: Option<BTreeMap<String, LockEntry>>,
}

#[derive(Deserialize)]
struct LockEntry {
    enabled: Option<bool>,
}

#[derive(Deserialize, Default)]
struct Package {
    name: Option<String>,
    version: Option<String>,
    #[serde(default)]
    dependencies: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Marketplaces {
    version: serde_json::Value,
    marketplaces: Vec<Marketplace>,
}

#[derive(Deserialize)]
struct Marketplace {
    #[serde(default)]
    name: String,
    #[serde(rename = "catalogPath")]
    catalog_path: Option<String>,
}

pub(super) fn list(home: &Path, cwd: &Path) -> Inventory {
    let config = config_dir();
    let paths = match marketplace_paths(home) {
        Ok(paths) => paths,
        Err(message) => return Inventory::unavailable(message),
    };
    list_at(home, cwd, &config, &paths.base, &paths.root)
}

#[derive(Clone, Debug)]
pub(super) struct MarketplacePaths {
    pub base: PathBuf,
    pub root: PathBuf,
}

pub(super) fn marketplace_paths(home: &Path) -> Result<MarketplacePaths, String> {
    let profile = std::env::var("OMP_PROFILE").or_else(|_| std::env::var("PI_PROFILE")).unwrap_or_default();
    let profile = profile_name(&profile).map_err(|()| "Invalid omp profile name.".to_owned())?;
    let base = profiled(home.join(config_dir()), profile);
    let root = xdg_root(&base, profile).unwrap_or_else(|| base.clone());
    Ok(MarketplacePaths { base, root })
}

pub(super) fn marketplace_names(paths: &MarketplacePaths) -> Result<BTreeSet<String>, String> {
    match registry(&paths.base, &paths.root.join("marketplaces.json")) {
        Ok(None) => Ok(BTreeSet::new()),
        Ok(Some(registry)) if registry.version.as_u64() == Some(1) => {
            Ok(registry.marketplaces.into_iter().map(|marketplace| marketplace.name).filter(|name| !name.is_empty()).collect())
        }
        Ok(Some(registry)) => Err(format!("omp's marketplace registry has unsupported version {}.", registry.version)),
        Err(err) => Err(format!("Could not read omp's marketplace registry: {err}", err = err.message)),
    }
}

fn list_at(home: &Path, cwd: &Path, config: &Path, base: &Path, root: &Path) -> Inventory {
    let plugins = root.join("plugins");
    let mut installed = Listing::default();
    read_installed(&mut installed, &plugins, "user");
    read_runtime(&mut installed, &plugins);
    if let Some(project) = project_plugins(cwd, home, &home.join(config), config) {
        read_installed(&mut installed, &project, "project");
    }
    let mut inventory = Inventory::from_installed(installed);
    read_marketplaces(&mut inventory, home, base, root);
    inventory
}

fn read_installed(out: &mut Listing, plugins: &Path, fallback_scope: &str) {
    let path = plugins.join("installed_plugins.json");
    let Some(registry) = out.metadata::<InstalledRegistry>(&path, format_args!("{fallback_scope} omp plugin registry `{}`", path.display())) else { return };
    if !registry.version.is_number() {
        out.notices.push(format!("Ignoring {fallback_scope} omp plugin registry `{}` with an unsupported version.", path.display()));
        return;
    }
    for (id, entries) in registry.plugins {
        if id.is_empty() {
            continue;
        }
        for entry in entries {
            let InstalledEntry { scope, version, install_path, enabled } = entry;
            let scope = scope.filter(|scope| scope == "user" || scope == "project").unwrap_or_else(|| fallback_scope.to_owned());
            let local = install_path.and_then(|path| proven_dir(Path::new(&path)));
            out.rows.push(Plugin::installed(id.clone(), version, Some(scope), Some(enabled.unwrap_or(true)), local));
        }
    }
}

fn read_runtime(out: &mut Listing, plugins: &Path) {
    let label = "omp package metadata";
    let deps = out.metadata::<Package>(&plugins.join("package.json"), label).unwrap_or_default().dependencies;
    let lock = out.metadata::<RuntimeConfig>(&plugins.join("omp-plugins.lock.json"), label).and_then(|config| config.plugins).unwrap_or_default();
    let installs: HashSet<_> = out.rows.iter().filter_map(|row| row.local.clone()).collect();
    let module_dir = plugins.join("node_modules");
    let names: BTreeSet<_> = deps.keys().chain(lock.keys()).collect();
    for name in names.into_iter().filter(|name| package_name(name)) {
        let module = module_dir.join(name);
        if !deps.contains_key(name) && !installs.is_empty()
            && std::fs::canonicalize(&module).is_ok_and(|path| installs.contains(&path)) { continue }
        if let Some(package) = out.metadata::<Package>(&module.join("package.json"), format_args!("omp package {name}")) {
            let id = package.name.filter(|name| !name.is_empty()).unwrap_or_else(|| name.clone());
            out.rows.push(Plugin {
                name: id.clone(),
                id: id.clone(),
                version: package.version,
                scope: Some("user".into()),
                installed: Installed::Yes { enabled: lock.get(name.as_str()).and_then(|entry| entry.enabled) },
                source: Some(Source::Npm(id)),
                local: proven_dir(&module),
                ..Plugin::default()
            });
        }
    }
}

fn package_name(name: &str) -> bool {
    let valid = |part: &str| !part.is_empty() && part != "." && part != ".." && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
    match name.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').is_some_and(|(scope, name)| valid(scope) && valid(name)),
        None => valid(name),
    }
}

fn registry(base: &Path, path: &Path) -> omgui_util_api::error::Result<Option<Marketplaces>> {
    match read_json(path) {
        Ok(None) if path.parent() != Some(base) => read_json(&base.join("marketplaces.json")),
        result => result,
    }
}

fn read_marketplaces(inventory: &mut Inventory, home: &Path, base: &Path, root: &Path) {
    let path = root.join("marketplaces.json");
    let registry = match registry(base, &path) {
        Ok(Some(registry)) => registry,
        Ok(None) => return inventory.available.notices.push("No omp plugin marketplaces are configured.".into()),
        Err(err) => {
            inventory.available.notices.push(format!("Could not read omp marketplace registry: {err}", err = err.message));
            return;
        }
    };
    if registry.version.as_u64() != Some(1) {
        inventory.available.notices.push(format!("Ignoring omp marketplace registry `{}` with an unsupported version.", path.display()));
        return;
    }
    if registry.marketplaces.is_empty() {
        inventory.available.notices.push("No omp plugin marketplaces are configured.".into());
    }
    for marketplace in registry.marketplaces {
        if marketplace.name.is_empty() {
            inventory.available.notices.push(format!("Ignoring an unnamed entry in omp marketplace registry `{}`.", path.display()));
            continue;
        }
        let Some(catalog_path) = marketplace.catalog_path.filter(|path| !path.is_empty()) else {
            inventory.available.notices.push(format!("Marketplace {} has no cached catalog path.", marketplace.name));
            continue;
        };
        let catalog_path = expand_tilde(&catalog_path, home);
        if !catalog_path.is_absolute() {
            inventory.available.notices.push(format!("Invalid catalog path for marketplace {}.", marketplace.name));
            continue;
        }
        catalog(&mut inventory.available, &catalog_path, &marketplace.name, &mut inventory.installed.rows, catalog_path.parent());
    }
}

fn expand_tilde(path: &str, home: &Path) -> PathBuf {
    path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")).map_or_else(|| PathBuf::from(path), |rest| home.join(rest))
}

fn config_dir() -> PathBuf {
    std::env::var_os("PI_CONFIG_DIR").filter(|name| !name.is_empty()).map_or_else(|| PathBuf::from(".omp"), PathBuf::from)
}

fn profile_name(profile: &str) -> Result<Option<&str>, ()> {
    let profile = profile.trim();
    if profile.is_empty() || profile == "default" { return Ok(None) }
    let valid = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    (profile.len() <= 64 && valid(profile.as_bytes()[0]) && !profile.ends_with('.')
        && profile.bytes().all(|byte| valid(byte) || b"._-".contains(&byte))).then_some(Some(profile)).ok_or(())
}

fn profiled(root: PathBuf, profile: Option<&str>) -> PathBuf {
    match profile { Some(profile) => root.join("profiles").join(profile), None => root }
}

fn xdg_root(base: &Path, profile: Option<&str>) -> Option<PathBuf> {
    if !crate::platform::XDG_SUPPORTED { return None; }
    if profile.is_none() && std::env::var_os("PI_CODING_AGENT_DIR").is_some_and(|dir| !dir.is_empty() && Path::new(&dir) != base.join("agent")) {
        return None;
    }
    let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME")?);
    if !data.is_absolute() {
        return None;
    }
    let root = profiled(data.join("omp"), profile);
    root.is_dir().then_some(root)
}

fn project_plugins(cwd: &Path, home: &Path, user_config: &Path, legacy: &Path) -> Option<PathBuf> {
    let cwd = canonical(cwd);
    let user_config = canonical(user_config);
    let stops = [canonical(home), canonical(&std::env::temp_dir()), PathBuf::from("/tmp"), PathBuf::from("/var/tmp")];
    let path = cwd.ancestors().take_while(|dir| !stops.iter().any(|stop| stop.as_path() == *dir));
    let git = path.clone().find(|dir| dir.join(".git").exists());
    let legacy = (legacy != Path::new(".omp") && legacy.components().all(|component| matches!(component, std::path::Component::Normal(_)))).then_some(legacy);
    let mut fallback = None;
    for dir in path {
        let config = dir.join(".omp");
        if canonical(&config) == user_config { continue }
        let plugins = config.join("plugins");
        let old = legacy.map(|old| canonical(&dir.join(old))).filter(|old| old.starts_with(dir) && *old != user_config)
            .map(|old| old.join("plugins")).filter(|old| old.join("installed_plugins.json").exists());
        let foreign = git.is_none_or(|git| !dir.starts_with(git)) && config.join("agent").is_dir();
        if config.is_dir() && !foreign {
            return if plugins.join("installed_plugins.json").exists() { Some(plugins) } else { old.or(Some(plugins)) };
        }
        if old.is_some() { return old }
        if fallback.is_none() && dir.join(".git").exists() { fallback = Some(plugins); }
    }
    fallback
}

#[cfg(test)]
#[path = "omp_tests.rs"]
mod tests;
