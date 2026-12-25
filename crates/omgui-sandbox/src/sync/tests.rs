use super::*;

fn tree(root: &Path, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = root.join(name);
    for (path, contents) in files {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, contents).unwrap();
    }
    dir
}

fn archive_entry(kind: tar::EntryType, name: &[u8], data: &[u8]) -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(0o644);
    header.as_old_mut().name[..name.len()].copy_from_slice(name);
    header.set_size(data.len() as u64);
    header.set_cksum();
    let mut archive = tar::Builder::new(Vec::new());
    archive.append(&header, data).unwrap();
    archive.into_inner().unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn unpack_keeps_git_and_refuses_escapes() {
    let root = tempfile::tempdir().unwrap();
    let source = tree(root.path(), "source", &[(".git/config", "evil"), ("new.txt", "new")]);
    let workspace = tree(root.path(), "ws", &[(".git/config", "host"), ("stale.txt", "stale")]);
    let base = manifest(&workspace, LIMITS).unwrap();
    let archive = tar(&source, &["-cf", "-", "./.git", "./new.txt"], &[]).await.unwrap();
    unpack_checked(&workspace, &archive, &base, || Ok(())).await.unwrap();
    assert_eq!(std::fs::read_to_string(workspace.join(".git/config")).unwrap(), "host");
    assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 2, "new.txt and .git; stale.txt is gone");
    let escape = archive_entry(tar::EntryType::Regular, b"../new.txt", b"new");
    let error = unpack_checked(&workspace, &escape, &base, || Ok(())).await.unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument, "{}", error.message);
    assert!(!root.path().join("new.txt").exists());
}

#[tokio::test]
async fn unpack_stages_only_changed_files_and_keeps_unchanged_ones() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("ws");
    std::fs::create_dir_all(workspace.join("dir")).unwrap();
    std::fs::write(workspace.join("same.txt"), "a").unwrap();
    std::fs::write(workspace.join("dir/same.txt"), "b").unwrap();
    std::fs::write(workspace.join("changed.txt"), "old").unwrap();
    std::fs::write(workspace.join("deleted.txt"), "x").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    let before = std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap();
    let mut archive = tar::Builder::new(Vec::new());
    let mut add = |path: &str, data: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        archive.append_data(&mut header, path, data).unwrap();
    };
    add("./same.txt", b"a");
    add("./dir/same.txt", b"b");
    add("./changed.txt", b"new");
    add("./added/new.txt", b"n");
    let archive = archive.into_inner().unwrap();
    let unchanged = unchanged_files(&workspace, &archive, &base).unwrap();
    assert_eq!(unchanged.keys().map(String::as_str).collect::<BTreeSet<_>>(), BTreeSet::from(["dir/same.txt", "same.txt"]));
    let staged: Vec<String> = tar::Archive::new(without(&archive, &unchanged).unwrap().as_slice()).entries().unwrap()
        .map(|entry| String::from_utf8(entry.unwrap().path_bytes().into_owned()).unwrap()).collect();
    assert_eq!(staged, ["changed.txt", "added/new.txt"]);
    unpack_checked(&workspace, &archive, &base, || Ok(())).await.unwrap();
    assert_eq!(std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap(), before);
    assert_eq!(std::fs::read_to_string(workspace.join("dir/same.txt")).unwrap(), "b");
    assert_eq!(std::fs::read_to_string(workspace.join("changed.txt")).unwrap(), "new");
    assert_eq!(std::fs::read_to_string(workspace.join("added/new.txt")).unwrap(), "n");
    assert!(!workspace.join("deleted.txt").exists());
}

