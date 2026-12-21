mod test_node;
mod turn;

pub use test_node::config;
pub use turn::RunningTurn;
use omgui_app::Application;
use omgui_harness::testing::ScriptedAdapter;
use omgui_harness_api::Capabilities;
use omgui_settings::app::SessionHook;
use std::time::Duration;

pub fn application() -> (tempfile::TempDir, Application) {
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::host_tools());
    let (directory, app) = test_node::application(parent, &["always-ask"]);
    app.config().edit(|config| {
        for harness in ["omp", "claude"] {
            config.set_session_hook(harness, SessionHook::Advisor, false);
        }
    }).unwrap();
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

pub async fn start(app: &Application, id: &str) {
    start_as(app, "omp", id, "always-ask").await;
}

pub async fn start_as(app: &Application, harness: &str, id: &str, mode: &str) {
    app.start(harness, config(app, id, Some(mode))).await.unwrap();
}
