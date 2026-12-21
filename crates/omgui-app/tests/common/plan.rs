use std::sync::atomic::{AtomicUsize, Ordering};
use std::{sync::Arc, time::Duration};
use omgui_bus::SessionWriter;
use omgui_bus_api::NodeKey;
use omgui_core_api::{Dom, Draft, ElementKind, NodeId, Patch, PatchSink, Role, SessionMode, TurnStatus, attr};
use omgui_harness::testing::{ScriptedAdapter, vote};
use omgui_harness_api::{Answer, workspace::AppEvent};
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_session::plan;
use tempfile::TempDir;

use super::Application;

pub type Feed = tokio::sync::broadcast::Receiver<AppEvent>;

pub fn local(data: &TempDir, key: u8, adapter: impl Adapter + 'static) -> Application {
    let app = Application::open_local(data.path().into(), NodeKey([key; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(adapter), &["always-ask"]);
    app
}

pub fn scripted(key: u8, adapter: ScriptedAdapter) -> (TempDir, Application, ScriptedAdapter) {
    let data = tempfile::tempdir().unwrap();
    let app = local(&data, key, adapter.clone());
    (data, app, adapter)
}

pub fn decide(value: &str) -> Answer {
    vote("operator", value)
}

#[track_caller]
pub fn only_card(dom: &Dom, expected: &str) -> NodeId {
    let mut cards = dom.iter().filter(|n| n.is_waiting_decision());
    let card = cards.next().expect("missing decision");
    assert_eq!(card.text, expected);
    assert!(cards.next().is_none(), "more than one waiting decision");
    card.id
}

#[track_caller]
pub fn assert_plan_denial(writer: &SessionWriter, writes: &mut omgui_bus::Subscription, id: NodeId, denied: bool, case: impl std::fmt::Debug) {
    let answers = std::iter::from_fn(|| writes.try_recv()).filter(|event| {
        matches!(event, omgui_bus::Event::Patch(p) if p.node == id && matches!(&p.op, omgui_core_api::Op::Set { name, .. } if name == attr::ANSWER))
    });
    assert_eq!(answers.count(), usize::from(denied), "{case:?}");
    if denied {
        writer.with_dom(|dom| {
            let node = dom.get(id).unwrap();
            assert_eq!(node.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), [omgui_core_api::answer::DENY], "{case:?}");
            assert_eq!(node.str_attr(attr::BY), Some("plan-mode"), "{case:?}");
        });
    }
}

pub fn plan_config(data: &TempDir, id: &str, mode: Option<SessionMode>) -> SessionConfig {
    SessionConfig {
        session_id: id.into(), cwd: data.path().into(), approval_mode: Some("always-ask".into()), mode,
        ..SessionConfig::default()
    }
}

pub struct Plan {
    pub id: &'static str,
    pub app: Application,
    pub adapter: ScriptedAdapter,
    pub data: TempDir,
}

impl Plan {
    pub fn new(key: u8, id: &'static str) -> Self {
        let (data, app, adapter) = scripted(key, ScriptedAdapter::new("scripted"));
        Self { id, app, adapter, data }
    }

    pub async fn started(key: u8, id: &'static str) -> (Self, History, Feed, Arc<dyn HarnessSession>) {
        let plan = Self::new(key, id);
        let (log, feed, running) = plan.start(Some(SessionMode::Plan)).await;
        (plan, log, feed, running)
    }

    #[track_caller]
    pub fn assert_executed(&self, text: &str) {
        let dom = self.app.snapshot(self.id).unwrap();
        let mut prompts = dom.iter().filter(|n| n.is_user_message());
        assert!(prompts.next().unwrap().text.ends_with(&format!("\n\n{text}")));
        assert!(prompts.next().is_none());
    }

    pub fn restore_on_selection(&self, writer: &Arc<SessionWriter>, message: NodeId) -> Arc<AtomicUsize> {
        let restore = writer.clone();
        let selections = Arc::new(AtomicUsize::new(0));
        let count = selections.clone();
        self.app.configure_session_services(self.data.path().into(), Arc::new(move |_| {
            if count.fetch_add(1, Ordering::Relaxed) == 0 { restore.commit(Draft::set_text(message, "A3")).unwrap(); }
            (Arc::new(|_, _| Box::pin(async { Ok("reviewed".into()) })), None)
        }));
        selections
    }

    pub fn config(&self, mode: Option<SessionMode>) -> SessionConfig {
        plan_config(&self.data, self.id, mode)
    }

    pub async fn start(&self, mode: Option<SessionMode>) -> (History, Feed, Arc<dyn HarnessSession>) {
        let feed = self.app.subscribe();
        let running = self.app.start("scripted", self.config(mode)).await.unwrap();
        (self.history(), feed, running)
    }

    pub async fn prepare(&self, mode: Option<SessionMode>) -> (History, Arc<dyn HarnessSession>, Dom) {
        let config = SessionConfig { app_plan: true, ..self.config(mode) };
        let writer = self.app.library().create(self.id).unwrap().writer;
        let running = self.adapter.start(config, writer.clone()).await.unwrap();
        let dom = writer.with_dom(Dom::clone);
        (History::new(writer), Arc::from(running), dom)
    }

    pub async fn seed(&self, mode: Option<SessionMode>) -> (History, Arc<dyn HarnessSession>, NodeId) {
        let (log, running, dom) = self.prepare(mode).await;
        let step = plan::begin(&dom, log.writer.as_ref()).unwrap();
        (log, running, step)
    }

    pub fn history(&self) -> History {
        History::new(self.app.library().live(self.id).unwrap().writer)
    }

    pub fn bind(&self, session: Arc<dyn HarnessSession>) {
        self.app.bind(self.id, session).unwrap();
    }

    pub async fn rebind(&self, running: &Arc<dyn HarnessSession>, config: SessionConfig) {
        self.app.retire(self.id, running).unwrap().await.unwrap();
        self.app.resume(self.id, config).await.unwrap();
    }
}

pub async fn observe<T>(feed: &mut Feed, inspect: impl Fn() -> Option<T>) -> T {
    event(feed, "the journal did not publish the expected node", |_| inspect()).await
}

pub async fn event<T>(feed: &mut Feed, failure: &str, inspect: impl Fn(Option<AppEvent>) -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(2), async {
        let mut event = None;
        loop {
            if let Some(found) = inspect(event) { return found; }
            event = Some(feed.recv().await.unwrap());
        }
    }).await.expect(failure)
}

pub async fn journal(feed: &mut Feed, reached: impl Fn(u64) -> bool) {
    event(feed, "journal publication stalled", |event| {
        matches!(event?, AppEvent::Journal { seq, .. } if reached(seq)).then_some(())
    }).await;
}

pub async fn through(feed: &mut Feed, expected: u64) {
    journal(feed, |seq| seq == expected).await;
}

pub struct History {
    pub writer: Arc<SessionWriter>,
    pub root: NodeId,
}

impl History {
    pub fn new(writer: Arc<SessionWriter>) -> Self {
        Self { root: writer.with_dom(|dom| dom.root().unwrap().id), writer }
    }

    pub async fn drain(&self, feed: &mut Feed) {
        let boundary = self.writer.seq();
        journal(feed, |seq| seq >= boundary).await;
    }

    #[track_caller]
    pub fn commit(&self, draft: Draft) -> Patch {
        self.writer.commit(draft).unwrap()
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
