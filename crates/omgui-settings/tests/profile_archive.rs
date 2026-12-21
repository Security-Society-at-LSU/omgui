use omgui_settings::app::{ActivityBarPlacement, Appearance, Bar, Button, Origin, Place, Profile, ProfileStore, TileDef, TileInstance, TilePresentation};
use omgui_settings_api::theme::ThemeRef;
use omgui_util_api::error::Errc;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

fn store() -> (tempfile::TempDir, ProfileStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles"));
    (dir, store)
}

fn themes_dir(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("themes")
}

fn rejected_archive(dir: &tempfile::TempDir, store: &ProfileStore, archive: Vec<u8>) -> Errc {
    let path = dir.path().join("bad.omgui-profile");
    fs::write(&path, archive).unwrap();
    let err = store.import(&path).unwrap_err();
    let profiles = dir.path().join("profiles");
    assert!(!profiles.exists() || fs::read_dir(profiles).unwrap().next().is_none(), "{err}");
    assert!(!themes_dir(dir).exists(), "{err}");
    err.code
}

fn write_asset(path: PathBuf, data: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn portable_profile(name: &str) -> Profile {
    Profile {
        name: name.to_owned(),
        appearance: Appearance { theme: ThemeRef("nord".to_owned()), overrides: toml::Table::new() },
        bars: vec![Bar { id: "main".to_owned(), place: Place::Topbar, buttons: vec!["run".to_owned()] }],
        buttons: vec![button("run", "Run")],
        ..Profile::default()
    }
}

fn themed_store(name: &str) -> (tempfile::TempDir, ProfileStore, String) {
    let (dir, store) = store();
    let mut profile = Profile::default();
    profile.appearance.theme = ThemeRef("nord".into());
    let slug = store.create(name, &profile).unwrap();
    (dir, store, slug)
}

fn import_clean(store: &ProfileStore, path: &Path) -> String {
    let (slug, notices) = store.import(path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    slug
}

fn export_clean(store: &ProfileStore, slug: &str, path: &Path) {
    let notices = store.export(slug, path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
}

fn write_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        let options = zip::write::SimpleFileOptions::default();
        if name.ends_with('/') {
            zip.add_directory(*name, options).unwrap();
        } else {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
    }
    zip.finish().unwrap().into_inner()
}
fn button(id: &str, label: &str) -> Button {
    Button {
        id: id.into(), label: label.into(),
        actions: serde_json::from_str(r#"[{"kind":"notify","value":"hi","when":"project"}]"#).unwrap(),
        ..Default::default()
    }
}

#[test]
fn import_migrates_v1_buttons_without_installing_executable_files() {
    let (dir, store) = store();
    let path = dir.path().join("old.omgui-profile");
    let profile = br#"version = 1
name = "Old"
origin = "local"
[[buttons]]
id = "run"
label = "Run"
steps = ["open: diff", "shell: echo hi"]
[[buttons]]
id = "inline"
label = "Inline"
script = 'print(1)'
[[buttons]]
id = "file"
label = "File"
file = 'sub/helper.rhai'
[[buttons]]
id = "missing"
label = "Missing"
file = 'absent.rhai'
"#;
    fs::write(&path, write_archive(&[("profile.toml", profile), ("scripts/sub/helper.rhai", b"print(2)")])).unwrap();
    let slug = import_clean(&store, &path);
    let migrated = store.load(&slug).unwrap();
    assert_eq!(migrated.origin, Origin::Imported);
    assert_eq!(migrated.version, 2);
    assert_eq!(serde_json::to_value(&migrated.buttons[0].actions).unwrap(), serde_json::json!([
        {"kind":"open", "value":"diff"}, {"kind":"shell", "value":"echo hi"}
    ]));
    assert_eq!(migrated.buttons[1].legacy.as_deref(), Some("print(1)"));
    assert_eq!(migrated.buttons[2].legacy.as_deref(), Some("print(2)"));
    assert_eq!(migrated.buttons[3].legacy.as_deref(), Some("Source unavailable: scripts/absent.rhai"));
    assert!(migrated.buttons[1..].iter().all(|b| b.actions.is_empty()));
    assert!(!store.dir(&slug).join("scripts").exists());
    store.export(&slug, &path).unwrap();
    let mut zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("profile.toml").unwrap(), &mut text).unwrap();
    assert_eq!(text.parse::<toml::Table>().unwrap()["version"].as_integer(), Some(2));
    assert_eq!(ProfileStore::decode(text.as_bytes()).unwrap().0, migrated);
}

#[test]
fn export_import_round_trips_profile_fonts_without_unreferenced_scripts() {
    let (tmp_a, store_a) = store();
    let slug = store_a.create("Portable", &portable_profile("Portable")).unwrap();
    let dir = store_a.dir(&slug);
    write_asset(dir.join("scripts/play.rhai"), "notify(\"play\");");
    write_asset(dir.join("scripts/sub/helper.rhai"), "fn helper() {}");
    write_asset(dir.join("fonts/code.ttf"), b"font-bytes");
    write_asset(dir.join("fonts/sub/heading.otf"), b"heading-bytes");
    write_asset(themes_dir(&tmp_a).join("nord.toml"), b"theme = \"nord\"");

    let zip_path = tmp_a.path().join("portable.omgui-profile");
    fs::write(&zip_path, b"old garbage").unwrap();
    export_clean(&store_a, &slug, &zip_path);

    let (tmp_b, store_b) = store();
    let imported_slug = import_clean(&store_b, &zip_path);
    assert_eq!(imported_slug, "portable");

    let mut expected = portable_profile("Portable");
    expected.origin = Origin::Imported;
    assert_eq!(store_b.load(&imported_slug).unwrap(), expected);

    let imported_dir = store_b.dir(&imported_slug);
    assert!(!imported_dir.join("scripts").exists());
    assert_eq!(fs::read(imported_dir.join("fonts/code.ttf")).unwrap(), b"font-bytes");
    assert_eq!(fs::read(imported_dir.join("fonts/sub/heading.otf")).unwrap(), b"heading-bytes");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord.toml")).unwrap(), b"theme = \"nord\"");
    assert_eq!(store_b.load(&imported_slug).unwrap().appearance.theme.0, "nord");
}

#[test]
fn tile_defs_and_scripts_travel_but_instances_stay_home() {
    let (tmp_a, store_a) = store();
    let tile = TileDef {
        id: "gh".into(), api: 2, title: "GitHub".into(), file: "tiles/gh.ts".into(),
        icon: None, instances: Default::default(), params: Default::default(), capabilities: vec!["shell".into()],
    };
    let mut missing = tile.clone();
    missing.id = "gone".into();
    missing.file = "gone.js".into();
    let profile = Profile { tiles: vec![tile.clone(), missing], ..Profile::default() };
    let slug = store_a.create("Tiled", &profile).unwrap();
    let dir = store_a.dir(&slug);
    write_asset(dir.join("scripts/tiles/gh.ts"), "function init() { return 0 }");
    store_a.save_tile_instance(&slug, "tile.gh", &TileInstance { saved: Some(1.into()), ..Default::default() }).unwrap();

    let zip_path = tmp_a.path().join("tiled.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert_eq!(notices, ["Script `gone.js` referenced by tile `gone` is not bundled"]);
    let names = archive_names(&zip_path);
    assert!(!names.iter().any(|n| n.starts_with("tiles/")), "{names:?}");

    let (_tmp_b, store_b) = store();
    let (slug_b, _) = store_b.import(&zip_path).unwrap();
    let imported = store_b.load(&slug_b).unwrap();
    assert_eq!(imported.origin, Origin::Imported);
    assert_eq!(imported.tiles, profile.tiles);
    assert_eq!(fs::read(store_b.dir(&slug_b).join("scripts/tiles/gh.ts")).unwrap(), b"function init() { return 0 }");
    assert_eq!(store_b.load_tile_instance(&slug_b, "tile.gh"), None);
}

#[test]
fn import_rejects_unsafe_entries_and_writes_nothing() {
    let (tmp, store) = store();
    let profile = ("profile.toml", b"name = 'X'".as_slice());
    for name in ["../evil", "/abs", "a\\b", "scripts/CON.rhai", "themes/LPT1.toml", "scripts/a:b.rhai"] {
        rejected_archive(&tmp, &store, write_archive(&[profile, (name, b"x")]));
    }
    rejected_archive(&tmp, &store, write_archive(&[profile, ("scripts/A.rhai", b"a"), ("scripts/a.rhai", b"b")]));

    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("profile.toml", options).unwrap();
    zip.write_all(b"name = \"Link\"\nversion = 1\n").unwrap();
    zip.add_symlink("scripts/ln.rhai", "play.rhai", options).unwrap();
    rejected_archive(&tmp, &store, zip.finish().unwrap().into_inner());
}

#[test]
fn import_twice_gives_suffixed_slugs() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("twice.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Portable\"\nversion = 1\n"),
    ])).unwrap();
    let (first, _) = store.import(&zip_path).unwrap();
    let (second, _) = store.import(&zip_path).unwrap();
    assert_eq!(first, "portable");
    assert_eq!(second, "portable-2");
}

