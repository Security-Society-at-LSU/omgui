use std::sync::{Arc, Mutex};
use std::time::Duration;

use omgui_session_view::session_activity::{attr_of, job_kind};
use omgui_core_api::session::turn_prompt;
use omgui_session_view::session::SessionSummary;
use omgui_session_view::session_activity::{ChildSessionState, SessionActivitySnapshot, can_stop_job, job_detached, project_session_activity};
use omgui_session_view::session_tree::{SessionTreeSnapshot, TreeSessionInfo, TreeTurn, session_family};
use omgui_harness_api::{BtwRecord, Feature, SessionEvent};
use omgui_harness_runtime::{HarnessSession, SessionConfig};
use omgui_core_api::{Dom, JobKind, attr};
use omgui_core_api::NodeId;
use omgui_session::rewind;
use omgui_util_api::{LockExt, time::now_ms};
use omgui_util_api::error::{Errc, Result, err, fail};
use tokio::sync::mpsc::UnboundedReceiver;
use omgui_task::OwnedTask;

use crate::{Application, read_journal};

use omgui_harness_api::workspace::{BtwSnapshot, RewindResult};

const BTW_UNSUPPORTED: &str = "Side questions need an omp session";
const BTW_UNBOUND: &str = "Send a message first to start this session";
const BTW_HISTORY_DEADLINE: Duration = Duration::from_secs(10);

pub(crate) fn spawn_btw_observer(
    running: Arc<dyn HarnessSession>,
    btw: Arc<Mutex<Vec<BtwRecord>>>,
    mut rx: UnboundedReceiver<SessionEvent>,
) -> OwnedTask {
    OwnedTask::new(tokio::spawn(async move {
        let mut history = std::pin::pin!(tokio::time::timeout(BTW_HISTORY_DEADLINE, running.btw_history()));
        let (mut streaming, mut loading) = (true, true);
        while streaming || loading {
            tokio::select! {
                result = &mut history, if loading => {
                    loading = false;
                    let Ok(Ok(records)) = result else { continue };
                    let mut list = btw.locked();
                    for record in records.into_iter().rev() {
                        store_btw(&mut list, record, BtwSource::Snapshot);
                    }
                    if !streaming { interrupt_btw(&mut list); }
                }
                event = rx.recv(), if streaming => match event {
                    Some(SessionEvent::BtwRecord(record)) => {
                        store_btw(&mut btw.locked(), record, BtwSource::Stream);
                    }
                    Some(SessionEvent::BtwDelta { record_id, delta }) => {
                        if let Some(record) = btw.locked().iter_mut().find(|r| r.id == record_id) {
                            record.follow_ups.last_mut().map_or(&mut record.answer, |t| &mut t.answer).push_str(&delta);
                        }
                    }
                    Some(_) => {}
                    None => {
                        streaming = false;
                        interrupt_btw(&mut btw.locked());
                    }
                }
            }
        }
    }))
}

enum BtwSource { Stream, Snapshot }

fn should_merge_btw(current: &BtwRecord, incoming: &BtwRecord) -> bool {
    if incoming.follow_ups.len() != current.follow_ups.len() {
        return incoming.follow_ups.len() > current.follow_ups.len();
    }
    let answer_len = |r: &BtwRecord| r.follow_ups.last().map_or(&r.answer, |turn| &turn.answer).len();
    let newer = incoming.updated_at > current.updated_at;
    match (current.running(), incoming.running()) {
        (true, true) => newer && answer_len(incoming) >= answer_len(current),
        (false, false) => newer,
        (_, running) => !running,
    }
}

fn store_btw(list: &mut Vec<BtwRecord>, record: BtwRecord, source: BtwSource) -> &BtwRecord {
    let Some(index) = list.iter().position(|r| r.id == record.id) else {
        list.insert(0, record);
        return &list[0];
    };
    let slot = &mut list[index];
    if matches!(source, BtwSource::Stream) || should_merge_btw(slot, &record) {
        *slot = record;
    }
    slot
}

fn interrupt_btw(list: &mut [BtwRecord]) {
    for record in list {
        let status = record.follow_ups.last_mut().map_or(&mut record.status, |t| &mut t.status);
        if status == "running" { *status = "interrupted".into(); }
    }
}

enum JobAction { Stop, Detach }
enum JobTarget { Inactive, Session, Delegate(String), Native(String) }

