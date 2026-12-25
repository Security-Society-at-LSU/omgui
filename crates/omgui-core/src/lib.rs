mod dom;
pub mod schema;
pub mod sink;
pub mod xml;

#[cfg(test)]
mod tests;

pub use dom::{DomEdit, apply_after};
pub use sink::MemorySink;
