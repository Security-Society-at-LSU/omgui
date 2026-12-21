use super::{Application, Arc, HarnessSession, NodeId, Prompt};
use omgui_base_api::delegation::AccessLevel;
use omgui_bus::SessionWriter;
use omgui_harness_runtime::SessionConfig;

pub async fn ask(app: &Application, name: &str, delegated_access: Option<AccessLevel>) -> (Arc<dyn HarnessSession>, Arc<SessionWriter>, NodeId) {
    let running = app.start("omp", SessionConfig {
        session_id: name.into(), cwd: app.data_dir().into(), approval_mode: Some("always-ask".into()), delegated_access, ..Default::default()
    }).await.unwrap();
    let (writer, decision) = waiting_approval(app, name).await;
    (running, writer, decision)
}

pub async fn waiting_approval(app: &Application, name: &str) -> (Arc<SessionWriter>, NodeId) {
    app.send(name, Prompt { text: "ask".into(), ..Default::default() }).await.unwrap();
    let writer = app.library().live(name).unwrap().writer;
    let decision = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).unwrap().id);
    (writer, decision)
}
