pub mod sandbox;
pub mod session_tools;
pub mod tools;

use crate::runtime::Lease;
use std::sync::Arc;

pub trait Tools {
    fn tools(&self) -> Arc<tools::Runtime>;
}

impl Tools for Lease {
    fn tools(&self) -> Arc<tools::Runtime> {
        self.state().resource()
    }
}
