mod catalog;
pub use catalog::{Catalog, SessionRow};

use omgui_core::DomEdit;
use super::no_session;
use omgui_bus::{Authorize, Journal, JournalFingerprint, Listing, SessionId, SessionWriter, StagedJournal, Store, WriterConfig};
use omgui_bus_api::NodeKey;
use omgui_session_view::activity_timeline::{self, Change, TimelineUpdate};
use omgui_session_view::session::is_summary_neutral_progress;
use omgui_harness_runtime::{Adapter, LaunchRewindFork, SessionConfig, VerifiedRewindCheckpoint};
use omgui_core_api::{Dom, Draft, ElementKind, Op, Patch, PatchSink, attr};
use omgui_core_api::NodeId;
use omgui_util_api::time::now_ms;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Context, Errc, Error, Result, fail};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};

const SNAPSHOT_CACHE_SIZE: usize = 8;
const MAX_ACTIVITY_DELTA: u64 = 512;
type CachedSnapshot = (String, JournalFingerprint, Arc<Dom>);

enum JournalSource {
    Live(Arc<SessionWriter>),
    Saved(Arc<Dom>),
}

pub fn with_session_dom<T>(library: &Library, id: &str, read: impl FnOnce(&Dom) -> T) -> Result<T> {
    Ok(match library.source(id)? {
        JournalSource::Live(writer) => writer.with_dom(read),
        JournalSource::Saved(dom) => read(&dom),
    })
}

#[derive(Clone)]
pub struct Live {
    pub writer: Arc<SessionWriter>,
    pub journal: Arc<Journal>,
    pub reviews: crate::plan::ReviewOrder,
    pub(crate) rewind: Arc<Mutex<()>>,
}

impl Live {
    pub fn restore_fork_lineage(&self, adapter: &dyn Adapter) -> Result<Dom> {
        let _guard = self.rewind.locked();
        let dom = self.writer.with_dom(Dom::clone);
        let prefix = || self.journal.parent().map(|parent| self.journal.load_at(parent.forked_at)).transpose();
        let drafts = adapter.restore_fork_lineage(&dom, &prefix)?;
        if !drafts.is_empty() {
            self.writer.commit_batch_if_revision(dom.seq(), drafts)?;
        } else if dom.root().is_none_or(|root| root.attr(attr::PARENT_SESSION).is_none()) {
            return Ok(dom);
        }
        self.journal.sync()?;
        Ok(self.writer.with_dom(Dom::clone))
    }
}

pub struct Library {
    store: Store,
    local: NodeKey,
    authorize: Arc<dyn Authorize>,
    live: Mutex<BTreeMap<SessionId, Entry>>,
    cache: Mutex<VecDeque<CachedSnapshot>>,
    catalog: Mutex<Catalog>,
}

struct Entry {
    live: Live,
    drivers: Vec<NodeKey>,
    closing: bool,
}

pub struct Creating {
    staged: StagedJournal,
    pub writer: Arc<SessionWriter>,
    pub reviews: crate::plan::ReviewOrder,
}

impl Creating {
    pub fn sync(&self) -> Result<()> { self.staged.journal().sync() }
}

pub struct Closing {
    library: Arc<Library>,
    writer: Arc<SessionWriter>,
}

impl Closing {
    pub fn writer(&self) -> &SessionWriter { &self.writer }

    fn reserved<'a>(&self, entries: &'a mut BTreeMap<SessionId, Entry>) -> Option<&'a mut Entry> {
        entries.get_mut(self.writer.session().as_str())
            .filter(|entry| entry.closing && Arc::ptr_eq(&entry.live.writer, &self.writer))
    }

    pub fn finish(&self, delete: bool) -> Result<bool> {
        let mut entries = self.library.live.locked();
        if self.reserved(&mut entries).is_none() { return Ok(false) }
        self.library.finish_close(&mut entries, self.writer.session().as_str(), delete)
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        if let Some(entry) = self.reserved(&mut self.library.live.locked()) {
            entry.closing = false;
        }
    }
}

fn no_turn() -> Error {
    omgui_util_api::error::err(Errc::NotFound, "no such turn in the session")
}

