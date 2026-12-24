use omgui_core::{DomEdit, apply_after};
use crate::SessionId;
use omgui_bus_api::NodeKey;
use omgui_core_api::{Dom, Draft, Op, Patch, PatchSink, TextUpdate};
use omgui_core_api::NodeId;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Context, Errc, Result, fail};
use omgui_util_api::time::now_ms;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::watch;

type ApplyChanges<T, C, E> = fn(&mut T, &mut C, &Dom, &[Patch], &mut [(u64, E)]);

pub trait Persist: Send {
    fn append(&mut self, patch: &Patch) -> Result<()>;
    fn append_batch(&mut self, _patches: &[Patch]) -> Result<()> {
        fail(Errc::Unsupported, "this session log does not support atomic batches")
    }
    fn applied(&mut self, _dom: &Dom) {}
}

pub trait Authorize: Send + Sync {
    fn authorize(&self, session: &SessionId, requester: &NodeKey, draft: &Draft, dom: &Dom) -> Result<()>;
}

pub struct LocalOnly(pub &'static str);

impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, self.0)
    }
}

pub struct WriterConfig {
    pub session: SessionId,
    pub owner: NodeKey,
    pub local: NodeKey,
    pub dom: Dom,
    pub persist: Box<dyn Persist>,
    pub authorize: Arc<dyn Authorize>,
}

pub struct SessionWriter {
    inner: Mutex<Inner>,
    session: SessionId,
    is_writer: bool,
    authorize: Arc<dyn Authorize>,
}

enum Observation<'a> {
    Prune,
    Single(&'a Dom, &'a Patch),
    Stage(&'a Dom, &'a Patch),
    Finish(&'a Dom, &'a [Patch]),
}

