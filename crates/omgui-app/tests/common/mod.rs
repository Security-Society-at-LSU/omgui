mod fixture;

#[allow(unused_imports)] // shared by orchestration and the live-delegation runner
pub use fixture::{LocalOnly, application, library, running_call, try_running_call, until};
use omgui_app::Application;
use omgui_contracts_harness::SessionConfig;
use std::path::Path;

pub async fn start(app: &Application, cwd: &Path, id: &str) {
    app.start("omp", SessionConfig { session_id: id.into(), cwd: cwd.into(), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
}
