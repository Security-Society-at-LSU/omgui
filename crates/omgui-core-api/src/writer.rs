use crate::{DecisionStatus, Dom, Draft, ElementKind, IntoAttrs, NodeId, PatchSink, TextUpdate, Value, attr, schema::TEXT};
use omgui_util_api::{error::Result, time::now_ms};

#[derive(Clone, Copy)]
pub struct DomWriter<'a> {
    sink: &'a dyn PatchSink,
    ts: Option<i64>,
}

macro_rules! node_edit {
    (writer name) => { &str };
    (draft name) => { impl Into<String> };
    ($target:ident kind) => { ElementKind };
    ($target:ident attrs) => { impl IntoAttrs };
    ($target:ident text) => { impl Into<String> };
    ($target:ident value) => { impl Into<Value> };
    ($method:ident($node:ident $(, $arg:ident)*) => $draft:expr) => {
        node_edit!($method($node $(, $arg)*) -> (), drop => $draft);
    };
    ($method:ident($node:ident $(, $arg:ident)*) -> $result:ty $(, $map:ident)? => $draft:expr) => {
        impl Draft {
            pub fn $method($node: NodeId $(, $arg: node_edit!(draft $arg))*) -> Self { $draft }
        }
        impl DomWriter<'_> {
            pub fn $method(&self, $node: NodeId $(, $arg: node_edit!(writer $arg))*) -> Result<$result> {
                self.commit(Draft::$method($node $(, $arg)*))$(.map($map))?
            }
        }
    };
}

node_edit!(insert(parent, kind, attrs, text) -> NodeId => Draft::Insert {
    parent, index: None, kind, attrs: attrs.into_attrs(), text: text.into(),
});
node_edit!(set(node, name, value) => Draft::Set { node, name: name.into(), value: Some(value.into()) });
node_edit!(clear(node, name) => Draft::Set { node, name: name.into(), value: None });
node_edit!(set_text(node, text) => Draft::set(node, TEXT, text.into()));
node_edit!(append(node, text) => Draft::Append { node, text: text.into() });
node_edit!(remove(node) => Draft::Remove { node });

impl<'a> DomWriter<'a> {
    pub fn new(sink: &'a dyn PatchSink) -> Self {
        Self { sink, ts: None }
    }

    pub fn at(self, ts: i64) -> Self {
        Self { ts: Some(ts), ..self }
    }

    pub fn now(&self) -> i64 {
        self.ts.unwrap_or_else(now_ms)
    }

    pub fn read(&self, f: &mut dyn FnMut(&Dom)) { self.sink.read(f); }

    pub fn commit(&self, draft: Draft) -> Result<NodeId> {
        Ok(self.sink.commit_at(draft, self.now())?.node)
    }

    pub fn reconcile_text(&self, node: NodeId, update: TextUpdate<'_>) -> Result<()> {
        self.sink.reconcile_text_at(node, update, self.now()).map(drop)
    }

    pub fn set_if_some(&self, node: NodeId, name: &str, value: Option<impl Into<Value>>) -> Result<()> {
        value.map_or(Ok(()), |value| self.set(node, name, value))
    }

    pub fn close(&self, node: NodeId, status: impl Into<Value>) -> Result<()> {
        self.set(node, attr::STATUS, status)?;
        self.set(node, attr::ENDED, self.now())
    }

    pub fn answer(&self, decision: NodeId, values: impl Into<Value>, by: &str, reason: Option<&str>) -> Result<()> {
        self.set(decision, attr::ANSWER, values)?;
        if !by.is_empty() {
            self.set(decision, attr::BY, by)?;
        }
        self.set_if_some(decision, attr::REASON, reason)?;
        self.close(decision, DecisionStatus::Answered)
    }

    pub fn ext(&self, parent: NodeId, harness: &str, kind: &str, raw: impl std::fmt::Display) -> Result<NodeId> {
        self.insert(parent, ElementKind::Ext, [(attr::HARNESS, harness), (attr::TYPE, kind)], raw.to_string())
    }
}