#[test]
fn import_theme_collisions_rename_or_reuse() {
    type Entries<'a> = &'a [(&'a str, Option<&'a str>)];
    let cases: &[(&str, &str, usize, Entries<'_>)] = &[
        ("new-theme", "nord", 1, &[]),
        ("same", "nord", 1, &[("nord.toml", Some("same"))]),
        ("new-theme", "nord-portable-2", 3, &[("nord.toml", Some("existing-theme")), ("nord-portable.toml", Some("occupied"))]),
        ("new-theme", "nord-portable", 2, &[("nord.toml", None)]),
    ];
    for &(archive_theme, expected_ref, want_files, kept) in cases {
        let (tmp, store) = store();
        let themes = themes_dir(&tmp);
        fs::create_dir_all(&themes).unwrap();
        for (name, contents) in kept {
            match contents {
                Some(text) => fs::write(themes.join(name), text).unwrap(),
                None => fs::create_dir(themes.join(name)).unwrap(),
            }
        }
        let zip_path = tmp.path().join("theme.omgui-profile");
        fs::write(&zip_path, write_archive(&[
            ("profile.toml", b"name = \"Portable\"\nversion = 1\n[theme]\nname = \"nord\"\n"),
            ("themes/nord.toml", archive_theme.as_bytes()),
        ])).unwrap();
        let slug = import_clean(&store, &zip_path);
        assert_eq!(slug, "portable");
        let profile = store.load(&slug).unwrap();
        assert_eq!(profile.appearance.theme.0, expected_ref);
        assert_eq!(fs::read(themes.join(format!("{expected_ref}.toml"))).unwrap(), archive_theme.as_bytes());
        assert_eq!(fs::read_dir(&themes).unwrap().count(), want_files);
        for (name, contents) in kept {
            match contents {
                Some(text) => assert_eq!(fs::read(themes.join(name)).unwrap(), text.as_bytes()),
                None => assert!(themes.join(name).is_dir()),
            }
        }
    }
}

#[test]
fn import_rejects_archives_over_the_limits() {
    let (tmp, store) = store();
    let names: Vec<String> = (0..501).map(|i| format!("scripts/s{i}.rhai")).collect();
    let mut entries: Vec<(&str, &[u8])> = vec![("profile.toml", b"name = \"Many\"\nversion = 1\n".as_slice())];
    entries.extend(names.iter().map(|n| (n.as_str(), [].as_slice())));
    assert_eq!(rejected_archive(&tmp, &store, write_archive(&entries)), Errc::Rejected);

    let big = write_archive(&[
        ("profile.toml", b"name = \"Big\"\nversion = 1\n"),
        ("scripts/big.rhai", &vec![0u8; 60 * 1024 * 1024]),
    ]);
    assert_eq!(rejected_archive(&tmp, &store, big), Errc::Rejected);
}

#[test]
fn export_charges_only_written_entries_across_the_profile_and_theme() {
    let (tmp, store, slug) = themed_store("Budget");
    let fonts = store.dir(&slug).join("fonts");
    fs::create_dir_all(&fonts).unwrap();
    fs::File::create(fonts.join("000.ttf")).unwrap().set_len(50 * 1024 * 1024).unwrap();
    for n in 1..=497 {
        fs::write(fonts.join(format!("{n:03}.ttf")), []).unwrap();
    }
    folder_theme(&tmp, "nord", b"name='Nord'", &[("tail.ttf", b"font")]);
    let theme = themes_dir(&tmp).join("nord");
    for name in ["images", "icons"] {
        fs::create_dir(theme.join(name)).unwrap();
        fs::write(theme.join(name).join("last.png"), b"last").unwrap();
    }
    let dest = tmp.path().join("budget.omgui-profile");
    let notices = store.export(&slug, &dest).unwrap();
    assert_eq!(notices.len(), 3);
    for (notice, asset) in notices.iter().zip(["Font `000.ttf`", "Icon `last.png`", "Font `tail.ttf`"]) {
        assert!(notice.starts_with(asset) && notice.contains("limits"), "{notice}");
    }
    let mut zip = zip::ZipArchive::new(fs::File::open(dest).unwrap()).unwrap();
    assert_eq!(zip.len(), 500);
    assert_eq!(zip.by_index(0).unwrap().name().unwrap(), "profile.toml");
    assert_eq!(zip.by_index(498).unwrap().name().unwrap(), "themes/nord/theme.toml");
    assert_eq!(zip.by_index(499).unwrap().name().unwrap(), "themes/nord/images/last.png");
}

#[test]
fn import_ignores_unknown_entries_with_notices() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("clean.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Clean\"\nversion = 1\n"),
        ("README.md", b"docs"),
        ("extra/", b""),
        ("scripts/notes.txt", b"not a script"),
        ("themes/nord.toml", b"theme"),
    ])).unwrap();
    let (slug, notices) = store.import(&zip_path).unwrap();
    assert_eq!(slug, "clean");
    assert_eq!(notices.len(), 4, "{notices:?}");
    for name in ["README.md", "extra/", "notes.txt", "nord"] {
        assert!(notices.iter().any(|n| n.contains(name)), "{name} missing from {notices:?}");
    }
    assert_eq!(fs::read_dir(store.dir(&slug)).unwrap().count(), 1);
    assert!(!themes_dir(&tmp).exists());
    assert_eq!(store.load(&slug).unwrap().appearance.theme.0, "system");
}