type Observer = Box<dyn FnMut(Observation<'_>) -> bool + Send>;

type Publisher<T> = watch::Sender<Mutex<Option<T>>>;
pub struct Changes<T> { rx: watch::Receiver<Mutex<Option<T>>> }

fn channel<T>(initial: T) -> (Publisher<T>, Changes<T>) {
    let (tx, rx) = watch::channel(Mutex::new(Some(initial)));
    (tx, Changes { rx })
}

fn pending<T>(state: &mut Mutex<Option<T>>) -> Option<&mut T> {
    state.get_mut().unwrap_or_else(PoisonError::into_inner).as_mut()
}

impl<T> Drop for Changes<T> {
    fn drop(&mut self) {
        let pending = self.rx.borrow().locked().take();
        drop(pending);
    }
}

impl<T: Default> Changes<T> {
    pub async fn recv(&mut self) -> Option<T> {
        self.rx.changed().await.ok()?;
        self.rx.borrow_and_update().locked().as_mut().map(std::mem::take)
    }
}

enum Publication {
    Local(Patch),
    Shared(Arc<Patch>),
}

struct Inner {
    subs: Vec<(Policy, Publisher<VecDeque<Event>>)>,
    observers: Vec<Observer>,
    dom: Dom,
    projection_revision: u64,
    projection_neutral: Option<fn(&Patch) -> bool>,
    persist: Box<dyn Persist>,
    closed: bool,
}

impl SessionWriter {
    pub fn new(config: WriterConfig) -> Self {
        let WriterConfig { session, owner, local, dom, persist, authorize } = config;
        let projection_revision = dom.seq();
        let inner = Inner { dom, projection_revision, projection_neutral: None, persist, subs: Vec::new(), observers: Vec::new(), closed: false };
        Self { session, is_writer: owner == local, authorize, inner: Mutex::new(inner) }
    }

    pub fn with_projection_filter(mut self, is_neutral: fn(&Patch) -> bool) -> Self {
        self.inner.get_mut().unwrap_or_else(PoisonError::into_inner).projection_neutral = Some(is_neutral);
        self
    }

    pub fn session(&self) -> &SessionId { &self.session }
    pub fn is_writer(&self) -> bool { self.is_writer }
    pub fn seq(&self) -> u64 { self.with_dom(Dom::seq) }
    pub fn with_dom<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { read(&self.inner.locked().dom) }

    pub fn with_dom_and_projection_revision<R>(&self, read: impl FnOnce(&Dom, u64) -> R) -> R {
        let inner = self.inner.locked();
        read(&inner.dom, inner.projection_revision)
    }

    pub fn into_dom(self) -> Dom { self.inner.into_inner().unwrap_or_else(PoisonError::into_inner).dom }

    pub fn subscribe(&self, policy: Policy) -> (Dom, Subscription) {
        let mut inner = self.inner.locked();
        let capacity = policy.capacity.max(1);
        let (tx, rx) = channel(VecDeque::with_capacity(capacity.min(1024) + 1));
        if !inner.closed {
            inner.subs.retain(|(_, sender)| !sender.is_closed());
            inner.subs.push((Policy { capacity, ..policy }, tx));
        }
        (inner.dom.clone(), Subscription(rx))
    }

    pub fn watch<S, C: Send + 'static, T: Default + Send + 'static, E: Send + 'static>(&self, seed: impl FnOnce(&Dom) -> (S, C),
        project: fn(&Dom, &Patch) -> Option<E>, apply: ApplyChanges<T, C, E>) -> (S, Changes<T>)
    {
        let mut inner = self.inner.locked();
        let (initial, mut cursor) = seed(&inner.dom);
        let (tx, rx) = channel(T::default());
        let sender = tx.clone();
        inner.observe(project, move || !tx.is_closed(), move |dom, patches, events| {
            sender.send_modify(|state| {
                if let Some(batch) = pending(state) {
                    apply(batch, &mut cursor, dom, patches, events);
                }
            });
        });
        (initial, rx)
    }

    pub fn track<E: Send + 'static>(&self, project: fn(&Dom, &Patch) -> Option<E>,
        apply: impl FnMut(&Dom, &[Patch], &mut [(u64, E)]) + Send + 'static)
    {
        self.inner.locked().observe(project, || true, apply);
    }

    pub fn request(&self, requester: &NodeKey, expected_seq: Option<u64>, draft: Draft, ts: i64) -> Result<Patch> {
        let mut inner = self.writable(expected_seq)?;
        self.authorize.authorize(&self.session, requester, &draft, &inner.dom)?;
        inner.commit(draft, ts)
    }

    pub fn commit_if_revision(&self, revision: u64, draft: Draft) -> Result<Patch> {
        self.writable(Some(revision))?.commit(draft, now_ms())
    }

    pub fn commit_batch_if_revision(&self, revision: u64, drafts: impl IntoIterator<Item = Draft>) -> Result<()> {
        let mut inner = self.writable(Some(revision))?;
        let Inner { observers, dom, persist, .. } = &mut *inner;
        let mut staged = None;
        let result = drafts.into_iter().map(|draft| {
            let next = staged.get_or_insert_with(|| dom.clone());
            let patch = next.commit(draft, now_ms())?;
            observers.retain_mut(|observe| observe(Observation::Stage(next, &patch)));
            Ok(patch)
        }).collect::<Result<Vec<_>>>().and_then(|patches| {
            if let Some(next) = staged {
                persist.append_batch(&patches).context("journal batch write")?;
                persist.applied(&next);
                *dom = next;
            }
            Ok(patches)
        });
        observers.retain_mut(|observe| observe(Observation::Finish(dom, result.as_deref().unwrap_or_default())));
        for patch in result? { inner.publish(patch); }
        Ok(())
    }

    pub fn replicate(&self, patch: Patch) -> Result<()> {
        if self.is_writer() { return fail(Errc::PermissionDenied, "this node owns the session"); }
        let mut inner = self.inner.locked();
        if inner.closed { return fail(Errc::Closed, "the session is closed"); }
        inner.write(patch).map(drop)
    }

    pub fn close(&self) {
        let mut inner = self.inner.locked();
        inner.closed = true;
        inner.subs.clear();
        inner.observers.clear();
    }

    fn writable(&self, expected: Option<u64>) -> Result<std::sync::MutexGuard<'_, Inner>> {
        let inner = self.inner.locked();
        if inner.closed { return fail(Errc::Closed, "the session is closed"); }
        if !self.is_writer() { return fail(Errc::PermissionDenied, "only the owner node writes this session"); }
        let actual = inner.dom.seq();
        if let Some(expected) = expected.filter(|e| *e != actual) {
            return fail(Errc::Conflict, format!("stale session revision: expected {expected}, actual {actual}"));
        }
        Ok(inner)
    }
}

