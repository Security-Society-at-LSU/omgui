use crate::{DomEdit, dom::require_node};
use omgui_core_api::{Dom, Draft, NodeId, Patch, PatchSink, TextUpdate};
use omgui_util_api::{LockExt, error::Result};
use std::sync::Mutex;

pub fn text_draft(update: TextUpdate<'_>, dom: &Dom, node: NodeId) -> Result<Option<Draft>> {
    let current = &require_node(dom, node)?.text;
    Ok(match update {
        TextUpdate::Final(text) => (text != current.as_str()).then(|| Draft::set_text(node, text.into_owned())),
        TextUpdate::Growing(text) => match text.strip_prefix(current.as_str()) {
            Some("") => None,
            Some(tail) => Some(Draft::append(node, tail)),
            None => Some(Draft::set_text(node, text)),
        },
    })
}

#[derive(Debug, Default)]
pub struct MemorySink {
    state: Mutex<(Dom, Vec<Patch>)>,
}

impl MemorySink {
    pub fn new() -> Self { Self::default() }
    pub fn from_dom(dom: Dom) -> Self { Self { state: Mutex::new((dom, Vec::new())) } }
    pub fn dom(&self) -> Dom { self.state.locked().0.clone() }
    pub fn patches(&self) -> Vec<Patch> { self.state.locked().1.clone() }
    pub fn with_dom<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { read(&self.state.locked().0) }
}

impl PatchSink for MemorySink {
    fn read(&self, f: &mut dyn FnMut(&Dom)) { self.with_dom(f); }

    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        let mut state = self.state.locked();
        let patch = state.0.commit(draft, ts)?;
        state.1.push(patch.clone());
        Ok(patch)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        let mut state = self.state.locked();
        let Some(draft) = text_draft(update, &state.0, node)? else { return Ok(None) };
        let patch = state.0.commit(draft, ts)?;
        let seq = patch.seq;
        state.1.push(patch);
        Ok(Some(seq))
    }
}