#[test]
fn import_requires_a_valid_profile_toml_before_writing() {
    let (tmp, store) = store();
    for entry in [("scripts/x.rhai", b"print(1);".as_slice()), ("profile.toml", b"not toml [")] {
        assert_eq!(rejected_archive(&tmp, &store, write_archive(&[entry])), Errc::Parse);
    }
}

#[test]
fn export_skips_missing_or_unreadable_assets_with_warnings() {
    let mut p = portable_profile("Warny");
    p.tiles = ["present", "gone"].map(|id| TileDef {
        id: id.into(), api: 1, title: id.into(), file: format!("{id}.rhai").into(), icon: None,
        instances: Default::default(), params: Default::default(), capabilities: vec![],
    }).into();
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link_scripts;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as link_scripts;
    for (name, scripts, file, missing) in [
        ("Warny", "scripts", "present.rhai", "gone.rhai"),
        ("Linked", "real-scripts", "play.rhai", "play.rhai"),
    ] {
        let (src, exporter) = store();
        p.tiles[0].file = file.into();
        let slug = exporter.create(name, &p).unwrap();
        let dir = exporter.dir(&slug);
        write_asset(dir.join(scripts).join(file), b"print(1);");
        if scripts != "scripts" && link_scripts(dir.join(scripts), dir.join("scripts")).is_err() {
            return;
        }
        write_asset(themes_dir(&src).join("nord.toml"), b"theme");
        let path = src.path().join("export.omgui-profile");
        let notices = exporter.export(&slug, &path).unwrap();
        assert!(notices.iter().any(|n| n.contains(missing)), "{notices:?}");
        let (_dest, importer) = store();
        let (imported, _) = importer.import(&path).unwrap();
        assert_eq!(imported, name.to_ascii_lowercase());
        let installed = importer.dir(&imported).join("scripts");
        assert!(!installed.join(missing).exists());
        if file != missing { assert!(installed.join(file).is_file()); }
    }
}