impl Inner {
    fn observe<E: Send + 'static>(&mut self, project: fn(&Dom, &Patch) -> Option<E>,
        active: impl Fn() -> bool + Send + 'static, mut apply: impl FnMut(&Dom, &[Patch], &mut [(u64, E)]) + Send + 'static)
    {
        if self.closed { return; }
        self.observers.retain_mut(|observe| observe(Observation::Prune));
        let mut staged = Vec::new();
        let event = move |dom: &Dom, patch: &Patch| project(dom, patch).map(|e| (patch.seq, e));
        self.observers.push(Box::new(move |observation| {
            if !active() { return false; }
            match observation {
                Observation::Prune => {}
                Observation::Single(dom, patch) => {
                    apply(dom, std::slice::from_ref(patch), event(dom, patch).as_mut_slice());
                }
                Observation::Stage(dom, patch) => staged.extend(event(dom, patch)),
                Observation::Finish(_, []) => staged = Vec::new(),
                Observation::Finish(dom, patches) => apply(dom, patches, &mut std::mem::take(&mut staged)),
            }
            true
        }));
    }

    fn commit(&mut self, draft: Draft, ts: i64) -> Result<Patch> {
        Ok(match self.write(self.dom.prepare(draft, ts))? {
            Publication::Local(patch) => patch,
            Publication::Shared(patch) => Arc::unwrap_or_clone(patch),
        })
    }

    fn write(&mut self, patch: Patch) -> Result<Publication> {
        apply_after(&mut self.dom, &patch, || self.persist.append(&patch).context("journal write"))?;
        self.persist.applied(&self.dom);
        self.observers.retain_mut(|observe| observe(Observation::Single(&self.dom, &patch)));
        Ok(self.publish(patch))
    }

    fn publish(&mut self, patch: Patch) -> Publication {
        if !self.projection_neutral.is_some_and(|is_neutral| is_neutral(&patch)) {
            self.projection_revision = patch.seq;
        }
        if self.subs.is_empty() { return Publication::Local(patch); }
        let patch = Arc::new(patch);
        self.subs.retain(|(policy, tx)| enqueue(tx, *policy, &patch));
        Publication::Shared(patch)
    }
}

impl PatchSink for SessionWriter {
    fn read(&self, f: &mut dyn FnMut(&Dom)) { self.with_dom(f); }

    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        self.writable(None)?.commit(draft, ts)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        let mut inner = self.writable(None)?;
        let Some(draft) = omgui_core::sink::text_draft(update, &inner.dom, node)? else { return Ok(None) };
        let patch = inner.dom.prepare(draft, ts);
        inner.write(patch)?;
        Ok(Some(inner.dom.seq()))
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub capacity: usize,
    pub coalesce_appends: bool,
}

impl Policy {
    pub const fn every_patch(capacity: usize) -> Self { Self { capacity, coalesce_appends: false } }
    pub const fn coalescing(capacity: usize) -> Self { Self { capacity, coalesce_appends: true } }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Appends {
    pub node: NodeId,
    pub first_seq: u64,
    pub last_seq: u64,
    pub ts: i64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Patch(Arc<Patch>),
    Appends(Appends),
    Lagged { resync_from: u64 },
}

fn enqueue(tx: &Publisher<VecDeque<Event>>, policy: Policy, patch: &Arc<Patch>) -> bool {
    let mut active = false;
    tx.send_if_modified(|state| {
        let Some(items) = pending(state) else { return false };
        active = policy.coalesce_appends && items.back_mut().is_some_and(|last| coalesce(last, patch));
        if active { return false; }
        active = items.len() < policy.capacity;
        items.push_back(if active { Event::Patch(Arc::clone(patch)) } else { Event::Lagged { resync_from: patch.seq } });
        items.len() == 1
    });
    active
}

fn coalesce(last: &mut Event, patch: &Patch) -> bool {
    let Op::Append { text } = &patch.op else { return false };
    let (node, seq, ts) = (patch.node, patch.seq, patch.ts);
    match last {
        Event::Patch(prev) if prev.node == node && prev.seq + 1 == seq => {
            let Op::Append { text: prev_text } = &prev.op else { return false };
            let text = format!("{prev_text}{text}");
            *last = Event::Appends(Appends { node, first_seq: prev.seq, last_seq: seq, ts, text });
            true
        }
        Event::Appends(appends) if appends.node == node && appends.last_seq + 1 == seq => {
            appends.text.push_str(text);
            (appends.last_seq, appends.ts) = (seq, ts);
            true
        }
        _ => false,
    }
}

pub struct Subscription(Changes<VecDeque<Event>>);

impl Subscription {
    pub fn try_recv(&mut self) -> Option<Event> {
        self.0.rx.borrow_and_update().locked().as_mut()?.pop_front()
    }

    pub async fn recv(&mut self) -> Option<Event> {
        loop {
            if let Some(event) = self.try_recv() { return Some(event); }
            self.0.rx.changed().await.ok()?;
        }
    }
}

#[cfg(test)]
mod tests;