#[test]
fn apply_touches_only_what_the_sandbox_changed() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tree(root.path(), "ws", &[
        ("same.txt", "a"), ("changed.txt", "a"), ("deleted.txt", "a"), ("dir/inner.txt", "a"),
    ]);
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(workspace.join("host.txt"), "h").unwrap();
    let staging = tree(root.path(), "staging", &[
        ("same.txt", "a"), ("changed.txt", "bb"), ("dir/inner.txt", "a"), ("new/added.txt", "n"),
    ]);

    let before = std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap();
    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert_eq!(std::fs::metadata(workspace.join("same.txt")).unwrap().modified().unwrap(), before);
    assert_eq!(std::fs::read_to_string(workspace.join("changed.txt")).unwrap(), "bb");
    assert_eq!(std::fs::read_to_string(workspace.join("new/added.txt")).unwrap(), "n");
    assert!(!workspace.join("deleted.txt").exists());
    assert_eq!(std::fs::read_to_string(workspace.join("host.txt")).unwrap(), "h");
}

#[cfg(unix)]
#[test]
fn copy_back_refuses_a_replaced_workspace_directory() {
    let (root, workspace) = omgui_fs::testing::temporary_path("workspace");
    let elsewhere = root.path().join("other");
    std::fs::create_dir_all(workspace.join("nested")).unwrap();
    std::fs::create_dir(&elsewhere).unwrap();
    let baseline = manifest(&workspace, LIMITS).unwrap();
    std::fs::remove_dir(workspace.join("nested")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, workspace.join("nested")).unwrap();
    let staging = tree(root.path(), "staging", &[("nested/guest.txt", "guest content")]);
    let error = apply(&workspace, &staging, &baseline, &HashMap::new()).unwrap_err();
    assert_eq!(error.code, Errc::Conflict);
    assert!(!elsewhere.join("guest.txt").exists(), "copy-back must not follow the replacement link");
}

#[track_caller]
fn conflict(initial: &[(&str, &str)], (path, edit): (&str, &str), returned: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf, Error) {
    let root = tempfile::tempdir().unwrap();
    let workspace = tree(root.path(), "ws", initial);
    let base = manifest(&workspace, LIMITS).unwrap();
    let host_file = omgui_fs::testing::fixture_file(workspace.join(path), edit);
    let staging = tree(root.path(), "staging", returned);
    let error = apply(&workspace, &staging, &base, &HashMap::new()).unwrap_err();
    assert_eq!(error.code, Errc::Conflict);
    assert_eq!(std::fs::read_to_string(host_file).unwrap(), edit);
    (root, workspace, error)
}

#[test]
fn apply_keeps_host_edits_and_reports_them() {
    let (_root, _, error) = conflict(&[("changed.txt", "a")], ("changed.txt", "host!"), &[("changed.txt", "sb")]);
    assert!(error.message.contains("changed.txt changed on this machine during the run"), "{error}", error = error.message);
}

#[test]
fn apply_refuses_every_change_when_any_file_conflicts() {
    let initial = [("changed.txt", "a"), ("other.txt", "a"), ("gone.txt", "a")];
    let returned = [("changed.txt", "sb"), ("other.txt", "sb"), ("new.txt", "new")];
    let (_root, workspace, error) = conflict(&initial, ("changed.txt", "host!"), &returned);
    assert!(error.to_string().contains("changed.txt changed on this machine during the run"), "{error}");
    assert!(error.to_string().contains("no sandbox changes were applied"), "the error must not imply the rest landed: {error}");
    assert_eq!(std::fs::read_to_string(workspace.join("other.txt")).unwrap(), "a");
    assert_eq!(std::fs::read_to_string(workspace.join("gone.txt")).unwrap(), "a");
    assert!(!workspace.join("new.txt").exists());
}

#[test]
fn apply_handles_file_and_directory_replacements() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tree(root.path(), "ws", &[("file", "old"), ("dir/inner.txt", "old")]);
    let base = manifest(&workspace, LIMITS).unwrap();
    let staging = tree(root.path(), "staging", &[("file/new.txt", "new"), ("dir", "now a file")]);

    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert!(workspace.join("file").is_dir());
    assert_eq!(std::fs::read_to_string(workspace.join("file/new.txt")).unwrap(), "new");
    assert!(workspace.join("dir").is_file());
    assert_eq!(std::fs::read_to_string(workspace.join("dir")).unwrap(), "now a file");
}

