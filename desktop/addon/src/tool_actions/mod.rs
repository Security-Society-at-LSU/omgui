pub mod sandbox;
pub mod session_tools;
pub mod tools;

use crate::runtime::Lease;
use std::sync::Arc;

impl Lease {
    pub(crate) fn tools(&self) -> Arc<tools::Runtime> {
        self.state().resource()
    }
}