#[test]
fn export_snapshot_archives_the_live_profile() {
    let (tmp_a, store_a) = store();
    let slug = store_a.create("Disk", &portable_profile("Disk")).unwrap();
    let live = Profile {
        name: "Live".to_owned(),
        transcript_style: TilePresentation::Detailed,
        composer_style: TilePresentation::Compact,
        sidebar_style: TilePresentation::Detailed,
        show_usage_summary: false,
        show_single_tab: false,
        activity_bar: ActivityBarPlacement::Bottom,
        activity_labels: false,
        compact_sessions: false,
        activity_pins: vec!["terminal".into(), "bar.review".into(), "files".into()],
        buttons: vec![button("hi", "Hi")],
        ..Profile::new(Appearance::default(), true)
    };
    let zip_path = tmp_a.path().join("live.omgui-profile");
    let notices = store_a.export_snapshot(&slug, &live, &zip_path).unwrap();
    assert!(notices.is_empty(), "{notices:?}");
    let (_tmp_b, store_b) = store();
    let slug2 = import_clean(&store_b, &zip_path);
    assert_eq!(slug2, "live");
    assert_eq!(store_b.load(&slug2).unwrap(), Profile { origin: Origin::Imported, ..live });
}

fn folder_theme(tmp: &tempfile::TempDir, id: &str, toml: &[u8], fonts: &[(&str, &[u8])]) {
    let folder = themes_dir(tmp).join(id);
    fs::create_dir_all(folder.join("fonts")).unwrap();
    fs::write(folder.join("theme.toml"), toml).unwrap();
    for (name, bytes) in fonts {
        fs::write(folder.join("fonts").join(name), bytes).unwrap();
    }
}

