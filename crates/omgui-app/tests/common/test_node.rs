#[path = "fixture.rs"]
mod environment;
use omgui_app::Application;
use omgui_harness_runtime::SessionConfig;
use omgui_harness::testing::ScriptedAdapter;
use std::sync::Arc;
use tempfile::TempDir;

pub fn application(omp: ScriptedAdapter, modes: &'static [&'static str]) -> (TempDir, Application) {
    let directory = tempfile::tempdir().unwrap();
    let app = environment::local(directory.path().join("sessions"), directory.path().to_owned(), "test-node");
    app.register_adapter(Arc::new(omp), modes);
    (directory, app)
}

pub fn config(app: &Application, id: &str, mode: Option<&str>) -> SessionConfig {
    SessionConfig { session_id: id.into(), cwd: app.data_dir().into(), approval_mode: mode.map(str::to_owned), ..Default::default() }
}
