use std::{path::Path, sync::Arc, time::Duration};

use omgui_app::Application;
use omgui_bus::{Authorize, JournalOptions, SessionId, Store};
use omgui_bus_api::NodeKey;
use omgui_contracts_harness::Capabilities;
use omgui_core::{CallStatus, Dom, Draft, ElementKind, PatchSink, TurnStatus, attr};
use omgui_core_api::NodeId;
use omgui_harness::testing::ScriptedAdapter;
use omgui_session::library::Library;
use omgui_settings::app::SessionHook;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};
use serde_json::Value as Json;

#[allow(dead_code)]
pub struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

#[allow(dead_code)]
pub fn library(journals: std::path::PathBuf) -> Library {
    let store = Store::new(journals, JournalOptions::default()).unwrap();
    Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly))
}

pub fn application(directory: &Path) -> Application {
    let library = Arc::new(library(directory.join("sessions")));
    let app = Application::new(library, directory.to_owned(), "test-node".into());
    app.config().edit(|config| {
        for harness in ["omp", "claude"] {
            config.set_session_hook(harness, SessionHook::Advisor, false);
        }
    }).unwrap();
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    app.register_adapter(Arc::new(parent), &["always-ask"]);
    app
}

#[allow(dead_code)] // used by orchestration and the live-delegation runner
pub fn try_running_call(app: &Application, session: &str, tool: &str, args: &Json) -> Option<NodeId> {
    let writer = app.library().live(session)?.writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, tool), (attr::STATUS, CallStatus::Running.as_str())], "")).unwrap().node;
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
    Some(call)
}

#[allow(dead_code)] // used by orchestration and the live-delegation runner
pub fn running_call(app: &Application, session: &str, tool: &str, args: &Json) -> NodeId {
    try_running_call(app, session, tool, args).expect("the session is live")
}

pub async fn until<T>(mut condition: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Some(value) = condition() { return value; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("the orchestrated action settles")
}
