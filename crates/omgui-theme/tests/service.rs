use omgui_theme::{Interaction, api::{ThemeCommand, ThemeService}};
use omgui_settings::app::ThemePreferences;
use std::fs;

fn edit(service: &ThemeService<'_, ThemePreferences>, dark: bool, command: ThemeCommand) -> omgui_util_api::error::Result<()> {
    let target = service.read(dark, None).unwrap().target.unwrap();
    service.edit(&target, command)
}

#[test]
fn independent_hosts_can_render_and_edit_the_same_theme_id_without_node() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    for (root, color) in [(&first, "#814722"), (&second, "#351762")] {
        let dir = omgui_fs::testing::fixture_dir(root.path().join("themes"));
        fs::write(dir.join("parent.toml"), format!("base = 'light'\ncolor.accent = '{color}'\n")).unwrap();
        fs::write(dir.join("shared.toml"), "extends = 'parent'\nstyle.button.primary.hover.bg = 'accent'\n").unwrap();
        edit(&ThemeService::new(root.path(), &ThemePreferences), true, ThemeCommand::Select { id: "shared".into() }).unwrap();
    }
    let a = ThemeService::new(first.path(), &ThemePreferences);
    let b = ThemeService::new(second.path(), &ThemePreferences);
    let (catalog, notices) = a.catalog();
    assert!(notices.is_empty(), "{notices:?}");
    assert_eq!(catalog.theme_children("parent"), ["shared"]);
    let one = a.read(true, None).unwrap();
    let two = b.read(true, Some(&one.revision)).unwrap();
    let hover = Interaction { hovered: true, ..Default::default() };
    assert_eq!(one.variant, "light");
    assert_eq!(one.recipes.style("button.primary", hover).unwrap()["bg"], "#814722");
    assert_eq!(two.recipes.style("button.primary", hover).unwrap()["bg"], "#351762");
    assert!(a.read(true, Some(&one.revision)).is_none());
    edit(&a, true, ThemeCommand::Override { key: "color.accent".into(), value: Some("#31a065".into()) }).unwrap();
    let changed = a.read(true, Some(&one.revision)).unwrap();
    assert_eq!(changed.recipes.style("button.primary", hover).unwrap()["bg"], "#31a065");
    assert_eq!(changed.sources["color.accent"], "Profile override");
    assert!(b.read(true, Some(&two.revision)).is_none());
    let wire = serde_json::to_value(&changed).unwrap();
    assert_eq!(wire["schemaVersion"], 1);
    let recipe = &wire["recipes"]["button.primary"];
    let face = recipe["states"][2].as_u64().unwrap() as usize;
    assert_eq!(recipe["faces"][face]["bg"], "#31a065");
}

#[test]
fn chat_thought_stream_override_and_reset_persist() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("themes")).unwrap();
    fs::write(dir.path().join("themes/parent.toml"), "base = 'dark'\nchat.thought_stream = 'omp'\n").unwrap();
    let service = ThemeService::new(dir.path(), &ThemePreferences);
    edit(&service, true, ThemeCommand::Select { id: "parent".into() }).unwrap();
    let base = service.read(true, None).unwrap();
    assert_eq!(base.values["chat.thought_stream"], "omp");
    edit(&service, true, ThemeCommand::Override { key: "chat.thought_stream".into(), value: Some("claude".into()) }).unwrap();
    let changed = service.read(true, Some(&base.revision)).unwrap();
    assert_eq!(changed.values["chat.thought_stream"], "claude");
    assert_eq!(changed.overrides["chat.thought_stream"], "claude");
    assert_eq!(changed.sources["chat.thought_stream"], "Profile override");
    edit(&service, true, ThemeCommand::Override { key: "chat.thought_stream".into(), value: None }).unwrap();
    let reset = service.read(true, Some(&changed.revision)).unwrap();
    assert_eq!(reset.values["chat.thought_stream"], "omp", "resetting the override falls back to the theme value");
    assert!(!reset.overrides.contains_key("chat.thought_stream"));
    let invalid = ThemeCommand::Override { key: "chat.thought_stream".into(), value: Some("unknown".into()) };
    assert_eq!(edit(&service, true, invalid).unwrap_err().code, omgui_util_api::error::Errc::InvalidArgument);
}

