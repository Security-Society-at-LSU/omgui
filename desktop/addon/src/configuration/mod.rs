mod domain_screens;
pub mod notes;
pub mod preferences;
pub mod sidebar_projects;

use napi::Result;
use napi_derive::napi;
use crate::runtime::Lease;
use omgui_napi::Operation;
use omgui_projects::FileSettingsStore;
use omgui_settings::app::{Config, ConfigStore};

pub(crate) fn load_config(data_dir: &std::path::Path) -> Result<Config> {
    ConfigStore::in_dir(data_dir).into_config().operation("Read app config")
}

pub(crate) async fn with_projects<T: Send + 'static>(
    data_dir: String, work: impl FnOnce(&Lease, FileSettingsStore) -> Result<T> + Send + 'static,
) -> Result<T> {
    Lease::acquire(data_dir).await?.projects(move |lease| work(&lease, FileSettingsStore::in_data_dir(lease.data_dir()))).await
}

#[napi]
pub async fn list_sessions(data_dir: String) -> Result<String> {
    Lease::acquire(data_dir).await?.history(|app| {
        let Some(app) = app else { return Ok("[]".into()); };
        let rows = app.list().operation("List sessions")?;
        serde_json::to_string(&rows).operation("Serialize sessions")
    }).await
}