fn job_target(dom: &Dom, id: NodeId, action: JobAction) -> Result<JobTarget> {
    let job = dom.get(id).and_then(|job| job_kind(job).map(|kind| (job, kind)));
    let (job, kind) = match action {
        JobAction::Stop => job.ok_or_else(|| err(Errc::NotFound, "Job not found"))?,
        JobAction::Detach => job.filter(|(_, kind)| *kind == JobKind::Subagent)
            .ok_or_else(|| err(Errc::NotFound, "Subagent not found"))?,
    };
    if job_detached(job) || matches!(action, JobAction::Stop) && !can_stop_job(job) { return Ok(JobTarget::Inactive); }
    if kind != JobKind::Subagent { return Ok(JobTarget::Session); }
    if job.attr(attr::DELEGATED_ACCESS).is_some() {
        return attr_of(job, attr::SESSION).map(|id| JobTarget::Delegate(id.to_owned()))
            .ok_or_else(|| err(Errc::NotFound, "Delegated child session not found"));
    }
    Ok(attr_of(job, attr::ID).map_or(JobTarget::Session, |id| JobTarget::Native(id.to_owned())))
}

impl Application {
    fn check_activity_recovery(&self, id: &str) -> Result<()> {
        match read_journal(self.library(), id, rewind::recovery_block)?? {
            Some(reason) => fail(Errc::Busy, reason),
            None => Ok(()),
        }
    }

    pub fn session_activity(&self, id: &str) -> Result<SessionActivitySnapshot> {
        let dom = self.snapshot(id)?;
        let parent_live = self.binding(id).is_some();
        Ok(project_session_activity(id, &dom, parent_live, now_ms(), |child_id| {
            let open_local = self.library().live(child_id).is_some() && self.is_active_child(id, child_id);
            let child_state = match self.binding(child_id) {
                Some(h) if h.has_pending_input() || read_journal(self.library(), child_id, crate::delegation::sessions::dom_busy).unwrap_or(false) => ChildSessionState::Busy,
                Some(_) => ChildSessionState::Idle,
                _ if self.starting_delegation(child_id) => ChildSessionState::Starting,
                _ => ChildSessionState::Asleep,
            };
            (child_state, open_local)
        }))
    }

    pub async fn stop_session_job(&self, session_id: &str, node_id: u64) -> Result<()> {
        let target = read_journal(self.library(), session_id, |dom| job_target(dom, NodeId(node_id), JobAction::Stop))??;
        match target {
            JobTarget::Inactive => Ok(()),
            JobTarget::Session => self.interrupt(session_id).await,
            JobTarget::Delegate(child) => {
                self.cancel_delegation(session_id, &child);
                Ok(())
            }
            JobTarget::Native(agent) => self.binding(session_id)
                .ok_or_else(|| crate::session::missing_binding(session_id))?
                .cancel_subagent(&agent).await.map(drop),
        }
    }

    pub fn detach_session_agent(&self, session_id: &str, node_id: u64) -> Result<String> {
        let target = read_journal(self.library(), session_id, |dom| job_target(dom, NodeId(node_id), JobAction::Detach))??;
        let JobTarget::Delegate(child_id) = target else {
            return fail(Errc::Conflict, "This subagent cannot be detached");
        };
        if !self.is_active_child(session_id, &child_id) || self.library().live(&child_id).is_none() {
            return fail(Errc::Conflict, "This subagent is no longer active");
        }
        self.detach_delegation(session_id, &child_id);
        Ok(child_id)
    }

    pub fn session_tree(
        &self,
        id: &str,
        harness_label: impl Fn(&str) -> String,
    ) -> Result<SessionTreeSnapshot> {
        let mut catalog = self.library().session_catalog(false)?;
        let current = catalog.entry(id);
        if current.lineage.is_none() {
            current.lineage = Some(omgui_bus::SessionLineage::from_dom(self.snapshot(id)?.as_ref()));
        }
        let family = session_family(catalog.iter().filter_map(|(id, entry)| {
            Some((id, entry.lineage.as_ref()?.parent.as_deref()))
        }), id);
        let tree = family.load(|member_id, needs_turns| -> Result<_> {
            let entry = catalog.entry(&member_id);
            if entry.row.is_none() || (needs_turns && entry.turns.is_none()) {
                let dom = self.snapshot(&member_id)?;
                if entry.row.is_none() { entry.project_snapshot(&member_id, &dom); }
                if needs_turns {
                    entry.turns = self.library().turn_seqs_for(&member_id, &dom).ok().map(|turns| {
                        turns.into_iter().map(|(node, seq)| TreeTurn {
                            node_id: node.0,
                            seq,
                            prompt: turn_prompt(&dom, node).unwrap_or_default(),
                        }).collect()
                    });
                }
            }
            let row = entry.row.as_ref().and_then(Option::as_ref);
            Ok(TreeSessionInfo {
                id: member_id,
                forked_at: entry.lineage.as_ref().and_then(|lineage| lineage.forked_at),
                title: row.map(|r| r.title.clone()).unwrap_or_default(),
                harness: row.and_then(|r| r.harness.clone()),
                delegated: row.is_some_and(|r| r.delegated),
                turns: entry.turns.clone().unwrap_or_default(),
            })
        })?;
        drop(catalog);
        Ok(tree.project(id, harness_label))
    }

