use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use futures::StreamExt;
use omgui_bus::{SessionId, SessionWriter};
use omgui_harness_api::{Answer, Prompt};
use omgui_harness_runtime::SessionConfig;
use omgui_p2p::{Node, NodeConfig, NodeEvent, NodeId as PeerId, NodeSlot, RemoteView};
use omgui_trust::{Action, GrantStore, KeySource, NodeIdentity};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, Result};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::{AppEvent, Application, Inner};

use omgui_p2p::RemoteSession;

use omgui_p2p::binding::{RemoteBinding, closed, key};

#[derive(Default)]
pub(crate) struct RemoteSessions {
    peer: NodeSlot,
    grants: Mutex<Option<Arc<GrantStore>>>,
    bindings: Mutex<Bindings>,
    drivers: Mutex<HashMap<String, Driver>>,
}

struct Driver {
    writer: Weak<SessionWriter>,
    peers: Vec<PeerId>,
}

impl RemoteSessions {
    pub(crate) fn new(peer: NodeSlot) -> Self { Self { peer, ..Self::default() } }

    fn peer_writer(&self, session: &str, peer: PeerId, origin: Weak<SessionWriter>) -> Result<Arc<SessionWriter>> {
        let writer = origin.upgrade().ok_or_else(|| omgui_util_api::error::err(Errc::Conflict, "the peer's target journal was replaced or closed"))?;
        let mut drivers = self.drivers.locked();
        let entry = drivers.entry(session.to_owned()).or_insert_with(|| Driver { writer: origin.clone(), peers: Vec::new() });
        if !entry.writer.ptr_eq(&origin) {
            entry.writer = origin;
            entry.peers.clear();
        }
        if !entry.peers.contains(&peer) { entry.peers.push(peer); }
        Ok(writer)
    }
}

#[derive(Default)]
struct Bindings {
    generation: u64,
    open: HashMap<SessionId, OpenRemote>,
    events: Option<Listener>,
}

impl Bindings {
    fn active(&self, id: &SessionId) -> Option<RemoteBinding> {
        self.open.get(id).filter(|open| open.view.ended().is_none()).map(|open| open.binding.clone())
    }
}

pub(super) struct Listener(pub(super) JoinHandle<()>);

impl Drop for Listener {
    fn drop(&mut self) { self.0.abort(); }
}

struct OpenRemote {
    binding: RemoteBinding,
    view: Arc<RemoteView>,
    _close: watch::Sender<()>,
}

impl OpenRemote {
    fn new(id: SessionId, view: RemoteView) -> Self {
        let (close, closed) = watch::channel(());
        let view = Arc::new(view);
        let binding = RemoteBinding::new(id, &view, closed);
        Self { binding, view, _close: close }
    }
}

impl Drop for OpenRemote {
    fn drop(&mut self) { self.view.writer().close(); }
}

fn no_peer() -> Error { omgui_util_api::error::err(Errc::Closed, "the peer node isn't running") }

impl Application {
    pub fn peer_slot(&self) -> &NodeSlot { &self.0.remote.peer }

    pub fn peer_drivers(&self, session: &str) -> Vec<PeerId> {
        let live = self.library().live(session);
        let mut drivers = self.0.remote.drivers.locked();
        if let Some(entry) = drivers.get(session)
            && live.as_ref().is_some_and(|live| Arc::as_ptr(&live.writer) == entry.writer.as_ptr())
        {
            return entry.peers.clone();
        }
        drivers.remove(session);
        Vec::new()
    }