#[test]
fn standalone_theme_edits_round_trip_without_replacing_the_source_profile() {
    let dir = tempfile::tempdir().unwrap();
    let service = ThemeService::new(dir.path(), &ThemePreferences);
    edit(&service, false, ThemeCommand::Select { id: "system".into() }).unwrap();
    let light = service.read(false, None).unwrap();
    assert_eq!(light.variant, "light");
    assert_eq!(service.read(true, Some(&light.revision)).unwrap().variant, "dark");
    edit(&service, false, ThemeCommand::Plain { value: true }).unwrap();
    edit(&service, false, ThemeCommand::Override { key: "color.accent".into(), value: Some("#234abc".into()) }).unwrap();
    edit(&service, false, ThemeCommand::Save { id: "copy".into(), name: "Copy".into(), include_sizing: true, extend: false }).unwrap();
    edit(&service, false, ThemeCommand::Export { id: "portable".into(), name: "Portable".into() }).unwrap();
    assert_eq!(service.read(false, None).unwrap().active, "copy");
    edit(&service, false, ThemeCommand::Delete { id: "copy".into() }).unwrap();
    assert_eq!(service.read(false, None).unwrap().active, "system");
    edit(&service, false, ThemeCommand::Select { id: "portable".into() }).unwrap();
    let restored = service.read(false, None).unwrap();
    assert_eq!(restored.values["color.accent"], "#234abc");
    assert_eq!(restored.values["window.plain"], "true");
    assert!(!restored.choices.iter().any(|theme| theme.id == "copy"));
}

#[test]
fn saving_a_theme_requires_the_overrides_shown_when_editing() {
    let dir = tempfile::tempdir().unwrap();
    let service = ThemeService::new(dir.path(), &ThemePreferences);
    let target = service.read(false, None).unwrap().target.unwrap();
    service.edit(&target, ThemeCommand::Plain { value: true }).unwrap();
    let save = ThemeCommand::Save { id: "copy".into(), name: "Copy".into(), include_sizing: true, extend: false };
    assert_eq!(service.edit(&target, save).unwrap_err().code, omgui_util_api::error::Errc::Conflict);
    assert!(!dir.path().join("themes").exists());
    assert_eq!(service.read(false, None).unwrap().overrides["window.plain"], "true");
}

#[test]
fn a_draft_preview_matches_what_saving_it_produces_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    omgui_fs::testing::fixture_dir(dir.path().join("themes"));
    fs::write(dir.path().join("themes/warm.toml"), "base = 'light'\nname = 'Warm'\ncolor.accent = '#814722'\n").unwrap();
    fs::write(dir.path().join("config.toml"), "version = 1\ncolor_scheme = 'light'\n").unwrap();
    let service = ThemeService::new(dir.path(), &ThemePreferences);
    edit(&service, true, ThemeCommand::Plain { value: true }).unwrap();
    let profile = dir.path().join("profiles/default/profile.toml");
    let bytes = || (fs::read(&profile).unwrap(), fs::read(dir.path().join("config.toml")).unwrap());
    let before = bytes();
    let base = service.read(true, None).unwrap();
    let target = base.target.as_ref().unwrap();
    let accent = |value: &str| ThemeCommand::Override { key: "color.accent".into(), value: Some(value.into()) };

    let warm = service.preview(target, vec![ThemeCommand::Select { id: "warm".into() }]).unwrap();
    assert_eq!((warm.active.as_str(), warm.variant, warm.values["color.accent"].as_str()), ("warm", "light", "#814722"));
    let system = || vec![accent("#31a065"), ThemeCommand::Select { id: "system".into() }];
    let preview = service.preview(target, system()).unwrap();
    assert_eq!((preview.variant, preview.values["color.accent"].as_str()), ("dark", "#31a065"), "System drops the old color scheme");
    assert!(preview.target.is_none(), "a preview can't be edited in place");
    assert_ne!(preview.revision, warm.revision);
    assert_eq!(bytes(), before);

    for rejected in [accent("not a color"), ThemeCommand::Select { id: "gone".into() }, ThemeCommand::Delete { id: "warm".into() }] {
        assert!(service.preview(target, vec![rejected]).is_err());
    }
    assert!(service.save_with(target, system(), |_| omgui_util_api::error::fail(omgui_util_api::error::Errc::Io, "disk full")).is_err());
    assert_eq!(bytes(), before, "a failed save keeps the color scheme");

    let store = omgui_settings::app::ProfileStore::new(dir.path().join("profiles"));
    service.save_with(target, system(), |appearance| {
        let mut profile = store.load("default")?;
        profile.appearance = appearance;
        store.save("default", &profile)
    }).unwrap();
    let saved = service.read(true, None).unwrap();
    assert_eq!((saved.variant, &saved.values, &saved.overrides), (preview.variant, &preview.values, &preview.overrides));
    assert!(service.preview(target, vec![]).is_err(), "the old target is stale after a save");
}
