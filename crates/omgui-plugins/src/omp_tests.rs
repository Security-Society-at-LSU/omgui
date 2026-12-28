use super::*;
use omgui_fs::testing::{fixture_dir, fixture_tree, temporary_path};
use crate::tests::write;

fn inventory(home: &Path, cwd: &Path, available: bool) -> Listing {
    let base = home.join(".omp");
    list_at(home, cwd, Path::new(".omp"), &base, &base, available)
}

fn write_catalog(home: &Path, name: &str, plugins: &str) -> String {
    let dir = home.join(".omp").join("catalogs");
    let path = dir.join(format!("{name}.json"));
    write(&path, &format!(r#"{{"name":"{name}","owner":{{"name":"owner"}},"plugins":[{plugins}]}}"#));
    path.display().to_string()
}

#[test]
fn lists_installed_available_and_runtime_entries() {
    let (_dir, home) = temporary_path("home");
    let plugins = home.join(".omp").join("plugins");
    write(&plugins.join("installed_plugins.json"), r#"{"version":2,"plugins":{"alpha@market":[{"scope":"user","version":"1.2.3","installPath":"/nowhere"}]}}"#);
    write(&plugins.join("omp-plugins.lock.json"), r#"{"plugins":{"dev-link":{"version":"9.9.9","enabled":true}}}"#);
    write(&plugins.join("node_modules/dev-link/package.json"), r#"{"name":"dev-link","version":"10.0.0"}"#);
    write(&plugins.join("package.json"), r#"{"dependencies":{"from-deps":"1.0.0","missing":"1.0.0"}}"#);
    write(&plugins.join("node_modules/from-deps/package.json"), r#"{"name":"from-deps","version":"1.0.0"}"#);
    let catalog = write_catalog(&home, "market", r#"{"name":"alpha","version":"1.0.0"},{"name":"beta","version":"2.0.0"}"#);
    write(&home.join(".omp").join("marketplaces.json"), &format!(r#"{{"version":1,"marketplaces":[{{"name":"market","catalogPath":{}}}]}}"#, serde_json::to_string(&catalog).unwrap()));
    let cwd = fixture_dir(home.join("work"));

    let installed_plugins = inventory(&home, &cwd, false);
    let available_plugins = inventory(&home, &cwd, true);

    let installed = |id: &str| installed_plugins.rows.iter().find(|plugin| plugin.id == id).unwrap();
    assert_eq!((installed("alpha@market").name.as_str(), installed("alpha@market").catalog.as_deref(), installed("alpha@market").version.as_deref(), installed("alpha@market").scope.as_deref()), ("alpha", Some("market"), Some("1.2.3"), Some("user")));
    assert_eq!((installed("dev-link").catalog.as_deref(), installed("dev-link").version.as_deref(), installed("dev-link").scope.as_deref()), (None, Some("10.0.0"), Some("user")));
    assert_eq!(installed("from-deps").version.as_deref(), Some("1.0.0"));
    assert!(!installed_plugins.rows.iter().any(|plugin| plugin.id == "missing"));
    assert!(available_plugins.rows.iter().any(|plugin| plugin.id == "beta@market" && plugin.version.as_deref() == Some("2.0.0") && plugin.scope.is_none()));
    assert!(installed_plugins.notices.is_empty() && available_plugins.notices.is_empty());
}

#[test]
fn corrupt_sources_are_reported_without_hiding_good_catalogs() {
    let (_dir, home) = temporary_path("home");
    let plugins = home.join(".omp").join("plugins");
    write(&plugins.join("installed_plugins.json"), r#"{"version":2,"plugins":[]}"#);
    let good = write_catalog(&home, "good", r#"{"name":"alpha","version":"1.0.0"}"#);
    let bad = home.join(".omp").join("catalogs").join("bad.json");
    write(&bad, "{not json");
    write(&home.join(".omp").join("marketplaces.json"), &format!(
        r#"{{"version":1,"marketplaces":[{{"name":"good","catalogPath":{}}},{{"name":"bad","catalogPath":{}}}]}}"#,
        serde_json::to_string(&good).unwrap(), serde_json::to_string(&bad.display().to_string()).unwrap()
    ));

    let installed_plugins = inventory(&home, &home, false);
    let available_plugins = inventory(&home, &home, true);

    assert_eq!(installed_plugins.notices.len(), 1);
    assert!(installed_plugins.notices[0].contains("installed_plugins.json"));
    assert!(available_plugins.notices.iter().any(|notice| notice.contains("bad")));
    assert!(available_plugins.notices.iter().any(|notice| notice.contains("Install state is incomplete")));
    assert!(available_plugins.rows.iter().any(|plugin| plugin.id == "alpha@good"));
}

#[test]
fn project_scope_uses_the_nearest_omp_ancestor() {
    let (_dir, home) = temporary_path("home");
    let project = home.join("project");
    let nested = fixture_tree(project.join("src").join("nested"));
    std::fs::create_dir(project.join(".git")).unwrap();
    write(&home.join(".omp").join("plugins").join("installed_plugins.json"), r#"{"version":2,"plugins":{"user@market":[{"scope":"user","version":"1.0.0"}]}}"#);
    write(&project.join(".omp").join("plugins").join("installed_plugins.json"), r#"{"version":2,"plugins":{"proj@market":[{"scope":"project","version":"2.0.0","installPath":"/nowhere"}]}}"#);

    let installed_plugins = inventory(&home, &nested, false);

    let row = |id: &str| installed_plugins.rows.iter().find(|plugin| plugin.id == id).unwrap();
    assert_eq!((row("user@market").scope.as_deref(), row("proj@market").scope.as_deref()), (Some("user"), Some("project")));
    assert_eq!(row("proj@market").catalog.as_deref(), Some("market"));
}

#[test]
fn project_scan_ignores_the_user_config_root() {
    let (_dir, home) = temporary_path("home");
    write(&home.join(".omp").join("plugins").join("installed_plugins.json"), r#"{"version":2,"plugins":{"user@market":[{"scope":"user","version":"1.0.0"}]}}"#);
    std::fs::create_dir_all(home.join("work")).unwrap();

    let installed_plugins = inventory(&home, &home.join("work"), false);

    assert_eq!(installed_plugins.rows.iter().filter(|plugin| plugin.scope.as_deref() == Some("project")).count(), 0);
}

#[test]
fn named_profile_reads_legacy_catalog_without_adopting_it() {
    let (dir, home) = temporary_path("home");
    let base = profiled(home.join(".omp"), profile_name("work").unwrap());
    let data = profiled(dir.path().join("xdg/omp"), profile_name("work").unwrap());
    let catalog = write_catalog(&home, "team", r#"{"name":"review"}"#);
    let registry = base.join("marketplaces.json");
    let original = format!(r#"{{"version":1,"marketplaces":[{{"name":"team","catalogPath":{}}}]}}"#, serde_json::to_string(&catalog).unwrap());
    write(&registry, &original);
    write(&data.join("plugins/installed_plugins.json"), r#"{"version":2,"plugins":{"notes@team":[{"scope":"user","version":"1.0"}]}}"#);

    let installed_plugins = list_at(&home, &home, Path::new(".omp"), &base, &data, false);
    let available_plugins = list_at(&home, &home, Path::new(".omp"), &base, &data, true);
    assert_eq!(installed_plugins.rows[0].id, "notes@team");
    assert_eq!(available_plugins.rows[0].id, "review@team");
    assert_eq!(std::fs::read_to_string(registry).unwrap(), original);
    assert!(!data.join("marketplaces.json").exists());
}

#[test]
fn installed_and_available_queries_keep_catalog_failures_on_the_correct_side() {
    let (_dir, home) = temporary_path("home");
    let config = home.join(".omp");
    let plugins = config.join("plugins");
    write(&plugins.join("installed_plugins.json"), r#"{"version":2,"plugins":{"alpha@team":[{"scope":"user"}]}}"#);
    let catalog = write_catalog(&home, "team", r#"{"name":"alpha","description":"One"},{"name":"beta"}"#);
    let inaccessible = fixture_tree(config.join("directory"));
    let manifest = serde_json::json!({"version":1, "marketplaces":[
        {"name":"unrelated", "catalogPath":inaccessible},
        {"name":"team", "catalogPath":catalog}
    ]});
    write(&config.join("marketplaces.json"), &manifest.to_string());
    let installed = inventory(&home, &home, false);
    assert!(installed.notices.is_empty());
    assert_eq!(installed.rows.len(), 1);
    assert_eq!(installed.rows[0].description.as_deref(), Some("One"));
    let available = inventory(&home, &home, true);
    assert_eq!(available.rows.len(), 1);
    assert_eq!(available.rows[0].id, "beta@team");
    assert_eq!(available.notices.len(), 1);
    assert!(available.notices[0].contains("Could not read catalog unrelated"));
    assert!(available.notices[0].contains("not a regular metadata file"));
}
