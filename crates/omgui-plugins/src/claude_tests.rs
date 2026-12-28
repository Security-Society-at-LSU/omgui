use super::*;
use omgui_fs::testing::{fixture_tree, temporary_path};
use crate::{Installed, tests::write};
use serde_json::json;
use std::fs;

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let (temp, config) = temporary_path("config");
    let plugins = fixture_tree(config.join("plugins"));
    (temp, config, plugins)
}

fn write_json(path: &Path, value: &impl serde::Serialize) {
    write(path, &serde_json::to_string(value).unwrap());
}

fn catalog(checkout: &Path, manifest: &Value) -> Value {
    write_json(&checkout.join(".claude-plugin/marketplace.json"), manifest);
    json!({"installLocation": checkout.to_string_lossy(), "source": {"source": "git"}})
}

#[track_caller]
fn registry(plugins: &Path, entries: Value) {
    write_json(&plugins.join("installed_plugins.json"), &json!({"version": 2, "plugins": entries}));
}

#[test]
fn project_scopes_filter_to_the_workspace_and_keep_overlapping_scopes() {
    let (temp, config, plugins) = fixture();
    let project = temp.path().join("project");
    let nested = project.join("packages").join("app");
    let other = temp.path().join("other");
    for dir in [&nested, &other, &project.join(".git"), &temp.path().join(".git")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(project.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_ne!(git_root(&other), Some(temp.path()));
    registry(&plugins, json!({
        "alpha@market": [{"scope": "user", "version": "1.0"}],
        "beta@market": [
            {"scope": "project", "projectPath": project.to_string_lossy(), "version": "1.2"},
            {"scope": "user", "version": "1.1"}
        ],
        "gamma@market": [{"scope": "local", "projectPath": other.to_string_lossy(), "version": "2.0"}],
        "delta@market": [{"scope": "local", "projectPath": nested.to_string_lossy(), "version": "3.0"}],
        "epsilon@market": [{"scope": "local", "version": "9.0"}]
    }));
    let installed_plugins = list_at(&config, &plugins, &nested, false);
    let rows: Vec<_> = installed_plugins.rows.iter().map(|plugin| (plugin.id.as_str(), plugin.scope.as_deref())).collect();
    assert_eq!(
        rows,
        [
            ("alpha@market", Some("user")),
            ("beta@market", Some("project")),
            ("beta@market", Some("user")),
            ("delta@market", Some("local")),
        ]
    );
}

#[test]
fn missing_catalogs_keep_other_marketplaces_and_installed_rows() {
    let (temp, config) = temporary_path("config");
    let plugins = temp.path().join("custom-plugin-cache");
    let cached = temp.path().join("cached");
    let empty = fixture_tree(temp.path().join("empty-cache"));
    registry(&plugins, json!({
        "alpha@cached": [{"scope": "user", "version": "1.0"}]
    }));
    let catalog_path = cached.join("custom.json");
    let manifest = json!({"name": "cached", "plugins": [
        {"name": "alpha", "version": "1.0"},
        {"name": "delta", "version": "2.0"},
        {"name": "invalid", "version": 42}
    ]});
    write_json(&catalog_path, &manifest);
    let marketplaces = json!({
        "cached": {"installLocation": cached.to_string_lossy(), "source": {"source": "git", "path": "custom.json"}},
        "file": {"installLocation": catalog_path.to_string_lossy(), "source": {"source": "file"}},
        "empty": {"installLocation": empty.to_string_lossy()},
        "hosted": {"source": {"source": "claude.ai"}}
    });
    write_json(&plugins.join("known_marketplaces.json"), &marketplaces);
    let installed_plugins = list_at(&config, &plugins, temp.path(), false);
    let available_plugins = list_at(&config, &plugins, temp.path(), true);
    let installed: Vec<_> = installed_plugins.rows.iter().map(|plugin| plugin.id.as_str()).collect();
    assert_eq!(installed, ["alpha@cached"]);
    let available: Vec<_> = available_plugins.rows.iter().map(|plugin| plugin.id.as_str()).collect();
    assert_eq!(available, ["delta@cached", "alpha@file", "delta@file"]);
    assert!(available_plugins.notices.iter().any(|notice| notice.contains("Skipped 1 invalid")));
    assert!(available_plugins.notices.iter().any(|notice| notice.contains("catalog for empty")));
    assert!(available_plugins.notices.iter().any(|notice| notice.as_str() == "No local catalog for marketplace hosted."));
}

#[test]
fn legacy_registry_is_read_as_user_scope() {
    let (temp, config, plugins) = fixture();
    let registry = json!({"version": 1, "plugins": {
        "legacy@market": {"version": "0.9", "installedAt": "2025-01-01T00:00:00Z", "installPath": temp.path().join("legacy")}
    }});
    write_json(&plugins.join("installed_plugins.json"), &registry);
    let installed_plugins = list_at(&config, &plugins, temp.path(), false);
    assert_eq!(installed_plugins.rows.len(), 1);
    let plugin = &installed_plugins.rows[0];
    assert_eq!((plugin.id.as_str(), plugin.version.as_deref(), plugin.scope.as_deref()), ("legacy@market", Some("0.9"), Some("user")));
}

#[test]
fn unsupported_registry_version_and_synced_plugins_are_reported() {
    let (temp, config, plugins) = fixture();
    fs::create_dir_all(plugins.join("synced").join("example")).unwrap();
    fs::write(plugins.join("installed_plugins.json"), br#"{"version":3,"plugins":{}}"#).unwrap();
    let installed_plugins = list_at(&config, &plugins, temp.path(), false);
    assert!(installed_plugins.rows.is_empty());
    assert!(installed_plugins.notices.iter().any(|notice| notice.contains("unsupported version 3")));
    assert!(installed_plugins.notices.iter().any(|notice| notice.contains("synced from claude.ai")));
}

#[test]
fn catalog_entries_carry_metadata_and_resolve_sources_inside_the_checkout() {
    use crate::Source;
    let (temp, config, plugins) = fixture();
    let checkout = temp.path().join("checkout");
    fs::create_dir_all(checkout.join("plugins").join("good")).unwrap();
    let manifest = json!({"name": "market", "plugins": [
        {"name": "good", "version": "1.0", "description": "Nice", "author": {"name": "Ada"},
         "category": "review", "homepage": "https://example.com/good", "source": "./plugins/good"},
        {"name": "escape", "source": "../escape"}
    ]});
    let mut market = catalog(&checkout, &manifest);
    market["source"]["path"] = ".claude-plugin/marketplace.json".into();
    write_json(&plugins.join("known_marketplaces.json"), &json!({"market": market}));

    let available_plugins = list_at(&config, &plugins, temp.path(), true);
    let row = |name: &str| available_plugins.rows.iter().find(|plugin| plugin.name == name).unwrap();
    let good = row("good");
    assert_eq!(
        (good.description.as_deref(), good.publisher.as_deref(), good.category.as_deref(), good.homepage.as_deref()),
        (Some("Nice"), Some("Ada"), Some("review"), Some("https://example.com/good"))
    );
    assert_eq!(good.source, Some(Source::Path("./plugins/good".into())));
    assert_eq!(good.local, Some(omgui_exec::paths::canonicalize(checkout.join("plugins/good")).unwrap()));
    assert_eq!(row("escape").local, None);
}

#[test]
fn absolute_catalog_sources_are_shown_but_never_local() {
    let (temp, config, plugins) = fixture();
    let checkout = temp.path().join("checkout");
    let outside = fixture_tree(temp.path().join("outside"));
    let manifest = json!({"plugins": [{"name": "outside", "source": outside.to_string_lossy()}]});
    write_json(&plugins.join("known_marketplaces.json"), &json!({"market": catalog(&checkout, &manifest)}));

    let available_plugins = list_at(&config, &plugins, temp.path(), true);
    let row = &available_plugins.rows[0];
    assert_eq!(row.source, Some(crate::Source::Path(outside.clone())));
    assert_eq!(row.local, None);
}

#[test]
fn catalog_metadata_enriches_every_scope_of_an_installed_plugin() {
    let (temp, config, plugins) = fixture();
    let checkout = temp.path().join("checkout");
    let project = fixture_tree(temp.path().join("project"));
    registry(&plugins, json!({
        "alpha@market": [
            {"scope": "user", "version": "1.0"},
            {"scope": "project", "projectPath": project.to_string_lossy(), "version": "1.0"}
        ]
    }));
    let manifest = json!({"plugins": [
        {"name": "alpha", "description": "Nice"},
        {"name": "alpha", "description": "Later", "author": "Ada", "version": "9.0"}
    ]});
    write_json(&plugins.join("known_marketplaces.json"), &json!({"market": catalog(&checkout, &manifest)}));

    let installed_plugins = list_at(&config, &plugins, &project, false);
    let available_plugins = list_at(&config, &plugins, &project, true);
    assert_eq!(installed_plugins.rows.len(), 2);
    for row in installed_plugins.rows {
        assert_eq!((row.description.as_deref(), row.publisher.as_deref(), row.version.as_deref()), (Some("Nice"), Some("Ada"), Some("1.0")));
    }
    assert!(available_plugins.rows.is_empty());
}

#[test]
fn the_same_name_in_two_catalogs_stays_two_plugins() {
    let (temp, config, plugins) = fixture();
    let mut marketplaces = serde_json::Map::new();
    for name in ["one", "two"] {
        let checkout = temp.path().join(name);
        let manifest = json!({"plugins":[{"name":"dup","source":"./dup"}, {"name":"dup","source":"./later"}]});
        marketplaces.insert(name.into(), catalog(&checkout, &manifest));
    }
    write_json(&plugins.join("known_marketplaces.json"), &marketplaces);

    let available_plugins = list_at(&config, &plugins, temp.path(), true);
    let ids: Vec<_> = available_plugins.rows.iter().map(|plugin| plugin.id.as_str()).collect();
    assert_eq!(ids, ["dup@one", "dup@two"]);
    assert!(available_plugins.rows.iter().all(|row| row.source == Some(crate::Source::Path("./dup".into()))));
}

#[track_caller]
fn check_enabled(user: &str, settings: &str, local: Option<&str>, mut entries: Value, rows: &[(&str, &str, &str, Option<bool>)]) {
    let (temp, config, plugins) = fixture();
    let project = temp.path().join("project");
    for &(id, scope, version, _) in rows {
        let mut entry = json!({"scope": scope, "version": version});
        if scope != "user" {
            entry["projectPath"] = json!(project.to_string_lossy());
        }
        entries[id] = json!([entry]);
    }
    registry(&plugins, entries);
    write(&config.join("settings.json"), user);
    write(&project.join(".claude/settings.json"), settings);
    if let Some(text) = local {
        write(&project.join(".claude/settings.local.json"), text);
    }
    let installed_plugins = list_at(&config, &plugins, &project, false);
    let actual: Vec<_> = installed_plugins.rows.iter().map(|row| (row.id.as_str(), row.installed)).collect();
    let expected: Vec<_> = rows.iter().map(|&(id, _, _, enabled)| (id, Installed::Yes { enabled })).collect();
    assert_eq!(actual, expected);
}

#[test]
fn enabled_state_comes_from_the_scope_settings() {
    let user = r#"{"enabledPlugins":{"alpha@market":false}}"#;
    let project = r#"{"enabledPlugins":{"beta@market":true,"delta@market":false}}"#;
    let local = r#"{"enabledPlugins":{"gamma@market":false}}"#;
    let builtin = json!({"tool@builtin": [{"scope": "user", "version": "unknown"}]});
    check_enabled(user, project, Some(local), builtin, &[
        ("alpha@market", "user", "1.0", Some(false)),
        ("beta@market", "project", "2.0", Some(true)),
        ("delta@market", "project", "4.0", Some(false)),
        ("epsilon@market", "project", "5.0", Some(true)),
        ("gamma@market", "local", "3.0", Some(false)),
    ]);
}

#[test]
fn unreadable_or_ill_typed_settings_leave_the_enable_state_unknown() {
    let project = r#"{"enabledPlugins":{"beta@market":"yes","gamma@market":true}}"#;
    check_enabled("{not json", project, None, json!({}), &[
        ("alpha@market", "user", "1.0", None),
        ("beta@market", "project", "2.0", None),
        ("gamma@market", "project", "3.0", Some(true)),
    ]);
}

#[test]
fn builtin_catalog_rows_are_excluded() {
    let (temp, config, plugins) = fixture();
    let checkout = temp.path().join("checkout");
    let manifest = json!({"plugins":[{"name":"tool","source":"./tool"}]});
    write_json(&plugins.join("known_marketplaces.json"), &json!({"builtin": catalog(&checkout, &manifest)}));
    let available_plugins = list_at(&config, &plugins, temp.path(), true);
    assert!(available_plugins.rows.is_empty());
}

#[test]
fn installed_scopes_and_unavailable_catalogs_keep_separate_notices() {
    let (temp, config, plugins) = fixture();
    let checkout = temp.path().join("checkout");
    fs::create_dir_all(checkout.join("alpha")).unwrap();
    write(&config.join("plugins/synced/plugin.json"), "{}");
    registry(&plugins, json!({"alpha@market": [{"scope": "user"}]}));
    let manifest = json!({"plugins": [
        {"name": "alpha", "source": "./alpha", "description": "first"},
        {"name": "alpha", "version": 1},
        {"name": "beta", "description": "listed"},
        {"name": "beta", "description": "duplicate"}
    ]});
    let missing = temp.path().join("missing.json");
    write_json(&plugins.join("known_marketplaces.json"), &json!({
        "market": catalog(&checkout, &manifest),
        "other": {"installLocation": missing, "source": {"source": "file"}}
    }));
    let installed = list_at(&config, &plugins, temp.path(), false);
    assert_eq!(installed.rows.len(), 1);
    assert_eq!(installed.rows[0].description.as_deref(), Some("first"));
    assert_eq!(installed.rows[0].local, Some(omgui_exec::paths::canonicalize(checkout.join("alpha")).unwrap()));
    assert_eq!(installed.notices, ["Plugins synced from claude.ai are not listed: Claude keeps no local install records for them."]);
    let available = list_at(&config, &plugins, temp.path(), true);
    assert_eq!(available.rows.len(), 1);
    assert_eq!(available.rows[0].id, "beta@market");
    assert_eq!(available.rows[0].description.as_deref(), Some("listed"));
    assert_eq!(available.notices, [
        "Skipped 1 invalid entries in catalog market.",
        "No cached catalog for other. Refresh it in the harness.",
    ]);
}
