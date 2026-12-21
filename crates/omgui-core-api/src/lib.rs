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
    CallStatus, DecisionStatus, ElementKind, JobKind, JobStatus, MessageKind, MessageStatus, Role,
    SCHEMA_VERSION, SessionMode, SurfaceStatus, TodoState, TurnStatus, attr,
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

macro_rules! attribute_kind {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ }) => {
        $(#[$meta])*
        #[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }

        impl $name {
            const VALUES: &'static [&'static str] = &[$($text),+];
        }

        impl From<$name> for &'static str {
            fn from(kind: $name) -> Self { match kind { $($name::$variant => $text),+ } }
        }

        value_from!($name, |kind| Value::from(<&str>::from(kind)));
    };
}

attribute_kind! { SurfaceMode { Pixel => "pixel", Document => "document" } }
attribute_kind! {
    #[non_exhaustive]
    DecisionKind { Approval => "approval", Question => "question", Plan => "plan", Form => "form" }
}

impl std::str::FromStr for SurfaceMode {
    type Err = ();
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        [Self::Pixel, Self::Document].into_iter().find(|&mode| <&str>::from(mode) == text).ok_or(())
    }
}

pub mod answer {
    pub const ALLOW_ONCE: &str = "allow_once";
    pub const ALLOW_SESSION: &str = "allow_session";
    pub const DENY: &str = "deny";
    pub const APPROVE: &str = "approve";
    pub const EDIT: &str = "edit";
    pub const REJECT: &str = "reject";
}
