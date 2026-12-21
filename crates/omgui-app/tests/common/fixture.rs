use std::{path::PathBuf, sync::Arc};

use omgui_app::Application;
use omgui_bus::{Authorize, JournalOptions, SessionId, Store};
use omgui_bus_api::NodeKey;
use omgui_core_api::{Dom, Draft};
use omgui_session::library::Library;
use omgui_util_api::error::{Errc, Result, fail};

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

pub fn local(journals: PathBuf, data: PathBuf, node: &str) -> Application {
    let store = Store::new(journals, JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
    Application::new(library, data, node.into())
}
