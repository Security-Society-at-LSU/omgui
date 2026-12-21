mod fixture;
mod turn;

pub use turn::RunningTurn;
use omgui_app::Application;
use omgui_harness::testing::ScriptedAdapter;
use omgui_harness_api::Capabilities;
use omgui_harness_runtime::SessionConfig;
use omgui_settings::app::SessionHook;
use std::{path::Path, sync::Arc, time::Duration};

pub fn application() -> (tempfile::TempDir, Application) {
    let directory = tempfile::tempdir().unwrap();
    let app = fixture::local(directory.path().join("sessions"), directory.path().to_owned(), "test-node");
    app.config().edit(|config| {
        for harness in ["omp", "claude"] {
            config.set_session_hook(harness, SessionHook::Advisor, false);
        }
    }).unwrap();
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::host_tools());
    app.register_adapter(Arc::new(parent), &["always-ask"]);
    (directory, app)
}

pub async fn until<T>(mut condition: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Some(value) = condition() { return value; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("the orchestrated action settles")
}

pub async fn start(app: &Application, cwd: &Path, id: &str) {
    app.start("omp", SessionConfig { session_id: id.into(), cwd: cwd.into(), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
}
