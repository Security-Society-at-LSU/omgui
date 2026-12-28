use std::collections::{HashMap, hash_map::Entry};
use std::sync::{Arc, Mutex, Weak};

use futures::StreamExt;
use omgui_bus::{SessionId, SessionWriter};
use omgui_bus_api::NodeKey;
use omgui_harness_api::{Answer, Prompt};
use omgui_harness_runtime::SessionConfig;
use omgui_p2p::{Node, NodeConfig, NodeEvent, NodeId as PeerId, NodeSlot, RemoteView};
use omgui_trust::{Action, GrantStore};
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, Result};
use tokio::sync::{broadcast, watch};
use omgui_task::OwnedTask;

use crate::{AppEvent, Application, Inner};

use omgui_p2p::RemoteSession;

use omgui_p2p::binding::{Peers, RemoteBinding, closed, key};

#[derive(Default)]
pub(crate) struct RemoteSessions {
    peer: NodeSlot,
    grants: Mutex<Option<Arc<GrantStore>>>,
    bindings: Mutex<Bindings>,
}

impl RemoteSessions {
    pub(crate) fn new(peer: NodeSlot) -> Self { Self { peer, ..Self::default() } }
}

#[derive(Default)]
struct Bindings {
    generation: u64,
    open: HashMap<SessionId, OpenRemote>,
    events: Option<OwnedTask>,
}

impl Bindings {
    fn acquire(&mut self, id: &SessionId) -> Option<RemoteBinding> {
        let open = self.open.get_mut(id)?;
        if open.view.ended().is_some() { return None; }
        open.users += 1;
        Some(open.binding.clone())
    }
}

struct OpenRemote {
    binding: RemoteBinding,
    view: Arc<RemoteView>,
    users: usize,
    _close: watch::Sender<()>,
}

impl OpenRemote {
    fn new(id: SessionId, view: RemoteView) -> Self {
        let (close, closed) = watch::channel(());
        let view = Arc::new(view);
        let binding = RemoteBinding::new(id, &view, closed);
        Self { binding, view, users: 1, _close: close }
    }
}

impl Drop for OpenRemote {
    fn drop(&mut self) { self.view.writer().close(); }
}

fn no_peer() -> Error { omgui_util_api::error::err(Errc::Closed, "the peer node isn't running") }

#[async_trait::async_trait]
impl Peers for Application {
    fn peer_slot(&self) -> &NodeSlot { &self.0.remote.peer }

    async fn start_peer_node(&self, config: NodeConfig) -> Result<()> {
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
            let (identity, source) = omgui_trust::load_app_identity(data)?;
            Node::open(config, source, app.library().clone(), grants.authority(&identity))
        }).await.map_err(omgui_task::join_error)??;
        let generation = {
            let mut bindings = self.0.remote.bindings.locked();
            Errc::AlreadyExists.reject_if(bindings.events.is_some(),
                "a peer node is already attached")?;
            let events = node.events();
            bindings.events = Some(OwnedTask::new(tokio::spawn(accept_peer_requests(Arc::downgrade(&self.0), events))));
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

    async fn stop_peer_node(&self) {
        if let Some(node) = self.detach_peer_node() { node.stop().await; }
    }

    fn cached_remote_sessions(&self) -> Vec<RemoteSession> {
        self.peer_slot().get().map_or_else(Vec::new, |node| node.remote_sessions())
    }

    async fn open_remote_session(&self, peer: &str, session: &str) -> Result<RemoteBinding> {
        let peer = Node::parse_key(peer)?.to_string();
        let id = key(&peer, session);
        let (node, generation) = {
            let mut bindings = self.0.remote.bindings.locked();
            if let Some(binding) = bindings.acquire(&id) { return Ok(binding); }
            (self.peer_slot().get().ok_or_else(no_peer)?, bindings.generation)
        };
        let view = node.open_remote(&peer, session).await?;
        let (binding, retired) = {
            let mut bindings = self.0.remote.bindings.locked();
            if bindings.generation != generation {
                (Err(closed()), None)
            } else if let Some(binding) = bindings.acquire(&id) {
                (Ok(binding), None)
            } else {
                let open = OpenRemote::new(id.clone(), view);
                (Ok(open.binding.clone()), bindings.open.insert(id, open))
            }
        };
        drop(retired);
        binding
    }

    fn close_remote_session(&self, binding: &RemoteBinding) -> bool {
        let retired = match self.0.remote.bindings.locked().open.entry(binding.id().clone()) {
            Entry::Occupied(mut open) if open.get().binding.same_binding(binding) => {
                let users = &mut open.get_mut().users;
                *users = users.saturating_sub(1);
                if *users > 0 { return false; }
                open.remove()
            }
            _ => return false,
        };
        drop(retired);
        true
    }

    async fn fork_remote_session(&self, peer: &str, session: &str) -> Result<String> {
        self.peer_slot().get().ok_or_else(no_peer)?.fork_remote(peer, session).await
    }
}