fn archive_names(path: &Path) -> Vec<String> {
    let archive = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut names: Vec<String> = archive.file_names().map(|n| n.unwrap().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn folder_theme_with_fonts_round_trips() {
    let (tmp_a, store_a, slug) = themed_store("Folder");
    let theme = b"name = \"Nord\"\nbase = \"dark\"\n";
    folder_theme(&tmp_a, "nord", theme, &[("Nord.TTF", b"nord-font"), ("readme.txt", b"not a font")]);

    let zip_path = tmp_a.path().join("folder.omgui-profile");
    export_clean(&store_a, &slug, &zip_path);
    assert_eq!(archive_names(&zip_path), ["fonts/Nord.TTF", "profile.toml", "themes/nord.toml"]);

    let (tmp_b, store_b) = store();
    let slug2 = import_clean(&store_b, &zip_path);
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord.toml")).unwrap(), theme);
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord");
    assert_eq!(fs::read(store_b.dir(&slug2).join("fonts/Nord.TTF")).unwrap(), b"nord-font");
}

#[test]
fn folder_theme_font_clashes_rename_the_theme_font() {
    let (tmp_a, store_a, slug) = themed_store("Clash");
    let fonts = store_a.dir(&slug).join("fonts");
    fs::create_dir_all(&fonts).unwrap();
    fs::write(fonts.join("mine.ttf"), b"profile-font").unwrap();
    fs::write(fonts.join("same.otf"), b"shared-font").unwrap();
    folder_theme(&tmp_a, "nord", b"name = \"Nord\"\n", &[
        ("mine.ttf", b"theme-font"),
        ("same.otf", b"shared-font"),
        ("extra.ttc", b"extra-font"),
    ]);

    let zip_path = tmp_a.path().join("clash.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("mine.ttf") && notices[0].contains("nord") && notices[0].contains("mine-2.ttf"), "{notices:?}");
    assert_eq!(archive_names(&zip_path), ["fonts/extra.ttc", "fonts/mine-2.ttf", "fonts/mine.ttf", "fonts/same.otf", "profile.toml", "themes/nord.toml"]);

    let (tmp_b, store_b) = store();
    let slug2 = import_clean(&store_b, &zip_path);
    let imported = store_b.dir(&slug2).join("fonts");
    assert_eq!(fs::read(imported.join("mine.ttf")).unwrap(), b"profile-font");
    assert_eq!(fs::read(imported.join("mine-2.ttf")).unwrap(), b"theme-font");
    assert_eq!(fs::read(imported.join("same.otf")).unwrap(), b"shared-font");
    assert_eq!(fs::read(imported.join("extra.ttc")).unwrap(), b"extra-font");

    let re_zip = tmp_b.path().join("clash-re.omgui-profile");
    export_clean(&store_b, &slug2, &re_zip);
    assert_eq!(archive_names(&re_zip), ["fonts/extra.ttc", "fonts/mine-2.ttf", "fonts/mine.ttf", "fonts/same.otf", "profile.toml", "themes/nord.toml"]);
}

#[test]
fn folder_theme_font_rename_avoids_taken_names() {
    let (tmp_a, store_a, slug) = themed_store("Clash2");
    let fonts = store_a.dir(&slug).join("fonts");
    fs::create_dir_all(&fonts).unwrap();
    fs::write(fonts.join("mine.ttf"), b"profile-font").unwrap();
    fs::write(fonts.join("mine-2.ttf"), b"taken-name").unwrap();
    fs::write(fonts.join("mine-3.ttf"), b"taken-name-3").unwrap();
    folder_theme(&tmp_a, "nord", b"name = \"Nord\"\n", &[("MINE.TTF", b"theme-font")]);

    let zip_path = tmp_a.path().join("clash2.omgui-profile");
    let notices = store_a.export(&slug, &zip_path).unwrap();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("MINE.TTF") && notices[0].contains("MINE-4.TTF"), "{notices:?}");
    assert_eq!(archive_names(&zip_path), ["fonts/MINE-4.TTF", "fonts/mine-2.ttf", "fonts/mine-3.ttf", "fonts/mine.ttf", "profile.toml", "themes/nord.toml"]);
}

#[test]
fn folder_theme_import_respects_an_installed_folder_theme() {
    let (tmp_a, store_a, slug) = themed_store("FolderDest");
    let theme = b"name = \"Nord\"\nbase = \"dark\"\n";
    folder_theme(&tmp_a, "nord", theme, &[]);
    let zip_path = tmp_a.path().join("folderdest.omgui-profile");
    export_clean(&store_a, &slug, &zip_path);

    let (tmp_b, store_b) = store();
    folder_theme(&tmp_b, "nord", b"folder kept = true\nbase = \"dark\"\n", &[("local.ttf", b"local-font")]);
    let slug2 = import_clean(&store_b, &zip_path);
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord-folderdest");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord-folderdest.toml")).unwrap(), theme);
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord/theme.toml")).unwrap(), b"folder kept = true\nbase = \"dark\"\n");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord/fonts/local.ttf")).unwrap(), b"local-font");
}