    pub fn peer_remote_guard(&self) -> impl Fn(&str, &str, Action) -> bool + Send + Sync + 'static {
        let weak = Arc::downgrade(&self.0);
        move |session, host, action| {
            let Some(inner) = weak.upgrade() else { return false };
            let app = Application(inner);
            let lineage = app.delegation_launchers(session).unwrap_or_else(|_| vec![session.to_owned()]);
            let mut drivers = Vec::new();
            for launcher in &lineage {
                for peer in app.peer_drivers(launcher) {
                    if !drivers.contains(&peer) { drivers.push(peer); }
                }
            }
            if drivers.is_empty() { return true; }
            app.peer_slot().get().is_some_and(|node| drivers.iter().all(|peer| node.allows_ssh(peer, host, action)))
        }
    }

    pub async fn start_peer_node(&self, config: NodeConfig) -> Result<()> {
        let app = self.clone();
        let node = tokio::task::spawn_blocking(move || {
            let data = app.data_dir();
            let grants = {
                let mut slot = app.0.remote.grants.locked();
                match &*slot {
                    Some(store) => Arc::clone(store),
                    None => slot.insert(Arc::new(GrantStore::open(&data.join("grants.db"))?)).clone(),
                }
            };
            let (identity, source) = match omgui_trust::load_app_identity(data) {
                Ok(pair) => pair,
                Err(error) => (NodeIdentity::generate()?, KeySource::Memory { reason: error.to_string() }),
            };
            Node::open(config, source, app.library().clone(), grants.authority(&identity))
        }).await.map_err(omgui_task::join_error)??;
        let generation = {
            let mut bindings = self.0.remote.bindings.locked();
            if bindings.events.is_some() {
                return Err(omgui_util_api::error::err(Errc::AlreadyExists, "a peer node is already attached"));
            }
            let events = node.events();
            bindings.events = Some(Listener(tokio::spawn(accept_peer_requests(Arc::downgrade(&self.0), events))));
            self.peer_slot().set(Some(node.clone()));
            bindings.generation += 1;
            bindings.generation
        };
        let started = node.start().await;
        let attached = self.0.remote.bindings.locked().generation == generation;
        if !attached {
            node.stop().await;
            return Err(no_peer());
        }
        started
    }

    pub fn detach_peer_node(&self) -> Option<Node> {
        let (node, events, retired) = {
            let mut bindings = self.0.remote.bindings.locked();
            bindings.generation += 1;
            let node = self.peer_slot().get();
            self.peer_slot().set(None);
            (node, bindings.events.take(), std::mem::take(&mut bindings.open))
        };
        drop(events);
        drop(retired);
        node
    }

    pub async fn stop_peer_node(&self) {
        if let Some(node) = self.detach_peer_node() { node.stop().await; }
    }

    pub async fn list_remote_sessions(&self, peer: &str) -> Result<Vec<RemoteSession>> {
        self.peer_slot().get().ok_or_else(no_peer)?.list_remote(peer).await
    }

    pub fn cached_remote_sessions(&self) -> Vec<RemoteSession> {
        self.peer_slot().get().map_or_else(Vec::new, |node| node.remote_sessions())
    }

    pub async fn open_remote_session(&self, peer: &str, session: &str) -> Result<RemoteBinding> {
        let peer = Node::parse_key(peer)?.to_string();
        let id = key(&peer, session);
        let (node, generation) = {
            let bindings = self.0.remote.bindings.locked();
            if let Some(binding) = bindings.active(&id) { return Ok(binding); }
            (self.peer_slot().get().ok_or_else(no_peer)?, bindings.generation)
        };
        let view = node.open_remote(&peer, session).await?;
        let (binding, retired) = {
            let mut bindings = self.0.remote.bindings.locked();
            if bindings.generation != generation { return Err(closed()); }
            if let Some(binding) = bindings.active(&id) { return Ok(binding); }
            let open = OpenRemote::new(id.clone(), view);
            (open.binding.clone(), bindings.open.insert(id, open))
        };
        drop(retired);
        Ok(binding)
    }

    pub fn close_remote_session(&self, binding: &RemoteBinding) -> bool {
        let retired = {
            let mut bindings = self.0.remote.bindings.locked();
            if !bindings.open.get(binding.id()).is_some_and(|open| open.binding.same_binding(binding)) {
                return false;
            }
            bindings.open.remove(binding.id())
        };
        drop(retired);
        true
    }

    pub async fn fork_remote_session(&self, peer: &str, session: &str) -> Result<String> {
        self.peer_slot().get().ok_or_else(no_peer)?.fork_remote(peer, session).await
    }

    async fn apply_peer_request(&self, event: NodeEvent) {
        let (peer, session, action, result) = match event {
            NodeEvent::PromptRequested { peer, session, origin, text } => {
                let result = match self.0.remote.peer_writer(&session, peer, origin) {
                    Ok(writer) => self.send_peer_prompt(&session, &writer, Prompt { text, by: peer.to_string(), ..Default::default() }).await,
                    Err(error) => Err(error),
                };
                (peer, session, "prompt", result)
            }
            NodeEvent::AnswerRequested { peer, session, origin, decision, values, reason } => {
                let result = match self.0.remote.peer_writer(&session, peer, origin) {
                    Ok(writer) => self.answer_in(&session, &writer, decision, Answer { values, reason, by: peer.to_string() }).await,
                    Err(error) => Err(error),
                };
                (peer, session, "answer", result)
            }
            NodeEvent::Changed | NodeEvent::TailscaleChanged => return,
        };
        if let Err(error) = result {
            self.publish(AppEvent::Problem { session, message: format!("The {action} from {peer} wasn't taken: {error}") });
        }
    }

    async fn send_peer_prompt(&self, session: &str, writer: &Arc<SessionWriter>, prompt: Prompt) -> Result<()> {
        if let Err(error) = self.resume_in(session, writer, SessionConfig::default()).await
            && !(error.code == Errc::AlreadyExists && self.binding(session).is_some())
        {
            return Err(error);
        }
        self.send_in(session, writer, prompt).await
    }
}