    pub async fn fork_at_turn(&self, id: &str, turn_node_id: u64) -> Result<String> {
        self.check_activity_recovery(id)?;
        let source = self.library().through_turn(id, NodeId(turn_node_id))?;
        let new_id = omgui_id::unique("omgui");
        let title = format!(
            "Fork of {}",
            SessionSummary::from_dom(&source).map_or_else(|| "session".to_owned(), |s| s.title)
        );
        let config = SessionConfig { session_id: new_id.clone(), named: true, ..SessionConfig::default() };
        let running = self.fork_source(&source, Some(id), config).await?;
        if let Err(error) = self.name_branch(&new_id, running.as_ref(), title).await {
            let _ = self.close(&new_id, true).await;
            return Err(error);
        }
        Ok(new_id)
    }

    pub async fn rewind_to_turn(&self, id: &str, turn_node_id: u64) -> Result<RewindResult> {
        if self.library().live(id).is_none() {
            self.open_session(id)?;
        }
        self.check_activity_recovery(id)?;
        let recovery = self.rewind(id, NodeId(turn_node_id), SessionConfig::default()).await?;
        let (draft, message) = match recovery {
            Some(rewind::Recovery::Completed { operation, draft }) => {
                if let Some(live) = self.library().live(id) {
                    rewind::consume(&live, operation)?;
                }
                (draft, None)
            }
            Some(rewind::Recovery::Unconfirmed { .. }) => {
                (String::new(), Some("The harness did not confirm this rewind."))
            }
            Some(rewind::Recovery::DeliveryUncertain { submitted, .. }) => {
                (submitted, Some("Recovered prompt delivery is uncertain."))
            }
            None => (String::new(), None),
        };
        Ok(RewindResult {
            status: if message.is_some() { "recovery" } else { "ok" }.into(),
            draft: (!draft.is_empty()).then_some(draft),
            message: message.map(str::to_owned),
        })
    }

    pub fn btw_snapshot(&self, id: &str) -> Result<BtwSnapshot> {
        let harness = read_journal(self.library(), id, |dom| {
            dom.root().filter(|r| r.attr(attr::DELEGATED_ACCESS).is_none())
                .and_then(|r| r.str_attr(attr::HARNESS)).map(str::to_owned)
        })?;
        let available = harness.is_some_and(|h| {
            self.adapter(&h)
                .or_else(|| crate::HARNESSES.find(&h).map(|entry| (entry.build)(&Default::default(), None)))
                .is_some_and(|adapter| adapter.capabilities().has(Feature::SessionExtras))
        });
        let (records, reason) = match available.then(|| self.bound_btw_handle(id)).flatten() {
            Some((_, btw)) => (btw.locked().clone(), None),
            None => (Vec::new(), Some(if available { BTW_UNBOUND } else { BTW_UNSUPPORTED }.into())),
        };
        Ok(BtwSnapshot {
            available,
            bound: reason.is_none(),
            running: records.iter().any(BtwRecord::running),
            reason,
            records,
        })
    }

    pub async fn btw_ask(
        &self,
        id: &str,
        question: String,
        record_id: Option<String>,
    ) -> Result<BtwRecord> {
        let question = question.trim();
        Errc::InvalidArgument.reject_if(question.is_empty(), "Enter a side question to ask")?;
        self.check_activity_recovery(id)?;
        let (running, btw) = self
            .bound_btw_handle(id)
            .ok_or_else(|| err(Errc::Closed, BTW_UNBOUND))?;
        Errc::Unsupported.reject_if(!self.supports_btw(running.harness()), BTW_UNSUPPORTED)?;
        Errc::Busy.reject_if(btw.locked().iter().any(BtwRecord::running),
            "A side question is already running")?;
        let record = running.btw(question.to_owned(), record_id).await?;
        Ok(store_btw(&mut btw.locked(), record, BtwSource::Snapshot).clone())
    }

