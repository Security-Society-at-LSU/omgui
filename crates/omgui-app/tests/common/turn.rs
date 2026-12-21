use std::sync::Arc;
use omgui_app::Application;
use omgui_bus::SessionWriter;
use omgui_core_api::{CallStatus, Draft, ElementKind, NodeId, PatchSink, TurnStatus, attr};

pub struct RunningTurn {
    writer: Arc<SessionWriter>,
    id: NodeId,
}

impl RunningTurn {
    pub fn new(app: &Application, session: &str) -> Self {
        let writer = app.library().live(session).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let id = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
        Self { writer, id }
    }

    pub fn call(&self, tool: &str, args: &serde_json::Value) -> NodeId {
        let attrs = [(attr::TOOL, tool), (attr::STATUS, CallStatus::Running.as_str())];
        let call = self.writer.commit(Draft::insert(self.id, ElementKind::Call, attrs, "")).unwrap().node;
        self.writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
        call
    }
}