#[test]
fn flat_theme_file_exports_as_before_and_wins_over_a_folder() {
    let (tmp_a, store_a, slug) = themed_store("Flat");
    write_asset(themes_dir(&tmp_a).join("nord.toml"), b"flat = true");

    let zip_path = tmp_a.path().join("flat.omgui-profile");
    export_clean(&store_a, &slug, &zip_path);
    assert_eq!(archive_names(&zip_path), ["profile.toml", "themes/nord.toml"]);

    folder_theme(&tmp_a, "nord", b"folder = true", &[("nord.ttf", b"font")]);
    export_clean(&store_a, &slug, &zip_path);
    assert_eq!(archive_names(&zip_path), ["profile.toml", "themes/nord.toml"]);

    let (tmp_b, store_b) = store();
    let (slug2, _) = store_b.import(&zip_path).unwrap();
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord.toml")).unwrap(), b"flat = true");
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord");
}

#[test]
fn builtin_themes_are_never_exported_or_imported() {
    for id in ["dark", "omgui-aurora-glass"] {
        let (tmp_a, store_a) = store();
        let p = Profile {
            name: "Builtin".to_owned(),
            appearance: Appearance { theme: ThemeRef(id.to_owned()), overrides: toml::Table::new() },
            ..Profile::default()
        };
        let slug = store_a.create("Builtin", &p).unwrap();
        write_asset(themes_dir(&tmp_a).join(format!("{id}.toml")), b"shadow");
        let zip_path = tmp_a.path().join("builtin.omgui-profile");
        export_clean(&store_a, &slug, &zip_path);

        let (tmp_b, store_b) = store();
        let imported = import_clean(&store_b, &zip_path);
        assert_eq!(store_b.load(&imported).unwrap().appearance.theme.0, id);

        let evil_zip = tmp_b.path().join("evil.omgui-profile");
        fs::write(&evil_zip, write_archive(&[
            ("profile.toml", format!("name = \"Shadow\"\nversion = 1\n[theme]\nname = \"{id}\"\n").as_bytes()),
            (&format!("themes/{id}.toml"), b"shadow"),
        ])).unwrap();
        let (imported, notices) = store_b.import(&evil_zip).unwrap();
        assert!(notices.iter().any(|n| n.contains(id)), "{notices:?}");
        assert!(!themes_dir(&tmp_b).exists());
        assert_eq!(store_b.load(&imported).unwrap().appearance.theme.0, id);
    }
}
#[test]
fn folder_theme_with_images_and_icons_round_trips() {
    let (tmp_a, store_a, slug) = themed_store("Media");
    let theme = b"name = \"Nord\"\nbase = \"dark\"\n[window.ground]\nimage = \"images/starfield.jpg\"\n[icon]\nset = \"custom\"\n";
    folder_theme(&tmp_a, "nord", theme, &[]);
    let folder = themes_dir(&tmp_a).join("nord");
    let media: [(&str, &[u8]); 4] = [
        ("icons/check.svg", b"<svg/>"),
        ("icons/note.txt", b"notes"),
        ("images/starfield.jpg", b"image-bytes"),
        ("images/sub/small.png", b"small"),
    ];
    for (path, bytes) in media { write_asset(folder.join(path), bytes); }

    let zip_path = tmp_a.path().join("media.omgui-profile");
    export_clean(&store_a, &slug, &zip_path);
    let mut expected = vec!["profile.toml".to_owned()];
    expected.extend(media.map(|(path, _)| format!("themes/nord/{path}")));
    expected.push("themes/nord/theme.toml".into());
    assert_eq!(archive_names(&zip_path), expected);

    let (tmp_b, store_b) = store();
    let slug2 = import_clean(&store_b, &zip_path);
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord");
    let installed = themes_dir(&tmp_b).join("nord");
    assert_eq!(fs::read(installed.join("theme.toml")).unwrap(), theme);
    for (path, bytes) in media {
        assert_eq!(fs::read(installed.join(path)).unwrap(), bytes, "{path}");
    }

    let re_zip = tmp_b.path().join("media-re.omgui-profile");
    export_clean(&store_b, &slug2, &re_zip);
    assert_eq!(archive_names(&re_zip), expected);
}