#[test]
fn directory_replacement_refuses_new_host_files_before_removing_anything() {
    let (_root, workspace, _) = conflict(&[("dir/sub/old", "old")], ("dir/sub/new", "host"), &[("dir", "guest")]);
    assert_eq!(std::fs::read_to_string(workspace.join("dir/sub/old")).unwrap(), "old");
}

#[test]
fn broad_workspaces_are_refused() {
    let error = refuse_broad(&std::env::temp_dir()).unwrap_err();
    assert!(error.message.contains("the temp folder"), "{error}", error = error.message);
    assert!(refuse_broad(tempfile::tempdir().unwrap().path()).is_ok());
    let root = Path::new(if cfg!(windows) { r"C:\" } else { "/" });
    assert!(refuse_broad(root).is_err());
    if let Some(home) = omgui_exec::paths::home() {
        let error = refuse_broad(&home).unwrap_err();
        assert!(error.message.contains("your home folder"), "{error}", error = error.message);
    }
}

#[test]
fn oversized_workspaces_are_refused() {
    let root = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        std::fs::write(root.path().join(name), name).unwrap();
    }
    let error = manifest(root.path(), Limits { files: 2, bytes: u64::MAX }).unwrap_err();
    assert!(error.message.contains("holds more than 2 files"), "{error}", error = error.message);
}

#[test]
fn names_are_checked() {
    for bad in [&b".."[..], b"a//b", b"../source", b"/etc/passwd", b"a\\b"] {
        assert!(member_names(bad).is_err(), "{bad:?}");
    }
    assert_eq!(member_names(b"./src/main.rs/").unwrap(), ["src", "main.rs"]);
    for name in ["a:b", "trailing.", "trailing ", "con", "NUL.tar.gz", "lpt9.log", "CON .txt", "COM\u{b9}", "a*b", "GIT~1"] {
        assert!(platform::windows_name_problem(name).is_some(), "{name:?}");
    }
    for name in [".gitignore", "console", "COM0", "COM10", ".git"] {
        assert!(platform::windows_name_problem(name).is_none(), "{name:?}");
    }
    assert_eq!(check_collisions(["a.txt", "A.TXT"].into_iter(), "src").is_err(), cfg!(windows));
    assert_eq!(check_guest_name(".GIT", true).is_err(), cfg!(windows));
    let fifo = archive_entry(tar::EntryType::Fifo, b"./fifo", b"");
    assert!(check_archive(&fifo).unwrap_err().message.contains("unsupported stub entry: fifo"));
}

#[cfg(windows)]
#[test]
fn apply_preserves_case_only_guest_renames_and_contents() {
    let names = |dir: &Path| {
        let mut entries: Vec<String> = std::fs::read_dir(dir).unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        entries
    };

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("ws_unchanged");
    let staging = root.path().join("st_unchanged");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(workspace.join("readme.md"), "unchanged").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(staging.join("README.md"), "unchanged").unwrap();
    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert_eq!(names(&workspace), vec!["README.md"]);
    assert_eq!(std::fs::read_to_string(workspace.join("README.md")).unwrap(), "unchanged");

    let workspace = root.path().join("ws_edited");
    let staging = root.path().join("st_edited");
    std::fs::create_dir_all(workspace.join("sub")).unwrap();
    std::fs::create_dir_all(staging.join("Sub")).unwrap();
    std::fs::write(workspace.join("notes.txt"), "before").unwrap();
    std::fs::write(workspace.join("sub/inner.txt"), "inner before").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(staging.join("Notes.txt"), "after").unwrap();
    std::fs::write(staging.join("Sub/Inner.txt"), "inner after").unwrap();
    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert_eq!(names(&workspace), vec!["Notes.txt", "Sub"]);
    assert_eq!(names(&workspace.join("Sub")), vec!["Inner.txt"]);
    assert_eq!(std::fs::read_to_string(workspace.join("Notes.txt")).unwrap(), "after");
    assert_eq!(std::fs::read_to_string(workspace.join("Sub/Inner.txt")).unwrap(), "inner after");

    let workspace = root.path().join("ws_conflict");
    let staging = root.path().join("st_conflict");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(workspace.join("keep.txt"), "before").unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(workspace.join("keep.txt"), "host edit").unwrap();
    std::fs::write(staging.join("Keep.txt"), "guest edit").unwrap();
    let error = apply(&workspace, &staging, &base, &HashMap::new()).unwrap_err();
    assert_eq!(error.code, Errc::Conflict);
    assert_eq!(names(&workspace), vec!["keep.txt"]);
    assert_eq!(std::fs::read_to_string(workspace.join("keep.txt")).unwrap(), "host edit");
}

#[test]
fn apply_replaces_a_file_with_nested_directories() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tree(root.path(), "ws", &[("out", "file")]);
    let base = manifest(&workspace, LIMITS).unwrap();
    let staging = tree(root.path(), "st", &[("out/sub/result", "guest")]);
    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert_eq!(std::fs::read_to_string(workspace.join("out/sub/result")).unwrap(), "guest");
}

