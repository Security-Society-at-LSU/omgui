use std::sync::atomic::{AtomicUsize, Ordering};
use std::{sync::Arc, time::Duration};
use omgui_bus::SessionWriter;
use omgui_bus_api::NodeKey;
use omgui_core_api::{Dom, Draft, ElementKind, NodeId, Patch, PatchSink, Role, SessionMode, TurnStatus, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_harness_api::{Answer, workspace::AppEvent};
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_session::{library::Live, plan};
use tempfile::TempDir;

use super::Application;

pub type Feed = tokio::sync::broadcast::Receiver<AppEvent>;

pub fn local(data: &TempDir, key: u8, adapter: impl Adapter + 'static) -> Application {
    let app = Application::open_local(data.path().into(), NodeKey([key; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(adapter), &["always-ask"]);
    app
}

pub fn scripted(key: u8) -> (TempDir, Application, ScriptedAdapter) {
    let data = tempfile::tempdir().unwrap();
    let adapter = ScriptedAdapter::new("scripted");
    let app = local(&data, key, adapter.clone());
    (data, app, adapter)
}

pub fn decide(value: &str) -> Answer {
    Answer { values: vec![value.into()], by: "operator".into(), ..Answer::default() }
}

#[track_caller]
pub fn only_card(dom: &Dom, expected: &str) -> NodeId {
    let mut cards = dom.iter().filter(|n| n.is_waiting_decision());
    let card = cards.next().expect("missing decision");
    assert_eq!(card.text, expected);
    assert!(cards.next().is_none(), "more than one waiting decision");
    card.id
}

pub fn assert_executed(app: &Application, id: &str, text: &str) {
    let dom = app.snapshot(id).unwrap();
    let mut prompts = dom.iter().filter(|n| n.is_user_message());
    assert!(prompts.next().unwrap().text.ends_with(&format!("\n\n{text}")));
    assert!(prompts.next().is_none());
}

pub fn restore_on_selection(app: &Application, data: &TempDir, writer: &Arc<SessionWriter>, message: NodeId) -> Arc<AtomicUsize> {
    let restore = writer.clone();
    let selections = Arc::new(AtomicUsize::new(0));
    let count = selections.clone();
    app.configure_session_services(data.path().into(), Arc::new(move |_| {
        if count.fetch_add(1, Ordering::Relaxed) == 0 { restore.commit(Draft::set_text(message, "A3")).unwrap(); }
        (Arc::new(|_, _| Box::pin(async { Ok("reviewed".into()) })), None)
    }));
    selections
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

pub async fn observe<T>(feed: &mut Feed, inspect: impl Fn() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(found) = inspect() { return found; }
            feed.recv().await.unwrap();
        }
    }).await.expect("the journal did not publish the expected node")
}

pub async fn journal(feed: &mut Feed, reached: impl Fn(u64) -> bool) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if reached(seq)) {}
    }).await.expect("journal publication stalled");
}

pub async fn through(feed: &mut Feed, expected: u64) {
    journal(feed, |seq| seq == expected).await;
}

pub struct History<W = Arc<SessionWriter>> {
    pub writer: W,
    pub root: NodeId,
}

impl<W: AsRef<SessionWriter>> History<W> {
    pub fn new(writer: W) -> Self {
        Self { root: writer.as_ref().with_dom(|dom| dom.root().unwrap().id), writer }
    }

    pub fn commit(&self, draft: Draft) -> Patch {
        self.writer.as_ref().commit(draft).unwrap()
    }

    pub fn insert_turn(&self, status: TurnStatus) -> Patch {
        self.commit(Draft::insert(self.root, ElementKind::Turn, [(attr::STATUS, status)], ""))
    }

    pub fn turn(&self, status: TurnStatus) -> NodeId {
        self.insert_turn(status).node
    }

    pub fn message(&self, parent: NodeId, text: impl Into<String>) -> NodeId {
        self.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).node
    }

    pub fn entry(&self, status: TurnStatus, text: &str) -> (NodeId, NodeId) {
        let turn = self.turn(status);
        (turn, self.message(turn, text))
    }

    pub fn propose(&self, status: TurnStatus, text: &str) -> (NodeId, NodeId) {
        let (turn, message) = self.entry(status, text);
        if status == TurnStatus::Running { self.status(turn, TurnStatus::Done); }
        (turn, message)
    }

    pub fn status(&self, turn: NodeId, status: TurnStatus) {
        self.commit(Draft::set(turn, attr::STATUS, status));
    }

    pub fn edit(&self, message: NodeId, text: &str) {
        self.commit(Draft::set_text(message, text));
    }

    pub fn flood(&self, turn: NodeId, status: TurnStatus, count: usize) {
        for _ in 0..count { self.status(turn, status); }
    }

    pub fn alternate(&self, message: NodeId, count: usize, noise: Option<NodeId>) {
        for i in 0..count {
            self.edit(message, if i % 2 == 0 { "x" } else { "y" });
            if let Some(node) = noise { self.commit(Draft::append(node, "x")); }
        }
    }

    pub fn revise(&self) -> NodeId {
        self.commit(Draft::insert(self.root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Revise the plan")).node
    }
}
