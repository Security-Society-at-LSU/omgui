#[cfg(windows)]
pub use dunce::{canonicalize, simplified as simplify};
#[cfg(not(windows))]
pub use std::fs::canonicalize;
