use std::{sync::Arc, time::Duration};
use omgui_bus::SessionWriter;
use omgui_bus_api::NodeKey;
use omgui_core_api::{Dom, Draft, ElementKind, NodeId, PatchSink, Role, SessionMode, TurnStatus, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_harness_api::workspace::AppEvent;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_session::{library::Live, plan};
use tempfile::TempDir;

use super::Application;

pub type Feed = tokio::sync::broadcast::Receiver<AppEvent>;

pub fn scripted(key: u8) -> (TempDir, Application, ScriptedAdapter) {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([key; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("scripted");
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    (data, app, adapter)
}

pub fn plan_config(data: &TempDir, id: &str, mode: Option<SessionMode>) -> SessionConfig {
    SessionConfig {
        session_id: id.into(), cwd: data.path().into(), approval_mode: Some("always-ask".into()), mode,
        ..SessionConfig::default()
    }
}

pub async fn seed(app: &Application, adapter: &dyn Adapter, config: SessionConfig) -> (Live, Arc<dyn HarnessSession>, NodeId) {
    let live = app.library().create(&config.session_id).unwrap();
    let running = adapter.start(config, live.writer.clone()).await.unwrap();
    let step = plan::begin(&live.writer.with_dom(Dom::clone), live.writer.as_ref()).unwrap();
    (live, Arc::from(running), step)
}

pub async fn journal(feed: &mut Feed, reached: impl Fn(u64) -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if reached(seq)) {}
    }).await.expect("journal publication stalled");
}

pub async fn through(feed: &mut Feed, expected: u64) {
    journal(feed, |seq| seq == expected).await;
}

pub struct History<'a> {
    writer: &'a SessionWriter,
    pub root: NodeId,
}

impl<'a> History<'a> {
    pub fn new(writer: &'a SessionWriter) -> Self {
        Self { writer, root: writer.with_dom(|dom| dom.root().unwrap().id) }
    }

    pub fn turn(&self, status: TurnStatus) -> NodeId {
        self.writer.commit(Draft::insert(self.root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node
    }

    pub fn message(&self, parent: NodeId, text: impl Into<String>) -> NodeId {
        self.writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node
    }

    pub fn propose(&self, status: TurnStatus, text: &str) -> (NodeId, NodeId) {
        let turn = self.turn(status);
        let message = self.message(turn, text);
        if status == TurnStatus::Running {
            self.writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
        }
        (turn, message)
    }

    pub fn revise(&self) -> NodeId {
        self.writer.commit(Draft::insert(self.root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Revise the plan")).unwrap().node
    }
}
