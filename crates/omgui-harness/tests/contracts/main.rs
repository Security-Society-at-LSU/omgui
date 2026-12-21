use omgui_core::DomEdit;
use omgui_core_api::{Dom, Draft, ElementKind, IntoAttrs, NodeId, Value, attr};

mod activity_timeline;
mod session;
mod session_activity;

const NO_ATTRS: [(&str, Value); 0] = [];

fn insert(dom: &mut Dom, parent: NodeId, kind: ElementKind, attrs: impl IntoAttrs, text: &str) -> NodeId {
    let at = dom.root().unwrap().created;
    dom.commit(Draft::insert(parent, kind, attrs, text), at).unwrap().node
}

fn session_root(id: &str, harness: &str, node: &str, created: i64, at: i64) -> (Dom, NodeId) {
    let mut dom = Dom::new();
    let attrs = [
        (attr::ID, Value::from(id)),
        (attr::HARNESS, harness.into()),
        (attr::NODE, node.into()),
        (attr::CREATED, created.into()),
    ];
    let session = Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "");
    let root = dom.commit(session, at).unwrap().node;
    (dom, root)
}
