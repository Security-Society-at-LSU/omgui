#[test]
fn zip_import_preserves_existing_staging_named_jam_and_cleans_up() {
    use tests::{JAM, zip};
    let dir = tempfile::tempdir().unwrap();
    let jams = dir.path().join("jams");
    let sentinel = jams.join(".ci.importing/.ci.importing.jam");
    std::fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    std::fs::write(&sentinel, JAM).unwrap();
    std::fs::write(sentinel.with_file_name("check.sh"), "exit 0\n").unwrap();

    let archive = dir.path().join("ci.zip");
    let entries = [
        ("ci/ci.jam", JAM, 0o644),
        ("ci/check.sh", "exit 0\n", 0o644),
        ("ci/check.sh/nested", "", 0o644),
    ];
    zip(&archive, &entries);
    let error = import_zip(&archive, &jams).unwrap_err();
    assert!(error.contains("nested"), "{error}");
    assert!(!jams.join("ci").exists());
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), JAM);
    assert_eq!(std::fs::read_dir(&jams).unwrap().count(), 1);

    zip(&archive, &entries[..2]);
    assert_eq!(import_zip(&archive, &jams).unwrap(), "ci");
    assert_eq!(std::fs::read_to_string(jams.join("ci/ci.jam")).unwrap(), JAM);
    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), JAM);
    assert_eq!(std::fs::read_dir(&jams).unwrap().count(), 2);
}
