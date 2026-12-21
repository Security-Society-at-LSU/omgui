use super::*;
use omgui_trust::NodeIdentity;
#[cfg(test)]
pub use omgui_napi::test_host::{expect_invalid, expect_message, expect_reason, response, with_workspace};

#[cfg(test)]
pub async fn poll<T>(interval_ms: u64, mut condition: impl FnMut() -> Option<T>) -> T {
    loop {
        if let Some(value) = condition() { return value; }
        tokio::time::sleep(std::time::Duration::from_millis(interval_ms)).await;
    }
}

#[cfg(test)]
pub async fn local_app(dir: &str) -> AppHandle {
    install_local(dir, &NodeIdentity::generate().unwrap()).await
}

#[cfg(test)]
pub async fn with_local(run: impl AsyncFnOnce(&str, AppHandle)) {
    with_workspace(async |dir| run(dir, local_app(dir).await).await).await;
}

#[cfg(test)]
pub fn session_root(
    id: &str, harness: &str, node: &str, created: i64,
    extra: impl IntoIterator<Item = (&'static str, omgui_core_api::Value)>,
) -> omgui_core_api::Draft {
    use omgui_core_api::{DOCUMENT, Draft, ElementKind, Value, attr};
    let attrs = [
        (attr::ID, Value::from(id)), (attr::HARNESS, harness.into()),
        (attr::NODE, node.into()), (attr::CREATED, created.into()),
    ];
    Draft::insert(DOCUMENT, ElementKind::Session, attrs.into_iter().chain(extra), "")
}

#[cfg(test)]
pub fn seed_history(dir: &str) -> std::path::PathBuf {
    let session = std::path::Path::new(dir).join("sessions/s");
    std::fs::create_dir_all(&session).unwrap();
    let journal = session.join("journal.loaj");
    std::fs::write(&journal, include_bytes!("../../../../crates/omgui-bus/tests/fixtures/journal/s/journal.loaj")).unwrap();
    journal
}

pub async fn install_local(dir: &str, identity: &NodeIdentity) -> AppHandle {
    let lease = Lease::acquire(dir.into()).await.unwrap();
    let key = identity.public_key();
    let app = Arc::new(Application::open_local(lease.data_dir().into(), key.into(), key.to_string()).unwrap());
    crate::install_extensions(&app).unwrap();
    assert!(lease.state.app.set(app.clone()).is_ok(), "workspace already loaded");
    omgui_node_sessions::attach(lease.state(), app.clone());
    app
}

#[cfg(feature = "testing")]
pub async fn offline_peers(dir: &str) -> Arc<dyn Peers> {
    use omgui_bus_api::trust::KeySource;
    use omgui_p2p::{Node, NodeConfig, data_dir};
    let identity = NodeIdentity::generate().unwrap();
    let app = install_local(dir, &identity).await;
    let grants = Arc::new(omgui_trust::GrantStore::open(&app.data_dir().join("grants.db")).unwrap());
    let config = NodeConfig::new(data_dir(app.data_dir()), "local", env!("CARGO_PKG_VERSION"));
    let node = Node::open(config, KeySource::Memory { reason: "test".into() },
        app.library().clone(), grants.authority(&identity)).unwrap();
    app.peer_slot().set(Some(node));
    app
}
