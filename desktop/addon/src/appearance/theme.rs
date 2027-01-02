use napi::{Error, Result};
use napi_derive::napi;
use omgui_theme::api::{ThemeCommand, ThemeService, ThemeTarget};

use crate::runtime::Lease;
use omgui_napi::{blocking, config_edit, Operation};

const EDIT_BYTES: usize = 8192;
const DRAFT_BYTES: usize = 4 * 1024 * 1024;

#[napi]
pub(crate) async fn theme_read(data_dir: String, dark: bool, revision: Option<String>) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let snapshot = ThemeService::new(lease.data_dir(), &omgui_settings::app::ThemePreferences).read(dark, revision.as_deref());
        serde_json::to_string(&snapshot).operation("Serialize theme")
    }).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThemeDraft {
    pub(crate) target: ThemeTarget,
    pub(crate) commands: Vec<ThemeCommand>,
}

#[napi]
pub(crate) async fn theme_preview(data_dir: String, json: String) -> Result<String> {
    if json.len() > DRAFT_BYTES { return Err(Error::from_reason("Theme preview request is too large")); }
    let ThemeDraft { target, commands } = serde_json::from_str(&json).operation("Read theme preview")?;
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let snapshot = ThemeService::new(lease.data_dir(), &omgui_settings::app::ThemePreferences).preview(&target, commands)
            .map_err(|e| Error::from_reason(e.message))?;
        serde_json::to_string(&snapshot).operation("Serialize theme preview")
    }).await
}

#[napi]
pub(crate) async fn theme_edit(data_dir: String, json: String) -> Result<()> {
    if json.len() > EDIT_BYTES { return Err(Error::from_reason("Theme edit request is too large")); }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Edit { target: ThemeTarget, command: ThemeCommand }
    let Edit { target, command } = serde_json::from_str(&json).operation("Read theme edit")?;
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let _edit = config_edit();
        ThemeService::new(lease.data_dir(), &omgui_settings::app::ThemePreferences).edit(&target, command)
            .map_err(|e| Error::from_reason(e.message))
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{expect_message, response, with_workspace};

    fn request(snapshot: &serde_json::Value, command: &str) -> String {
        format!(r#"{{"target":{},"command":{command}}}"#, snapshot["target"])
    }

    #[tokio::test]
    async fn previewing_a_draft_resolves_it_without_changing_the_theme() {
        with_workspace(async |dir| {
            let before = response(theme_read(dir.into(), false, None).await);
            let draft = |commands: &str| format!(r#"{{"target":{},"commands":{commands}}}"#, before["target"]);
            let preview = response(theme_preview(dir.into(), draft(r##"[{"kind":"override","key":"color.accent","value":"#123456"}]"##)).await);
            assert_eq!(preview["values"]["color.accent"], "#123456");
            assert!(preview["target"].is_null());
            expect_message(theme_preview(dir.into(), draft(r#"[{"kind":"delete","id":"paper"}]"#)).await, "can't be changed from a draft");
            expect_message(theme_preview(dir.into(), " ".repeat(DRAFT_BYTES + 1)).await, "too large");
            let revision = before["revision"].as_str().unwrap();
            assert!(response(theme_read(dir.into(), false, Some(revision.into())).await).is_null());
        }).await;
    }

    #[tokio::test]
    async fn saving_and_deleting_a_theme_invalidates_the_renderers_revision() {
        with_workspace(async |dir| {
            let before = response(theme_read(dir.into(), false, None).await);
            let revision = before["revision"].as_str().unwrap();
            assert!(response(theme_read(dir.into(), false, Some(revision.into())).await).is_null());
            let save = r#"{"kind":"save","id":"test-paper","name":"Paper","includeSizing":true,"extend":false}"#;
            theme_edit(dir.into(), request(&before, save)).await.unwrap();
            let saved = response(theme_read(dir.into(), false, Some(revision.into())).await);
            assert_eq!(saved["active"], "test-paper");
            assert!(saved["choices"].as_array().unwrap().iter().any(|c| c["id"] == "test-paper" && c["name"] == "Paper"));
            let revision = saved["revision"].as_str().unwrap();
            expect_message(theme_edit(dir.into(), request(&saved, r#"{"kind":"delete","id":"../test-paper"}"#)).await,
                "Invalid user theme ID");
            expect_message(theme_edit(dir.into(), "é".repeat(EDIT_BYTES / 2 + 1)).await, "too large");
            assert!(response(theme_read(dir.into(), false, Some(revision.into())).await).is_null());

            theme_edit(dir.into(), request(&saved, r#"{"kind":"delete","id":"test-paper"}"#)).await.unwrap();
            let deleted = response(theme_read(dir.into(), false, Some(revision.into())).await);
            assert_eq!(deleted["active"], before["active"]);
            assert!(!deleted["choices"].as_array().unwrap().iter().any(|c| c["id"] == "test-paper"));
        }).await;
    }
}
