use std::{fs, path::PathBuf};

#[track_caller]
pub fn temporary_path(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    (dir, path)
}

#[track_caller]
pub fn fixture_file(path: PathBuf, contents: impl AsRef<[u8]>) -> PathBuf {
    fs::write(&path, contents).unwrap();
    path
}

#[track_caller]
pub fn fixture_dir(path: PathBuf) -> PathBuf {
    fs::create_dir(&path).unwrap();
    path
}

#[track_caller]
pub fn fixture_tree(path: PathBuf) -> PathBuf {
    fs::create_dir_all(&path).unwrap();
    path
}