const PARENT: &[u8] = b"name = \"Base Dark\"\nbase = \"dark\"\n[window.ground]\nimage = \"images/base.png\"\n";
const CHILD: &[u8] = b"name = \"Nord\"\nextends = \"base-dark\"\n[icon]\nset = \"custom\"\n";

fn install_parent(dir: &tempfile::TempDir) {
    folder_theme(dir, "base-dark", PARENT, &[]);
    write_asset(themes_dir(dir).join("base-dark/images/base.png"), b"base-img");
}

fn install_child(dir: &tempfile::TempDir) {
    folder_theme(dir, "nord", CHILD, &[]);
    write_asset(themes_dir(dir).join("nord/icons/check.svg"), b"<svg/>");
}

#[test]
fn folder_theme_chain_round_trips() {
    let (tmp_a, store_a, slug) = themed_store("Chain");

    install_parent(&tmp_a);
    install_child(&tmp_a);

    let zip_path = tmp_a.path().join("chain.omgui-profile");
    export_clean(&store_a, &slug, &zip_path);
    assert_eq!(archive_names(&zip_path), [
        "profile.toml",
        "themes/base-dark/images/base.png",
        "themes/base-dark/theme.toml",
        "themes/nord/icons/check.svg",
        "themes/nord/theme.toml",
    ]);

    let (tmp_b, store_b) = store();
    let slug2 = import_clean(&store_b, &zip_path);
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord");
    let parent_dir = themes_dir(&tmp_b).join("base-dark");
    assert_eq!(fs::read(parent_dir.join("theme.toml")).unwrap(), PARENT);
    assert_eq!(fs::read(parent_dir.join("images/base.png")).unwrap(), b"base-img");
    let child_dir = themes_dir(&tmp_b).join("nord");
    assert_eq!(fs::read(child_dir.join("theme.toml")).unwrap(), CHILD);
    assert_eq!(fs::read(child_dir.join("icons/check.svg")).unwrap(), b"<svg/>");
}

#[test]
fn folder_theme_chain_collision_suffixes_and_rewrites() {
    let (tmp_a, store_a, slug) = themed_store("Portable");
    install_parent(&tmp_a);
    install_child(&tmp_a);
    let zip_path = tmp_a.path().join("collide.omgui-profile");
    export_clean(&store_a, &slug, &zip_path);

    let (tmp_b, store_b) = store();
    folder_theme(&tmp_b, "nord", b"name = \"Other Nord\"\nbase = \"dark\"\n", &[]);
    folder_theme(&tmp_b, "base-dark", b"name = \"Other Base\"\nbase = \"dark\"\n", &[]);
    fs::write(themes_dir(&tmp_b).join("base-dark/other.png"), b"other").unwrap();

    let slug2 = import_clean(&store_b, &zip_path);
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord-portable");
    let themes = themes_dir(&tmp_b);
    let child_dir = themes.join("nord-portable");
    assert_eq!(fs::read(child_dir.join("theme.toml")).unwrap(), b"name = \"Nord\"\nextends = \"base-dark-portable\"\n[icon]\nset = \"custom\"\n");
    assert_eq!(fs::read(child_dir.join("icons/check.svg")).unwrap(), b"<svg/>");
    let parent_dir = themes.join("base-dark-portable");
    assert_eq!(fs::read(parent_dir.join("theme.toml")).unwrap(), PARENT);
    assert_eq!(fs::read(parent_dir.join("images/base.png")).unwrap(), b"base-img");
    assert_eq!(fs::read(themes.join("nord/theme.toml")).unwrap(), b"name = \"Other Nord\"\nbase = \"dark\"\n");
    assert_eq!(fs::read(themes.join("base-dark/theme.toml")).unwrap(), b"name = \"Other Base\"\nbase = \"dark\"\n");
}