    pub async fn btw_cancel(&self, id: &str, record_id: Option<String>) -> Result<bool> {
        let running = self.binding(id).ok_or_else(|| crate::session::missing_binding(id))?;
        running.btw_cancel(record_id).await
    }
}

#[cfg(test)]
mod tests {
    use omgui_core::DomEdit;
    use super::*;
    use async_trait::async_trait;
    use omgui_bus::{JournalOptions, Store};
    use omgui_bus_api::NodeKey;
    use omgui_harness_runtime::Adapter;
    use omgui_harness_api::{Answer, Capabilities, Prompt, SessionState};
    use omgui_core_api::writer::DomWriter;
    use omgui_core_api::{Draft, PatchSink};
    use tokio::sync::{Notify, mpsc::UnboundedSender};

    #[derive(Default)]
    struct MockBtwState {
        events_tx: Mutex<Option<UnboundedSender<SessionEvent>>>,
        release_ask: Notify,
        ask_entered: Notify,
        release_history: Notify,
        history_records: Mutex<Vec<BtwRecord>>,
        start: Mutex<Option<futures::future::BoxFuture<'static, Result<()>>>>,
    }

    #[derive(Clone)]
    struct MockBtw {
        state: Arc<MockBtwState>,
    }

    #[async_trait]
    impl Adapter for MockBtw {
        fn harness(&self) -> &'static str {
            "omp"
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities { features: vec![Feature::SessionExtras], ..Default::default() }
        }

        async fn start(
            &self,
            config: SessionConfig,
            sink: Arc<dyn PatchSink>,
        ) -> Result<Box<dyn HarnessSession>> {
            *self.state.events_tx.locked() = config.session_events.clone();
            let start = self.state.start.locked().take();
            if let Some(start) = start { start.await?; }
            omgui_harness_runtime::insert_root(&DomWriter::new(&*sink), "omp", &config)?;
            Ok(Box::new(self.clone()))
        }

