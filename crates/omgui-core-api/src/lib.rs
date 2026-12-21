macro_rules! value_from {
    ($ty:ty, |$input:ident| $value:expr) => {
        impl From<$ty> for $crate::Value {
            fn from($input: $ty) -> Self { $value }
        }
    };
}

pub mod dom;
pub mod patch;
pub mod projects;
pub mod schema;
pub mod session;
pub mod sink;
pub mod value;
pub mod writer;

pub use dom::{Dom, Node};
pub use patch::{Attrs, Draft, Op, Patch};
pub use schema::{
    CallStatus, DecisionKind, DecisionStatus, ElementKind, JobKind, JobStatus, MessageKind, MessageStatus, Role,
    SCHEMA_VERSION, SessionMode, SurfaceMode, SurfaceStatus, TodoState, TurnStatus, attr,
};
pub use sink::{PatchSink, TextUpdate};
pub use value::{IntoAttrs, Value, ValueType};

use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct NodeId(pub u64);

pub const DOCUMENT: NodeId = NodeId(0);

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.0) }
}

impl From<DecisionKind> for &'static str {
    fn from(kind: DecisionKind) -> Self { kind.as_str() }
}

impl From<SurfaceMode> for &'static str {
    fn from(mode: SurfaceMode) -> Self { mode.as_str() }
}

pub mod answer {
    pub const ALLOW_ONCE: &str = "allow_once";
    pub const ALLOW_SESSION: &str = "allow_session";
    pub const DENY: &str = "deny";
    pub const APPROVE: &str = "approve";
    pub const EDIT: &str = "edit";
    pub const REJECT: &str = "reject";
}