#[test]
fn theme_collision_retargets_only_the_parsed_parent() {
    let (source, exporter, slug) = themed_store("Portable");
    let zip = source.path().join("theme.omgui-profile");
    let themes = themes_dir(&source);
    write_asset(themes.join("base-dark.toml"), "base = 'dark'\n");

    for (line, expected) in [
        ("  extends='base-dark'", "  extends='base-dark-portable'"),
        (r#""extends" = "base\u002Ddark""#, r#""extends" = "base\u002Ddark-portable""#),
        ("extends = '''base-dark'''", "extends = '''base-dark-portable'''"),
    ] {
        let child = |line: &str| format!("name = 'Nord'\r\n{line} # parent\r\n[nested]\r\nextends='base-dark'");
        fs::write(themes.join("nord.toml"), child(line)).unwrap();
        export_clean(&exporter, &slug, &zip);

        let (dest, importer) = store();
        let installed = themes_dir(&dest);
        write_asset(installed.join("base-dark.toml"), "base = 'light'\n");
        let imported = import_clean(&importer, &zip);
        let id = importer.load(&imported).unwrap().appearance.theme.0;
        let text = fs::read_to_string(installed.join(format!("{id}.toml"))).unwrap();
        assert_eq!(text, child(expected));
        let doc: toml::Table = text.parse().unwrap();
        let parent = doc["extends"].as_str().unwrap();
        let inherited = fs::read_to_string(installed.join(format!("{parent}.toml"))).unwrap();
        assert_eq!(inherited, "base = 'dark'\n");
        assert_eq!(fs::read_to_string(installed.join("base-dark.toml")).unwrap(), "base = 'light'\n");
    }
}

#[test]
fn theme_export_checks_parent_ids_before_reading_them() {
    let (source, exporter, slug) = themed_store("Portable");
    let zip = source.path().join("theme.omgui-profile");
    write_asset(themes_dir(&source).join("nord.toml"), "extends = '../other'");
    write_asset(source.path().join("other.toml"), "base = 'dark'");
    let notices = exporter.export(&slug, &zip).unwrap();
    assert!(notices.iter().any(|notice| notice.contains("not portable")), "{notices:?}");
    assert_eq!(archive_names(&zip), ["profile.toml", "themes/nord.toml"]);
}

#[test]
fn folder_theme_chain_reuses_identical_parents() {
    let (tmp_a, store_a, slug) = themed_store("Reuse");
    install_parent(&tmp_a);
    let child = b"name = \"Nord\"\nextends = \"base-dark\"\n";
    folder_theme(&tmp_a, "nord", child, &[]);
    let zip_path = tmp_a.path().join("reuse.omgui-profile");
    export_clean(&store_a, &slug, &zip_path);

    let (tmp_b, store_b) = store();
    install_parent(&tmp_b);
    folder_theme(&tmp_b, "nord", b"name = \"Other Nord\"\nbase = \"dark\"\n", &[]);

    let slug2 = import_clean(&store_b, &zip_path);
    assert_eq!(store_b.load(&slug2).unwrap().appearance.theme.0, "nord-reuse");
    assert_eq!(fs::read(themes_dir(&tmp_b).join("nord-reuse.toml")).unwrap(), child);
    assert!(themes_dir(&tmp_b).join("base-dark/theme.toml").is_file());
}

#[test]
fn old_flat_archive_with_chain_still_imports() {
    let (tmp, store) = store();
    let zip_path = tmp.path().join("old.omgui-profile");
    fs::write(&zip_path, write_archive(&[
        ("profile.toml", b"name = \"Old\"\nversion = 1\n[theme]\nname = \"child\"\n"),
        ("themes/child.toml", b"extends = \"parent\"\n[color]\naccent = \"#ff0000\"\n"),
        ("themes/parent.toml", b"base = \"dark\"\n"),
    ])).unwrap();
    let slug = import_clean(&store, &zip_path);
    assert_eq!(store.load(&slug).unwrap().appearance.theme.0, "child");
    let themes = themes_dir(&tmp);
    assert_eq!(fs::read(themes.join("child.toml")).unwrap(), b"extends = \"parent\"\n[color]\naccent = \"#ff0000\"\n");
    assert_eq!(fs::read(themes.join("parent.toml")).unwrap(), b"base = \"dark\"\n");
}
