use super::Application;
use omgui_bus_api::NodeKey;
use omgui_core_api::{Draft, ElementKind, Value, attr};
use omgui_harness_runtime::SessionConfig;

#[path = "../tests/common/plan.rs"]
pub(super) mod fixture;

#[path = "../tests/common/delegation.rs"]
pub(super) mod delegation;

#[path = "../tests/common/turn.rs"]
pub(super) mod turn;

impl Application {
    pub(super) fn test_local(node: &str) -> (tempfile::TempDir, Self) {
        let dir = tempfile::tempdir().unwrap();
        let app = Self::open_local(dir.path().into(), NodeKey([1; 32]), node.into()).unwrap();
        (dir, app)
    }

    pub(super) fn test_config(&self, id: &str) -> SessionConfig {
        SessionConfig { session_id: id.into(), cwd: self.data_dir().into(), ..Default::default() }
    }
}

pub(super) fn session_root(id: &str, harness: &str, node: &str, created: i64, attrs: impl IntoIterator<Item = (&'static str, Value)>) -> Draft {
    let required = [
        (attr::ID, Value::from(id)), (attr::HARNESS, harness.into()),
        (attr::NODE, node.into()), (attr::CREATED, created.into()),
    ];
    Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs.into_iter().chain(required), "")
}
