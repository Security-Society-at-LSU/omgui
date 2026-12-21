use omgui_settings::app::{Profile, ProfileStore};
use std::fs;
use std::path::PathBuf;

pub fn store() -> (tempfile::TempDir, ProfileStore) {
    let (dir, profiles) = omgui_fs::testing::temporary_path("profiles");
    (dir, ProfileStore::new(profiles))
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
