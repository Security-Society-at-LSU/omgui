use super::*;

#[test]
fn project_extension_overrides_round_trip_without_core_interpreting_them() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileSettingsStore::new(temp.path());
    let project = "app_a-1/🦀%";
    let path = store.file(project, SETTINGS);
    assert_eq!(path.file_name().unwrap(), "app_a-1%2F%F0%9F%A6%80%25.json");
    fs::write(&path, br#"{"jam":{"project_dir":"workflows","digest_items":3}}"#).unwrap();
    assert!(store.names(false).unwrap().contains(project));
    let settings = store.load(project).unwrap();
    store.save(project, &settings).unwrap();
    assert_eq!(store.load(project).unwrap().jam["digest_items"], 3);
    store.save_note_checked(project, store.load_note_snapshot(project).unwrap(), "notes", true).unwrap();
    assert_eq!(store.load(project).unwrap().jam, settings.jam);
}