async fn accept_peer_requests(app: Weak<Inner>, events: broadcast::Receiver<NodeEvent>) {
    let app = &app;
    futures::stream::unfold(events, |mut events| async {
        loop {
            match events.recv().await {
                Ok(NodeEvent::Changed | NodeEvent::TailscaleChanged) => {}
                Ok(event) => return Some((event, events)),
                Err(broadcast::error::RecvError::Lagged(skipped)) => tracing::warn!(skipped, "missed peer events"),
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .for_each_concurrent(16, move |event| async move {
        if let Some(app) = app.upgrade() { Application(app).apply_peer_request(event).await; }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_bus_api::NodeKey;
    use omgui_core_api::{DecisionStatus, Draft, ElementKind, PatchSink, Value, attr};
    use omgui_harness::testing::ScriptedAdapter;

    impl Application {
        pub(crate) fn test_local(node: &str) -> (tempfile::TempDir, Self) {
            let dir = tempfile::tempdir().unwrap();
            let app = Self::open_local(dir.path().into(), NodeKey([1; 32]), node.into()).unwrap();
            (dir, app)
        }
    }

    async fn owner(session: &str) -> (tempfile::TempDir, Application, Arc<SessionWriter>) {
        let (dir, app) = Application::test_local("owner");
        app.register_adapter(Arc::new(ScriptedAdapter::new("omp").with_question()), &[]);
        let writer = start(&app, session).await;
        (dir, app, writer)
    }

    async fn start(app: &Application, session: &str) -> Arc<SessionWriter> {
        app.start("omp", SessionConfig {
            session_id: session.to_owned(), cwd: app.data_dir().to_owned(), ..Default::default()
        }).await.unwrap();
        app.library().live(session).unwrap().writer
    }

    async fn deliver(app: &Application, event: NodeEvent) {
        let (node, inbox) = broadcast::channel(1);
        node.send(event).unwrap();
        drop(node);
        accept_peer_requests(Arc::downgrade(&app.0), inbox).await;
    }

    #[tokio::test]
    async fn an_owner_without_a_frontend_resumes_and_records_the_peers_identity() {
        let session = "shared";
        let (_dir, app, _) = owner(session).await;
        app.close(session, false).await.unwrap();
        let writer = app.library().open(session).unwrap().writer;
        let origin = Arc::downgrade(&writer);

        let peer = omgui_trust::PublicKey([2; 32]);
        let author = peer.to_string();
        deliver(&app, NodeEvent::PromptRequested { peer, session: session.to_owned(), origin: origin.clone(), text: "Choose a color".to_owned() }).await;
        let dom = app.snapshot(session).unwrap();
        let prompt = dom.iter().find(|node| node.is_user_message()).unwrap();
        assert_eq!(prompt.str_attr(attr::BY), Some(author.as_str()));
        let decision = dom.iter().find(|node| node.is_waiting_decision()).unwrap().id;

        deliver(&app, NodeEvent::AnswerRequested {
            peer, session: session.to_owned(), origin, decision, values: vec!["Blue".to_owned()], reason: Some("Peer preference".to_owned())
        }).await;
        let dom = app.snapshot(session).unwrap();
        let answer = dom.get(decision).unwrap();
        assert_eq!(answer.str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str()));
        assert_eq!(answer.str_attr(attr::BY), Some(author.as_str()));
        assert_eq!(answer.str_attr(attr::REASON), Some("Peer preference"));
        assert_eq!(app.peer_drivers(session), vec![peer], "a prompt and an answer share one authenticated driver");
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn queued_peer_requests_cannot_target_a_replacement_journal() {
        let session = "shared";
        let (_dir, app, old_writer) = owner(session).await;
        let prompt = || Prompt { text: "Choose a color".to_owned(), ..Default::default() };
        app.send(session, prompt()).await.unwrap();
        let decision = old_writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_decision()).unwrap().id);
        app.close(session, true).await.unwrap();
        start(&app, session).await;
        app.send(session, prompt()).await.unwrap();
        assert!(app.snapshot(session).unwrap().get(decision).unwrap().is_waiting_decision());

        let peer = omgui_trust::PublicKey([2; 32]);
        let origin = Arc::downgrade(&old_writer);
        deliver(&app, NodeEvent::PromptRequested {
            peer, session: session.to_owned(), origin: origin.clone(), text: "Not for this journal".to_owned()
        }).await;
        deliver(&app, NodeEvent::AnswerRequested {
            peer, session: session.to_owned(), origin, decision, values: vec!["Blue".to_owned()], reason: None
        }).await;

        let dom = app.snapshot(session).unwrap();
        assert!(app.peer_drivers(session).is_empty(), "stale requests cannot claim the new journal");
        assert_eq!(dom.iter().filter(|node| node.is_user_message()).count(), 1);
        assert!(dom.get(decision).unwrap().is_waiting_decision());
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn peer_drivers_follow_authenticated_requests_not_journal_fields() {
        let session = "shared";
        let (_dir, app, writer) = owner(session).await;
        let peer = omgui_trust::PublicKey([2; 32]);
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let spoof = Draft::insert(root, ElementKind::Message, [
            (attr::ROLE, Value::from("user")),
            (attr::BY, Value::from(peer.to_string().as_str())),
        ], "spoof");
        writer.commit(spoof).unwrap();
        assert!(app.peer_drivers(session).is_empty(), "journal attributes are not authority");
        assert!(app.peer_remote_guard()(session, "build", Action::Exec), "local sessions keep operating");

        let origin = Arc::downgrade(&writer);
        deliver(&app, NodeEvent::PromptRequested { peer, session: session.to_owned(), origin, text: "Run it".to_owned() }).await;
        assert_eq!(app.peer_drivers(session), vec![peer]);
        assert!(!app.peer_remote_guard()(session, "build", Action::Exec), "a peer-driven session without a running node is refused");

        app.close(session, true).await.unwrap();
        start(&app, session).await;
        assert!(app.peer_drivers(session).is_empty(), "a replacement journal clears peer provenance");
        assert!(app.peer_remote_guard()(session, "build", Action::Exec));
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn sessions_launched_by_a_peer_driven_session_inherit_its_peer_check() {
        let (_dir, app, lead) = owner("lead").await;
        let child = start(&app, "child").await;
        let root = child.with_dom(|dom| dom.root().unwrap().id);
        child.commit(Draft::set(root, attr::PARENT_SESSION, "lead")).unwrap();
        child.commit(Draft::set(root, attr::PARENT_CALL, 1i64)).unwrap();
        child.commit(Draft::set(root, attr::DELEGATION_DETACHED, true)).unwrap();
        assert!(app.peer_remote_guard()("child", "build", Action::Exec), "a locally driven lineage keeps operating");

        let peer = omgui_trust::PublicKey([3; 32]);
        deliver(&app, NodeEvent::PromptRequested { peer, session: "lead".to_owned(), origin: Arc::downgrade(&lead), text: "Delegate it".to_owned() }).await;
        assert!(!app.peer_remote_guard()("child", "build", Action::Exec), "a delegated child carries its launcher's peer");
        app.shutdown().await.unwrap();
    }
}
