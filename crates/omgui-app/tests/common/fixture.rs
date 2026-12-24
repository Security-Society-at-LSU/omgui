use std::{path::PathBuf, sync::Arc};

use omgui_app::Application;
use omgui_bus::{JournalOptions, LocalOnly, Store};
use omgui_bus_api::NodeKey;
use omgui_session::library::Library;

pub fn local(journals: PathBuf, data: PathBuf, node: &str) -> Application {
    let store = Store::new(journals, JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly("local only"))));
    Application::new(library, data, node.into())
}
