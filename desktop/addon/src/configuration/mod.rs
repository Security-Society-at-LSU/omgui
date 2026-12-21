mod domain_screens;
pub mod notes;
pub mod preferences;
pub mod sidebar_projects;

use napi::Result;
use napi_derive::napi;
use crate::runtime::Lease;
use omgui_napi::Operation;

#[napi]
pub async fn list_sessions(data_dir: String) -> Result<String> {
    Lease::acquire(data_dir).await?.history(|app| {
        let Some(app) = app else { return Ok("[]".into()); };
        let rows = app.list().operation("List sessions")?;
        serde_json::to_string(&rows).operation("Serialize sessions")
    }).await
}