        async fn resume(
            &self,
            _config: SessionConfig,
            _dom: &Dom,
            _sink: Arc<dyn PatchSink>,
        ) -> Result<Box<dyn HarnessSession>> {
            fail(Errc::Unsupported, "resume unused")
        }
    }

    fn running_record(id: &str, question: String) -> BtwRecord {
        BtwRecord { id: id.into(), question, status: "running".into(), updated_at: 1.0, ..Default::default() }
    }

    fn complete(record: BtwRecord, answer: &str) -> SessionEvent {
        SessionEvent::BtwRecord(BtwRecord { answer: answer.into(), status: "complete".into(), updated_at: 2.0, ..record })
    }

    #[async_trait]
    impl HarnessSession for MockBtw {
        async fn send(&self, _prompt: Prompt) -> Result<()> {
            Ok(())
        }

        async fn interrupt(&self) -> Result<()> {
            Ok(())
        }

        async fn answer(&self, _decision: NodeId, _answer: Answer) -> Result<()> {
            Ok(())
        }

        async fn btw(&self, question: String, _record_id: Option<String>) -> Result<BtwRecord> {
            let running = running_record("r1", question);
            if let Some(tx) = self.state.events_tx.locked().as_ref() {
                let _ = tx.send(SessionEvent::BtwRecord(running.clone()));
                for delta in ["Because ", "done."] {
                    let _ = tx.send(SessionEvent::BtwDelta { record_id: running.id.clone(), delta: delta.into() });
                }
                let _ = tx.send(complete(running.clone(), "Because done."));
            }
            self.state.ask_entered.notify_one();
            self.state.release_ask.notified().await;
            Ok(running)
        }

        async fn btw_history(&self) -> Result<Vec<BtwRecord>> {
            self.state.release_history.notified().await;
            Ok(self.state.history_records.locked().clone())
        }

        fn harness(&self) -> &'static str {
            "omp"
        }

        fn state(&self) -> SessionState {
            SessionState::Idle
        }

        async fn wait_idle(&self) -> Result<()> {
            Ok(())
        }

        async fn shutdown(&self) -> Result<()> {
            Ok(())
        }
    }

    fn mock_app() -> (tempfile::TempDir, Application, Arc<MockBtwState>) {
        let (dir, app) = Application::test_local("test-node");
        let state = Arc::new(MockBtwState::default());
        app.register_adapter(Arc::new(MockBtw { state: state.clone() }), &["always-ask"]);
        (dir, app, state)
    }

    async fn launch(app: &Application, id: &str) -> Result<()> {
        app.start("omp", app.test_config(id)).await.map(drop)
    }

    async fn wait_for(reason: &str, ready: impl Fn() -> bool) {
        crate::tests::delegation::poll(2, 5, reason, || ready().then_some(())).await;
    }

    fn session_root(id: &str, title: &str) -> Draft {
        crate::tests::session_root(id, "omp", "test-node", 1, [(attr::TITLE, title.into())])
    }

    #[test]
    fn journal_projections_borrow_closing_and_saved_state_while_owned_snapshots_stay_frozen() {
        let (_dir, app) = Application::test_local("test-node");
        let library = app.library();
        let writer = library.create("history").unwrap().writer;
        let root = writer.commit(session_root("history", "Original")).unwrap().node;
        let before = app.snapshot("history").unwrap();
        writer.commit(Draft::set(root, attr::TITLE, "Updated")).unwrap();
        let original = writer.with_dom(std::ptr::from_ref);
        let closing = library.defer_close(&writer).unwrap();
        assert!(library.live("history").is_none());
        assert_eq!(read_journal(library, "history", std::ptr::from_ref).unwrap(), original);
        assert_eq!(before.root().unwrap().str_attr(attr::TITLE), Some("Original"));
        assert!(closing.finish(false).unwrap());
        let saved = app.snapshot("history").unwrap();
        assert_eq!(saved.root().unwrap().str_attr(attr::TITLE), Some("Updated"));
        assert_eq!(read_journal(library, "history", std::ptr::from_ref).unwrap(), Arc::as_ptr(&saved));
    }

    #[test]
    fn recents_follow_user_messages_and_turn_endings_across_reloads() {
        use omgui_core_api::ElementKind;

        let (dir, app) = Application::test_local("test-node");
        let chat = |id: &str| {
            let journal = app.library().store().create(id).unwrap();
            let mut dom = Dom::new();
            let mut append = move |draft, at| {
                let patch = dom.commit(draft, at).unwrap();
                journal.append(&patch).unwrap();
                patch.node
            };
            let root = append(session_root(id, id), 1);
            let turn = append(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, "running")], ""), 2);
            (turn, append)
        };
        let (a, mut write_a) = chat("a");
        let (b, mut write_b) = chat("b");
        let prompt = |turn| Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "user")], "Continue");
        let assert_newest = |app: &Application, id: &str, updated| {
            let row = app.list().unwrap().remove(0);
            assert_eq!((row.id.as_str(), row.updated), (id, updated));
        };

        write_b(prompt(b), 10);
        assert_newest(&app, "b", 10);
        write_a(prompt(a), 20);
        assert_newest(&app, "a", 20);
        write_b(prompt(b), 30);
        assert_newest(&app, "b", 30);

        let reply = write_a(Draft::insert(a, ElementKind::Message, [(attr::ROLE, "assistant")], "Working"), 40);
        write_a(Draft::append(reply, "..."), 41);
        let call = write_a(Draft::insert(a, ElementKind::Call, [(attr::TOOL, "read")], ""), 42);
        write_a(Draft::set(call, attr::ENDED, 43_i64), 43);
        let job = write_a(Draft::insert(a, ElementKind::Job, [(attr::KIND, "shell")], ""), 44);
        write_a(Draft::set(job, attr::ENDED, 45_i64), 45);
        assert_newest(&app, "b", 30);

        write_a(Draft::set(a, attr::STATUS, "done"), 50);
        write_a(Draft::set(a, attr::ENDED, 50_i64), 50);
        assert_newest(&app, "a", 50);
        write_b(Draft::set(b, attr::STATUS, "done"), 60);
        write_b(Draft::set(b, attr::ENDED, 60_i64), 60);
        assert_newest(&app, "b", 60);
        drop((write_a, write_b, app));
        let reopened = Application::open_local(dir.path().into(), NodeKey([1; 32]), "test-node".into()).unwrap();
        assert_newest(&reopened, "b", 60);
    }

    #[test]
    fn cached_rows_and_snapshots_follow_external_append_rewrite_and_damage() {
        let (dir, app) = Application::test_local("test-node");
        let store = app.library().store();
        let journal = store.create("history").unwrap();
        let mut dom = Dom::new();
        let root = dom.commit(session_root("history", "Original"), 1).unwrap();
        journal.append(&root).unwrap();
        assert_eq!(app.list().unwrap()[0].title, "Original");

        let rename = dom.commit(Draft::set(root.node, attr::TITLE, "Appended"), 2).unwrap();
        journal.append(&rename).unwrap();
        assert_eq!(app.list().unwrap()[0].title, "Appended");
        assert_eq!(app.snapshot("history").unwrap().seq(), rename.seq);
        journal.close().unwrap();

        let replacement = Store::new(dir.path().join("other"), JournalOptions::default()).unwrap();
        let other = replacement.create("history").unwrap();
        let mut dom = Dom::new();
        dom.apply(&root).unwrap();
        other.append(&root).unwrap();
        other.append(&dom.commit(Draft::set(root.node, attr::TITLE, "Replaced"), 2).unwrap()).unwrap();
        other.close().unwrap();

        let path = store.root().join("history/journal.loaj");
        let len = std::fs::metadata(&path).unwrap().len();
        let mut bytes = std::fs::read(replacement.root().join("history/journal.loaj")).unwrap();
        assert_eq!(bytes.len() as u64, len, "exercise a rewrite with unchanged length and seq");
        let overwrite = |bytes: &[u8], seconds| {
            std::fs::write(&path, bytes).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds))).unwrap();
        };
        overwrite(&bytes, 10);
        let row = app.list().unwrap().remove(0);
        assert_eq!((row.title.as_str(), row.seq), ("Replaced", rename.seq));
        assert_eq!(app.snapshot("history").unwrap().root().unwrap().str_attr(attr::TITLE), Some("Replaced"));

        let payload = bytes.windows(b"Original".len()).position(|chunk| chunk == b"Original").unwrap();
        bytes[payload] ^= 0xff;
        overwrite(&bytes, 20);
        assert!(app.list().unwrap().is_empty(), "a warm catalog must skip a newly unreadable journal");
        assert_eq!(app.snapshot("history").unwrap_err().code, Errc::Corrupt);
    }

    #[tokio::test]
    async fn cached_row_clears_working_when_binding_disappears_without_a_patch() {
        let (_dir, app, _) = mock_app();
        launch(&app, "active").await.unwrap();
        let idle = app.list().unwrap().remove(0);
        assert!(idle.bound && !idle.working);

        let live = app.library().live("active").unwrap();
        let root = live.writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = live.writer.commit(Draft::insert(root, omgui_core_api::ElementKind::Turn, [
            (attr::STATUS, "running"),
        ], "")).unwrap();
        let busy = app.list().unwrap().remove(0);
        assert_eq!((busy.bound, busy.working, busy.seq), (true, true, turn.seq));

        app.unbind_closed("active").await;
        let history = app.list().unwrap().remove(0);
        assert_eq!((history.bound, history.working, history.seq), (false, false, busy.seq));
        app.close("active", false).await.unwrap();
    }

    #[test]
    fn delegated_trees_skip_parent_history_until_a_fork_needs_its_marker() {
        use omgui_core_api::ElementKind;
        use omgui_session_view::session_tree::SessionTreeRowKind;

        for saved in [false, true] {
            let (_dir, app) = Application::test_local("test-node");
            let library = app.library();
            let parent = library.create("parent").unwrap();
            let child = library.create("child").unwrap();
            let root = parent.writer.commit(session_root("parent", "Parent")).unwrap().node;
            let child_root = child.writer.commit(session_root("child", "Child")).unwrap().node;
            child.writer.commit(Draft::set(child_root, attr::PARENT_SESSION, "parent")).unwrap();
            child.writer.commit(Draft::set(child_root, attr::DELEGATED_ACCESS, "read-only")).unwrap();
            let turn = |root| Draft::insert(root, ElementKind::Turn, std::iter::empty::<(&str, &str)>(), "");
            let first = parent.writer.commit(turn(root)).unwrap();
            let prompt = parent.writer.commit(Draft::insert(first.node, ElementKind::Message, [(attr::ROLE, "user")], "Before fork")).unwrap();
            let current = child.writer.commit(turn(child_root)).unwrap();
            if saved {
                library.close("child").unwrap();
                library.close("parent").unwrap();
            }
            let tree = app.session_tree("child", str::to_owned).unwrap();
            assert!(!tree.rows.iter().any(|row| row.kind == SessionTreeRowKind::ForkPoint));
            let current_row = tree.rows.iter().find(|row| row.kind == SessionTreeRowKind::Turn).unwrap();
            assert_eq!((current_row.session_id.as_str(), current_row.seq), ("child", Some(current.seq)));
            {
                let mut catalog = library.session_catalog(false).unwrap();
                assert!(catalog.entry("child").turns.is_some());
                assert!(catalog.entry("parent").turns.is_none());
            }

            library.fork("parent", prompt.seq, "peer").unwrap();
            if saved { library.close("peer").unwrap(); }
            let tree = app.session_tree("child", str::to_owned).unwrap();
            let point = tree.rows.iter().find(|row| row.kind == SessionTreeRowKind::ForkPoint).unwrap();
            assert_eq!((point.seq, point.turn_node_id, point.label.as_str()), (Some(first.seq), Some(first.node.0), "Before fork"));
            let mut catalog = library.session_catalog(false).unwrap();
            assert!(catalog.entry("parent").turns.is_some());
            assert!(catalog.entry("peer").turns.is_none());
        }
    }

    #[test]
    fn cold_tree_keeps_fork_points_and_legacy_delegation_during_external_writes() {
        use omgui_session_view::session_tree::SessionTreeRowKind;
        use omgui_core_api::ElementKind;

        let (_dir, app) = Application::test_local("test-node");
        let library = app.library();
        let parent = library.create("parent").unwrap();
        let root = parent.writer.commit(session_root("parent", "Parent")).unwrap();
        let turn = parent.writer.commit(Draft::insert(root.node, ElementKind::Turn, std::iter::empty::<(&str, &str)>(), "")).unwrap();
        let prompt = parent.writer.commit(Draft::insert(turn.node, ElementKind::Message, [(attr::ROLE, "user")], "Before the fork")).unwrap();
        library.fork("parent", prompt.seq, "fork").unwrap();
        library.close("fork").unwrap();
        library.close("parent").unwrap();

        let delegated = library.create("delegated").unwrap();
        let delegated_root = delegated.writer.commit(session_root("delegated", "Legacy agent")).unwrap().node;
        delegated.writer.commit(Draft::set(delegated_root, attr::PARENT_SESSION, "parent")).unwrap();
        delegated.writer.commit(Draft::set(delegated_root, attr::DELEGATED_ACCESS, "read-only")).unwrap();
        delegated.writer.with_dom(|dom| delegated.journal.write_snapshot(dom)).unwrap();
        library.close("delegated").unwrap();

        let external = library.store().open("parent").unwrap();
        let snap = app.session_tree("fork", str::to_owned).unwrap();
        let point = snap.rows.iter().find(|row| row.kind == SessionTreeRowKind::ForkPoint).unwrap();
        assert_eq!((point.seq, point.turn_node_id, point.label.as_str()), (Some(turn.seq), Some(turn.node.0), "Before the fork"));
        assert!(snap.rows.iter().any(|row| row.session_id == "delegated" && row.delegated && row.depth == 1));
        let sessions = app.list().unwrap();
        assert!(sessions.iter().any(|row| row.id == "delegated" && row.delegated));
        assert!(sessions.iter().any(|row| row.id == "fork" && !row.delegated));

        let delegated = library.store().open("delegated").unwrap();
        let mut dom = delegated.load().unwrap();
        delegated.append(&dom.commit(Draft::clear(delegated_root, attr::PARENT_SESSION), 3).unwrap()).unwrap();
        let changed = app.session_tree("fork", str::to_owned).unwrap();
        assert!(!changed.rows.iter().any(|row| row.session_id == "delegated"));
        external.close().unwrap();
    }

    #[tokio::test]
    async fn completion_before_ask_continuation_keeps_event_stream_answer() {
        let (_dir, app, state) = mock_app();
        state.release_history.notify_one();
        launch(&app, "s1").await.unwrap();

        let ask_app = app.clone();
        let ask = tokio::spawn(async move { ask_app.btw_ask("s1", "why?".into(), None).await });
        state.ask_entered.notified().await;

        wait_for("event stream completion should land before btw_ask continues", || {
            app.btw_snapshot("s1").unwrap().records.first()
                .is_some_and(|r| r.status == "complete" && r.answer == "Because done.")
        }).await;

        state.release_ask.notify_one();
        let returned = ask.await.unwrap().unwrap();
        assert_eq!(returned.status, "complete");
        assert_eq!(returned.answer, "Because done.");

        let final_snap = app.btw_snapshot("s1").unwrap();
        assert!(!final_snap.running);
        assert_eq!(final_snap.records, [returned]);
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn btw_observer_drains_events_while_history_runs_and_merges() {
        let (_dir, app, state) = mock_app();
        let live = running_record("r-live", "live".into());
        *state.history_records.locked() = vec![
            live.clone(),
            BtwRecord {
                id: "r-old".into(), question: "old".into(), answer: "old answer".into(),
                status: "complete".into(), updated_at: 0.5, ..Default::default()
            },
        ];
        launch(&app, "s1").await.unwrap();
        state.events_tx.locked().as_ref().unwrap().send(complete(live, "streamed answer")).unwrap();
        let snapshot = || app.btw_snapshot("s1").unwrap();
        wait_for("events should drain while btw_history is still pending", || {
            snapshot().records.first().is_some_and(|r| r.id == "r-live" && r.answer == "streamed answer")
        }).await;
        state.release_history.notify_one();
        wait_for("history records should merge once btw_history completes", || {
            snapshot().records.iter().any(|r| r.id == "r-old")
        }).await;

        let snap = snapshot();
        let live = snap.records.iter().find(|r| r.id == "r-live").unwrap();
        assert_eq!(live.status, "complete");
        assert_eq!(live.answer, "streamed answer");
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn closed_stream_interrupts_both_live_and_late_history_turns() {
        let state = Arc::new(MockBtwState::default());
        let live = BtwRecord { id: "live".into(), status: "running".into(), ..Default::default() };
        let follow_up = omgui_harness_api::BtwTurn { status: "running".into(), ..Default::default() };
        *state.history_records.locked() = vec![
            BtwRecord { updated_at: 2.0, ..live.clone() },
            BtwRecord { id: "late".into(), status: "complete".into(), follow_ups: vec![follow_up], ..Default::default() },
        ];
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let records = Arc::default();
        let observer = spawn_btw_observer(Arc::new(MockBtw { state: state.clone() }), Arc::clone(&records), rx);
        tx.send(SessionEvent::BtwRecord(live)).unwrap();
        drop(tx);
        wait_for("live turn interrupted before history arrives", || {
            records.locked().first().is_some_and(|r| r.status == "interrupted")
        }).await;
        state.release_history.notify_one();
        wait_for("observer finished after history", || observer.is_finished()).await;
        let records = records.locked();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].status, "complete");
        assert_eq!(records[0].follow_ups[0].status, "interrupted");
        assert_eq!(records[1].status, "interrupted");
    }

    #[tokio::test]
    async fn failed_and_cancelled_launches_clear_starting_btw() {
        let (_dir, app, state) = mock_app();
        let assert_closed = |action: &str| assert!(state.events_tx.locked().as_ref().unwrap().is_closed(),
            "{action} launch must drop staged starting_btw receiver");
        *state.start.locked() = Some(Box::pin(std::future::ready(fail(Errc::Unsupported, "launch failed"))));
        let err = launch(&app, "s-fail").await.unwrap_err();
        assert_eq!(err.code, Errc::Unsupported);
        assert_closed("failed");

        *state.start.locked() = Some(Box::pin(std::future::pending()));
        *state.events_tx.locked() = None;
        let cancel_app = app.clone();
        let handle = tokio::spawn(async move { launch(&cancel_app, "s-cancel").await });
        wait_for("start staged btw channel", || state.events_tx.locked().is_some()).await;
        handle.abort();
        let _ = handle.await;
        assert_closed("cancelled");
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn an_open_child_is_live_during_its_turn_and_idle_after_it() {
        use omgui_core_api::ElementKind;
        use omgui_session_view::session_activity::AgentPresence;

        let (_dir, app, _state) = mock_app();
        for id in ["parent", "child"] { launch(&app, id).await.unwrap(); }
        let [parent, child] = ["parent", "child"].map(|id| app.library().live(id).unwrap().writer);
        let root = |writer: &omgui_bus::SessionWriter| writer.with_dom(|dom| dom.root().unwrap().id);
        parent.commit(Draft::insert(root(&parent), ElementKind::Job, [
            (attr::KIND, "subagent"), (attr::ID, "child"), (attr::SESSION, "child"),
            (attr::DELEGATED_ACCESS, "ask"), (attr::STATUS, "done"),
        ], "")).unwrap();
        let agents = || app.session_activity("parent").unwrap().agents.iter()
            .map(|agent| (agent.presence, agent.can_detach)).collect::<Vec<_>>();
        assert_eq!(agents(), [(AgentPresence::Idle, false)]);
        for (name, value) in [(attr::PARENT_SESSION, "parent"), (attr::DELEGATED_ACCESS, "ask")] {
            child.commit(Draft::set(root(&child), name, value)).unwrap();
        }
        assert_eq!(agents(), [(AgentPresence::Idle, true)]);
        let turn = child.commit(Draft::insert(root(&child), ElementKind::Turn, [(attr::STATUS, "running")], "")).unwrap().node;
        assert_eq!(agents(), [(AgentPresence::Live, true)]);
        child.commit(Draft::set(turn, attr::STATUS, "done")).unwrap();
        assert_eq!(agents(), [(AgentPresence::Idle, true)]);
        app.shutdown().await.unwrap();
    }
}
