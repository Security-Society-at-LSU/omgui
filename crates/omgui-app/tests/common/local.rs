use super::{Application, Arc, ScriptedAdapter, SessionConfig, TempDir};
use omgui_bus_api::NodeKey;

pub fn open(directory: &TempDir, key: u8, harness: &ScriptedAdapter, modes: &'static [&'static str]) -> Application {
    let app = Application::open_local(directory.path().into(), NodeKey([key; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(harness.clone()), modes);
    app
}

pub fn config(directory: &TempDir, id: &str) -> SessionConfig {
    SessionConfig { session_id: id.into(), cwd: directory.path().into(), ..Default::default() }
}
