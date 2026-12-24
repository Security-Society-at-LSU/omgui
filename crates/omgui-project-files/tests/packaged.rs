#![cfg(target_os = "macos")]

use std::fs;

use omgui_project_files::diff::DiffSession;
use omgui_project_files::{HELPER_MISSING, inspect, search};

#[test]
fn a_packaged_app_without_its_files_helper_says_so_instead_of_using_an_override() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let project = base.join("project");
    let bundle = base.join("MacOS");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&bundle).unwrap();
    fs::write(project.join("notes.txt"), "Project text").unwrap();
    unsafe { std::env::set_var("OMGUI_FILES_HELPER", env!("CARGO_BIN_EXE_omgui-files")) };
    omgui_exec::program::use_packaged_companions(bundle.clone());

    assert_eq!(inspect(project.clone(), vec![], false).as_deref(), Some(HELPER_MISSING), "a valid override is not used");
    assert_eq!(search(project.clone(), "notes".into()).as_deref(), Some(HELPER_MISSING));
    let diff = DiffSession::open(&project).err().expect("diff needs the helper too");
    assert!(diff.to_string().contains("Reinstall the app"), "{diff}");

    fs::copy(env!("CARGO_BIN_EXE_omgui-files"), bundle.join("omgui-files")).unwrap();
    let listing: serde_json::Value = serde_json::from_str(&inspect(project.clone(), vec![], false).unwrap()).unwrap();
    assert_eq!(listing["status"], "directory", "the bundled helper answers once it is present");
    assert!(DiffSession::open(&project).is_ok(), "diff uses the bundled helper too");
}