#[cfg(windows)]
#[test]
fn a_conflict_leaves_a_case_renamed_folder_untouched() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tree(root.path(), "ws", &[("Docs/notes.txt", "before"), ("Docs/other.txt", "other")]);
    let base = manifest(&workspace, LIMITS).unwrap();
    std::fs::write(workspace.join("Docs/notes.txt"), "host edit").unwrap();
    let staging = tree(root.path(), "st", &[("docs/notes.txt", "guest"), ("docs/other.txt", "other")]);
    let error = apply(&workspace, &staging, &base, &HashMap::new()).unwrap_err();
    assert!(error.message.contains("no sandbox changes were applied"), "{error}");
    assert_eq!(disk_name(&workspace, "docs/other.txt").unwrap(), "Docs/other.txt");
    assert_eq!(std::fs::read_to_string(workspace.join("Docs/notes.txt")).unwrap(), "host edit");
}

#[cfg(windows)]
#[test]
fn a_case_renamed_empty_folder_survives() {
    let root = tempfile::tempdir().unwrap();
    let (workspace, staging) = (root.path().join("ws"), root.path().join("st"));
    std::fs::create_dir_all(workspace.join("Empty")).unwrap();
    std::fs::create_dir_all(staging.join("empty")).unwrap();
    let base = manifest(&workspace, LIMITS).unwrap();
    apply(&workspace, &staging, &base, &HashMap::new()).unwrap();
    assert_eq!(disk_name(&workspace, "EMPTY").unwrap(), "empty");
}

#[cfg(windows)]
#[tokio::test]
async fn a_file_renamed_to_its_short_name_is_never_lost() {
    let root = tempfile::tempdir().unwrap();
    let workspace = tree(root.path(), "ws", &[("a long file name.txt", "kept")]);
    if !workspace.join("ALONGF~1.TXT").exists() { return; }
    let base = manifest(&workspace, LIMITS).unwrap();
    let archive = archive_entry(tar::EntryType::Regular, b"./ALONGF~1.TXT", b"kept");
    unpack_checked(&workspace, &archive, &base, || Ok(())).await.unwrap();
    assert_eq!(std::fs::read_to_string(workspace.join("ALONGF~1.TXT")).unwrap(), "kept");

    let workspace = tree(root.path(), "both", &[("a long file name.txt", "kept")]);
    let base = manifest(&workspace, LIMITS).unwrap();
    let staging = root.path().join("staged");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("ALONGF~1.TXT"), "other").unwrap();
    let unchanged = HashMap::from([("a long file name.txt".to_owned(), 4)]);
    assert_eq!(apply(&workspace, &staging, &base, &unchanged).unwrap_err().code, Errc::Conflict);
    assert_eq!(std::fs::read_to_string(workspace.join("a long file name.txt")).unwrap(), "kept");
}