impl Library {
    pub fn new(store: Store, local: NodeKey, authorize: Arc<dyn Authorize>) -> Self {
        Self { store, local, authorize, live: Mutex::default(), cache: Mutex::default(), catalog: Mutex::default() }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn create(&self, id: &str) -> Result<Live> {
        let journal = self.store.create(id)?;
        self.attach(id, journal, Dom::new())
    }

    pub fn stage(&self, id: &str) -> Result<Creating> {
        let staged = self.store.stage(id)?;
        let writer = Arc::new(self.writer(id.into(), Arc::clone(staged.journal()), Dom::new()));
        Ok(Creating { staged, reviews: crate::plan::ReviewOrder::track(&writer), writer })
    }

    pub fn publish(&self, Creating { staged, writer, reviews }: Creating) -> Result<Arc<SessionWriter>> {
        self.register(writer.session().clone(), |_| {
            let journal = staged.publish()?;
            Ok(Live { writer, journal, reviews, rewind: Arc::default() })
        }).map(|live| live.writer)
    }

    fn register(&self, id: SessionId, start: impl FnOnce(SessionId) -> Result<Live>) -> Result<Live> {
        let mut entries = self.live.locked();
        let std::collections::btree_map::Entry::Vacant(slot) = entries.entry(id.clone()) else {
            return fail(Errc::AlreadyExists, format!("session {id} is already open"));
        };
        let live = start(id)?;
        Ok(slot.insert(Entry { live, closing: false, drivers: Vec::new() }).live.clone())
    }

    pub fn open(&self, id: &str) -> Result<Live> {
        if let Some(entry) = self.live.locked().get(id) {
            if entry.closing { return fail(Errc::Busy, format!("session {id} is still closing")) }
            return Ok(entry.live.clone());
        }
        let journal = self.store.open(id)?;
        let dom = journal.load()?;
        self.attach(id, journal, dom)
    }

    pub fn fork(&self, source_id: &str, seq: u64, new_id: &str) -> Result<Live> {
        self.fork_with(source_id, seq, new_id, |_| Ok(Vec::new()))
    }

    pub(crate) fn fork_with(&self, source_id: &str, seq: u64, new_id: &str, initialize: impl FnOnce(&Dom) -> Result<Vec<Draft>>) -> Result<Live> {
        let (journal, dom, ()) = self.journal(source_id)?.fork_initialized_owned(seq, new_id, |dom| {
            let mut drafts = initialize(dom)?;
            drafts.extend(crate::rewind::detach_for_fork(dom));
            Ok((drafts, ()))
        })?;
        self.attach(new_id, journal, dom)
    }

    pub fn fork_rewind(&self, source_id: &str, seq: u64, config: &SessionConfig,
        checkpoint: &VerifiedRewindCheckpoint, draft: impl Into<crate::rewind::RewindDraft>) -> Result<(Live, Dom, LaunchRewindFork)>
    {
        let id = &config.session_id;
        let (journal, dom, launch) = self.journal(source_id)?.fork_initialized_owned(seq, id, |dom| {
            let (mut drafts, launch) = checkpoint.prepare(config, dom)?.into_parts();
            drafts.insert(0, crate::rewind::fork_draft(dom, draft.into())?);
            Ok((drafts, launch))
        })?;
        let live = self.attach(id, journal, dom.clone())?;
        Ok((live, dom, launch))
    }

    fn attach(&self, id: &str, journal: Journal, dom: Dom) -> Result<Live> {
        self.register(id.into(), |id| {
            let journal = Arc::new(journal);
            let writer = Arc::new(self.writer(id, Arc::clone(&journal), dom));
            let reviews = crate::plan::ReviewOrder::track(&writer);
            Ok(Live { writer, journal, reviews, rewind: Arc::default() })
        })
    }

    fn writer(&self, session: SessionId, journal: Arc<Journal>, dom: Dom) -> SessionWriter {
        SessionWriter::new(WriterConfig {
            session,
            owner: self.local,
            local: self.local,
            dom,
            persist: Box::new(journal),
            authorize: Arc::clone(&self.authorize),
        }).with_projection_filter(|patch| is_summary_neutral_progress(patch)
            || matches!(&patch.op, Op::Set { name, .. } if name == attr::TITLE))
    }

    pub fn edit(&self, id: &str, edit: impl FnOnce(&SessionWriter) -> Result<()>) -> Result<()> {
        if let Some(live) = self.live(id) {
            return edit(&live.writer);
        }
        let journal = match self.store.open(id) {
            Ok(journal) => Arc::new(journal),
            Err(error) if error.code == Errc::Locked => {
                return edit(&self.live(id).ok_or(error)?.writer);
            }
            Err(error) => return Err(error),
        };
        let writer = self.writer(id.into(), Arc::clone(&journal), journal.load()?);
        edit(&writer)?;
        journal.close()
    }

    pub fn live(&self, id: &str) -> Option<Live> {
        self.live.locked().get(id).filter(|entry| !entry.closing).map(|entry| entry.live.clone())
    }

    pub fn peer_writer(&self, id: &str, peer: NodeKey, origin: &std::sync::Weak<SessionWriter>) -> Result<Arc<SessionWriter>> {
        let mut live = self.live.locked();
        let entry = live.get_mut(id).filter(|e| !e.closing && Arc::as_ptr(&e.live.writer) == origin.as_ptr())
            .ok_or_else(|| omgui_util_api::error::err(Errc::Conflict, "the peer's target journal was replaced or closed"))?;
        if !entry.drivers.contains(&peer) { entry.drivers.push(peer); }
        Ok(entry.live.writer.clone())
    }

    pub fn peer_drivers(&self, id: &str) -> Vec<NodeKey> {
        self.live.locked().get(id).map(|entry| entry.drivers.clone()).unwrap_or_default()
    }

    pub fn live_for_read(&self, id: &str) -> Option<Live> {
        self.live.locked().get(id).map(|entry| entry.live.clone())
    }

    pub fn activity_timeline(&self, id: &str, after: Option<u64>) -> Result<TimelineUpdate> {
        let read_live = |live: Live| live.writer.with_dom(|dom| -> Result<_> {
            let current = dom.seq();
            if after == Some(current) { return Ok(activity_timeline::delta(dom, [])); }
            if let Some(after) = after && after < current && current - after <= MAX_ACTIVITY_DELTA {
                let count = current - after;
                let changes = live.journal.patches(after + 1)?
                    .take(count as usize)
                    .map(|patch| patch.map(|patch| Change::from_patch(&patch)))
                    .collect::<Result<Vec<_>>>()?;
                if changes.len() as u64 == count { return Ok(activity_timeline::delta(dom, changes)); }
            }
            Ok(activity_timeline::snapshot(dom))
        });
        if let Some(live) = self.live_for_read(id) {
            match read_live(live) {
                Err(error) if error.code == Errc::Closed => {}
                result => return result,
            }
        }
        match self.load_saved(id) {
            Ok(dom) if after == Some(dom.seq()) => Ok(activity_timeline::delta(&dom, [])),
            Ok(dom) => Ok(activity_timeline::snapshot(&dom)),
            Err(error) => self.live_for_read(id).map_or(Err(error), read_live),
        }
    }

    pub fn defer_close(self: &Arc<Self>, writer: &Arc<SessionWriter>) -> Result<Closing> {
        let id = writer.session();
        let mut entries = self.live.locked();
        let entry = entries.get_mut(id.as_str()).filter(|entry| Arc::ptr_eq(&entry.live.writer, writer))
            .ok_or_else(|| omgui_util_api::error::err(Errc::Conflict, format!("session {id} no longer owns this writer")))?;
        if entry.closing { return fail(Errc::Busy, format!("session {id} is still closing")) }
        entry.closing = true;
        Ok(Closing { library: Arc::clone(self), writer: Arc::clone(writer) })
    }

    pub fn close(&self, id: &str) -> Result<bool> {
        let mut entries = self.live.locked();
        if entries.get(id).is_some_and(|entry| entry.closing) { return Ok(false) }
        self.finish_close(&mut entries, id, false)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let mut entries = self.live.locked();
        if entries.get(id).is_some_and(|entry| entry.closing) {
            return fail(Errc::Busy, format!("session {id} is still closing"));
        }
        self.finish_close(&mut entries, id, true).map(drop)
    }

    fn finish_close(&self, entries: &mut BTreeMap<SessionId, Entry>, id: &str, delete: bool) -> Result<bool> {
        let entry = entries.remove(id);
        if let Some(entry) = &entry {
            entry.live.writer.close();
            entry.live.journal.close()?;
        }
        if delete {
            self.cache.locked().retain(|(cached, _, _)| cached != id);
            self.store.delete(id)?;
        }
        Ok(entry.is_some())
    }

    fn source(&self, id: &str) -> Result<JournalSource> {
        let live = || self.live.locked().get(id).map(|entry| JournalSource::Live(Arc::clone(&entry.live.writer)));
        if let Some(source) = live() { return Ok(source); }
        self.load_saved(id).map(JournalSource::Saved).or_else(|error| live().ok_or(error))
    }

    pub fn load(&self, id: &str) -> Result<Arc<Dom>> {
        Ok(match self.source(id)? {
            JournalSource::Live(writer) => Arc::new(writer.with_dom(Dom::clone)),
            JournalSource::Saved(dom) => dom,
        })
    }

    fn load_saved(&self, id: &str) -> Result<Arc<Dom>> {
        let fingerprint = self.store.fingerprint(id)?;
        if let Some(dom) = self.cached(id, fingerprint) { return Ok(dom); }
        Ok(self.cache_saved(id, fingerprint, self.store.read(id)?))
    }

    fn cached(&self, id: &str, fingerprint: JournalFingerprint) -> Option<Arc<Dom>> {
        let mut cache = self.cache.locked();
        let index = cache.iter().position(|(cached, at, _)| cached == id && *at == fingerprint)?;
        let entry = cache.remove(index)?;
        let dom = Arc::clone(&entry.2);
        cache.push_front(entry);
        Some(dom)
    }

    fn cache_saved(&self, id: &str, fingerprint: JournalFingerprint, dom: Dom) -> Arc<Dom> {
        let dom = Arc::new(dom);
        let mut cache = self.cache.locked();
        cache.retain(|(cached, _, _)| cached != id);
        cache.push_front((id.to_owned(), fingerprint, Arc::clone(&dom)));
        cache.truncate(SNAPSHOT_CACHE_SIZE);
        dom
    }

    pub fn commit(&self, id: &str, draft: Draft) -> Result<Patch> {
        if let Some(live) = self.live(id) { return live.writer.commit(draft); }
        let journal = self.store.open(id)?;
        let mut dom = journal.load()?;
        let patch = dom.commit(draft, now_ms())?;
        journal.append_applied(&patch, &dom)?;
        journal.sync()?;
        Ok(patch)
    }

    pub fn ids(&self) -> Result<Vec<String>> {
        let mut ids: Vec<_> = self.live.locked().keys().map(|id| id.as_str().to_owned()).collect();
        let live = ids.len();
        for listing in self.store.list()? {
            match listing {
                Listing::Session(info) => {
                    if ids.last() != Some(&info.id) && ids[..live].binary_search(&info.id).is_err() { ids.push(info.id); }
                }
                Listing::Unreadable { id, error } => tracing::warn!(session = %id, %error, "skipping an unreadable session journal"),
            }
        }
        Ok(ids)
    }

    fn journal(&self, id: &str) -> Result<Arc<Journal>> {
        if let Some(entry) = self.live.locked().get(id) {
            return Ok(Arc::clone(&entry.live.journal));
        }
        Ok(Arc::new(self.store.open(id)?))
    }

    fn each_patch(&self, id: &str, mut f: impl FnMut(&omgui_core_api::Patch)) -> Result<()> {
        let journal = self.live.locked().get(id).map(|entry| Arc::clone(&entry.live.journal));
        let Some(journal) = journal else { return self.store.visit_patches(id, f); };
        for patch in journal.patches(1)? { f(&patch?); }
        Ok(())
    }

    pub fn turn_seqs(&self, id: &str) -> Result<Vec<(NodeId, u64)>> {
        let dom = self.load(id)?;
        self.turn_seqs_for(id, &dom)
    }

    pub fn turn_seqs_for(&self, id: &str, dom: &Dom) -> Result<Vec<(NodeId, u64)>> {
        let Some(root) = dom.root().map(|r| r.id) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        self.each_patch(id, |patch| {
            if let Op::Insert { parent, kind: ElementKind::Turn, .. } = &patch.op
                && *parent == root
                && dom.contains(patch.node)
            {
                out.push((patch.node, patch.seq));
            }
        })?;
        Ok(out)
    }

    pub fn before_turn(&self, id: &str, node: NodeId) -> Result<Dom> {
        let dom = self.load(id)?;
        let turn = dom.get(node).into_iter().chain(dom.ancestors(node))
            .find(|n| n.kind == ElementKind::Turn).ok_or_else(no_turn)?.id;
        let mut seq = None;
        self.each_patch(id, |patch| {
            if seq.is_none() && patch.node == turn && matches!(patch.op, Op::Insert { .. }) {
                seq = Some(patch.seq);
            }
        })?;
        let seq = seq.ok_or_else(no_turn)?;
        self.journal(id)?.load_at(seq - 1)
    }

    pub fn through_turn(&self, id: &str, turn: NodeId) -> Result<Dom> {
        let turns = self.turn_seqs(id)?;
        let at = turns.iter().position(|(node, _)| *node == turn).ok_or_else(no_turn)?;
        match turns.get(at + 1) {
            Some((_, next)) => self.journal(id)?.load_at(next - 1),
            None => self.load(id).map(Arc::unwrap_or_clone),
        }
    }

    pub fn import(&self, adapter: &dyn Adapter, native: &Path, id: &str, node: &str) -> Result<Live> {
        let live = self.create(id)?;
        let writer = &live.writer;
        let imported = adapter.import(native, writer.as_ref()).and_then(|()| {
            let edits = writer.with_dom(|dom| {
                let root = dom.root()?;
                let foreign = root.str_attr(attr::ID).filter(|name| *name != id);
                Some([
                    foreign.filter(|_| root.attr(attr::NATIVE_ID).is_none()).map(|name| Draft::set(root.id, attr::NATIVE_ID, name)),
                    foreign.map(|_| Draft::set(root.id, attr::ID, id)),
                    (root.str_attr(attr::NODE) != Some(node)).then(|| Draft::set(root.id, attr::NODE, node)),
                ])
            }).ok_or_else(no_session)?;
            for edit in edits.into_iter().flatten() { writer.commit(edit)?; }
            live.journal.sync()
        });
        imported.inspect_err(|_| { let _ = self.delete(id); })?;
        Ok(live)
    }

    pub fn export(&self, adapter: &dyn Adapter, id: &str, out: &Path) -> Result<()> {
        adapter.export(&*self.load(id)?, out)
    }

    pub fn export_xml(&self, id: &str, out: &Path) -> Result<()> {
        std::fs::write(out, omgui_core::xml::to_string(&*self.load(id)?)).with_context(|| out.display().to_string())
    }
}

impl omgui_bus_api::sharing::SharedSessions<Store, SessionWriter> for Library {
    fn store(&self) -> &Store { self.store() }
    fn live_writer(&self, id: &str) -> Option<Arc<SessionWriter>> { self.live(id).map(|live| live.writer) }
    fn open_writer(&self, id: &str) -> Option<Arc<SessionWriter>> { self.open(id).ok().map(|live| live.writer) }
    fn load(&self, id: &str) -> Option<Arc<Dom>> { self.load(id).ok() }
}

use omgui_core_api::projects::{ProjectMember, ProjectSessions};

impl ProjectSessions for Library {
    fn load(&self, id: &str) -> Result<Arc<Dom>> { self.load(id) }
    fn commit(&self, id: &str, draft: Draft) -> Result<Patch> { self.commit(id, draft) }
    fn native_sessions(&self, harness: &str) -> Result<std::collections::HashMap<String, String>> { self.native_sessions(harness) }
    fn project_members(&self, project: Option<&str>) -> Result<Vec<Arc<ProjectMember>>> { self.project_members(project) }
    fn visit_project(&self, project: &str, visit: &mut dyn FnMut(&Arc<ProjectMember>, &Dom)) -> Result<()> {
        self.visit_project(project, visit)
    }
}
