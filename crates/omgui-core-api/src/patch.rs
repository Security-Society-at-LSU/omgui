use crate::{ElementKind, NodeId, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Attrs = BTreeMap<String, Value>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Patch {
    pub seq: u64,
    pub node: NodeId,
    pub ts: i64,
    pub op: Op,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Op {
    Insert { parent: NodeId, index: Option<u32>, kind: ElementKind, attrs: Attrs, text: String },
    Set { name: String, value: Option<Value> },
    Append { text: String },
    Remove,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Draft {
    Insert { parent: NodeId, index: Option<u32>, kind: ElementKind, attrs: Attrs, text: String },
    Set { node: NodeId, name: String, value: Option<Value> },
    Append { node: NodeId, text: String },
    Remove { node: NodeId },
}
