use omgui_settings::app::{Profile, ProfileStore};
use std::fs;
use std::path::PathBuf;

pub fn store() -> (tempfile::TempDir, ProfileStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles"));
    (dir, store)
}

#[track_caller]
pub fn store_with(name: &str, profile: &Profile) -> (tempfile::TempDir, ProfileStore, String) {
    let (dir, store) = store();
    let slug = store.create(name, profile).unwrap();
    (dir, store, slug)
}

#[track_caller]
pub fn write_asset(path: PathBuf, data: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}