impl Application {
    pub fn peer_drivers(&self, session: &str) -> Vec<PeerId> {
        self.library().peer_drivers(session).into_iter().map(|key| omgui_trust::PublicKey(key.0)).collect()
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

    async fn apply_peer_request(&self, event: NodeEvent) {
        let (peer, session, action, result) = match event {
            NodeEvent::PromptRequested { peer, session, origin, text } => {
                let result = match self.library().peer_writer(&session, NodeKey(peer.0), &origin) {
                    Ok(writer) => self.send_peer_prompt(&session, &writer, Prompt { text, by: peer.to_string(), ..Default::default() }).await,
                    Err(error) => Err(error),
                };
                (peer, session, "prompt", result)
            }
            NodeEvent::AnswerRequested { peer, session, origin, decision, values, reason } => {
                let result = match self.library().peer_writer(&session, NodeKey(peer.0), &origin) {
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
    use omgui_core_api::{DecisionStatus, Draft, ElementKind, PatchSink, Value, attr};
    use omgui_harness::testing::ScriptedAdapter;

    async fn owner(session: &str) -> (tempfile::TempDir, Application, Arc<SessionWriter>) {
        let (dir, app) = Application::test_local("owner");
        app.register_adapter(Arc::new(ScriptedAdapter::new("omp").with_question()), &[]);
        let writer = start(&app, session).await;
        (dir, app, writer)
    }

    async fn start(app: &Application, session: &str) -> Arc<SessionWriter> {
        app.start("omp", app.test_config(session)).await.unwrap();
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

        assert!(app.peer_drivers(session).is_empty(), "stale requests cannot claim the new journal");
        let current = app.library().live(session).unwrap().writer;
        let active = omgui_trust::PublicKey([3; 32]);
        app.library().peer_writer(session, NodeKey(active.0), &Arc::downgrade(&current)).unwrap();
        assert!(app.library().peer_writer(session, NodeKey(peer.0), &Arc::downgrade(&old_writer)).is_err());
        assert_eq!(app.peer_drivers(session), [active]);
        assert!(!app.peer_remote_guard()(session, "build", Action::Exec));
        let dom = app.snapshot(session).unwrap();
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

    async fn peer_app(name: &str) -> (tempfile::TempDir, Application, Node) {
        use std::net::SocketAddr;
        use std::time::Duration;
        use omgui_p2p::KeySource;
        let dir = tempfile::tempdir().unwrap();
        let identity = omgui_trust::NodeIdentity::generate().unwrap();
        let key = identity.public_key();
        let app = Application::open_local(dir.path().into(), NodeKey(key.0), key.to_string()).unwrap();
        let grants = Arc::new(GrantStore::open(&dir.path().join("grants.db")).unwrap());
        let mut config = NodeConfig::new(dir.path().join("node"), name, "0.4.2");
        config.bind = SocketAddr::from(([127, 0, 0, 1], 0));
        config.mdns = false;
        config.presence_interval = Duration::from_secs(3600);
        let node = Node::open(config, KeySource::Memory { reason: "test".into() }, app.library().clone(), grants.authority(&identity)).unwrap();
        app.peer_slot().set(Some(node.clone()));
        node.start().await.unwrap();
        (dir, app, node)
    }

    fn udp_addr(node: &Node) -> String {
        match node.status().endpoint {
            omgui_p2p::Endpoint::Listening { udp, .. } => udp[0].to_string(),
            other => panic!("not listening: {other:?}"),
        }
    }

    fn lease_count(app: &Application, id: &SessionId) -> Option<usize> {
        app.0.remote.bindings.locked().open.get(id).map(|open| open.users)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn shared_remote_leases_count_users_and_ignore_stale_ended_closes() {
        use omgui_bus_api::trust::{Resource, Scope};
        let (_owner_dir, owner_app, owner_node) = peer_app("owner").await;
        let (_guest_dir, guest_app, guest_node) = peer_app("guest").await;
        let owner_key = owner_node.key().to_string();
        let guest_key = guest_node.key().to_string();
        guest_node.add_peer(&owner_key, Some(&udp_addr(&owner_node))).await.unwrap();
        owner_node.add_peer(&guest_key, Some(&udp_addr(&guest_node))).await.unwrap();

        let session = "shared-lease";
        let id = key(&owner_key, session);
        let writer = owner_app.library().create(session).unwrap().writer;
        writer.commit(crate::tests::session_root(session, "omp", &owner_key, omgui_util_api::time::now_ms(), [(attr::SCHEMA, 1_i64.into())])).unwrap();
        let grant_scopes = || vec![Scope::new(Resource::Session { id: session.into() }, [Action::View]).unwrap()];
        let first_grant = owner_node.issue_grant(&guest_key, grant_scopes(), None, false).await.unwrap();

        assert!(guest_app.open_remote_session(&owner_key, "missing").await.is_err());
        assert_eq!(lease_count(&guest_app, &key(&owner_key, "missing")), None);

        let b1 = guest_app.open_remote_session(&owner_key, session).await.unwrap();
        assert_eq!(lease_count(&guest_app, &id), Some(1));
        let b2 = guest_app.open_remote_session(&owner_key, session).await.unwrap();
        assert!(b1.same_binding(&b2));
        assert_eq!(lease_count(&guest_app, &id), Some(2));

        assert!(!guest_app.close_remote_session(&b1));
        assert_eq!(lease_count(&guest_app, &id), Some(1));
        assert!(b2.ended().is_none());

        owner_node.revoke_grant(&first_grant).await.unwrap();
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        writer.commit(omgui_core_api::Draft::set(root, attr::TITLE, "after revoke")).unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while b2.ended().is_none() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(b2.ended().is_some());

        owner_node.issue_grant(&guest_key, grant_scopes(), None, false).await.unwrap();
        let replacement = guest_app.open_remote_session(&owner_key, session).await.unwrap();
        assert!(!replacement.same_binding(&b2));
        assert_eq!(lease_count(&guest_app, &id), Some(1));
        assert!(!guest_app.close_remote_session(&b2));
        assert_eq!(lease_count(&guest_app, &id), Some(1));
        assert!(replacement.ended().is_none());
        assert!(guest_app.close_remote_session(&replacement));
        assert_eq!(lease_count(&guest_app, &id), None);

        let _ = guest_app.detach_peer_node();
        assert_eq!(guest_app.open_remote_session(&owner_key, session).await.unwrap_err().code, Errc::Closed);

        guest_node.stop().await;
        owner_node.stop().await;
        guest_app.shutdown().await.unwrap();
        owner_app.shutdown().await.unwrap();
    }
}
