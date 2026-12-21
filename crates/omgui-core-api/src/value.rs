use crate::NodeId;
use crate::patch::Attrs;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<Value>),
}

macro_rules! variants {
    ($($variant:ident($ty:ty) => $as:ident -> $out:ty, |$v:ident| $get:expr;)*) => {
        #[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
        pub enum ValueType { $($variant),* }

        impl Value {
            pub fn value_type(&self) -> ValueType {
                match self { $(Value::$variant(_) => ValueType::$variant),* }
            }
            $(pub fn $as(&self) -> Option<$out> {
                match self { Value::$variant($v) => Some($get), _ => None }
            })*
        }
        $(value_from!($ty, |v| Value::$variant(v));)*
    };
}

variants! {
    Bool(bool) => as_bool -> bool, |v| *v;
    Int(i64) => as_int -> i64, |v| *v;
    Float(f64) => as_float -> f64, |v| *v;
    Str(String) => as_str -> &str, |v| v;
    Bytes(Vec<u8>) => as_bytes -> &[u8], |v| v;
    List(Vec<Value>) => as_list -> &[Value], |v| v;
}

impl Value {
    pub fn str_items(&self) -> impl Iterator<Item = &str> {
        self.as_list().unwrap_or_default().iter().filter_map(Value::as_str)
    }
}

value_from!(&str, |s| Value::Str(s.to_owned()));
value_from!(Vec<String>, |items| Value::List(items.into_iter().map(Value::Str).collect()));
value_from!(u64, |n| Value::Int(i64::try_from(n).unwrap_or(i64::MAX)));
value_from!(NodeId, |id| Value::from(id.0));

pub trait IntoAttrs {
    fn into_attrs(self) -> Attrs;
}

impl<K: Into<String>, V: Into<Value>, I: IntoIterator<Item = (K, V)>> IntoAttrs for I {
    fn into_attrs(self) -> Attrs {
        self.into_iter().map(|(k, v)| (k.into(), v.into())).collect()
    }
}
