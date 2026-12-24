use std::time::Duration;
use omgui_base_api::delegation::AccessLevel;
use omgui_bus::SessionWriter;
use omgui_core_api::NodeId;
use omgui_harness_api::LaunchReviewFile;
use omgui_harness_runtime::{DelegationSupport, LevelStatus, SessionConfig};
use omgui_mcp::{Manager, ServerSpec, Status};

pub fn startup_review() -> Vec<LaunchReviewFile> {
    vec![LaunchReviewFile { level: 0, path: "startup.md".into(), content: "Review me".into() }]
}

pub fn review_card(writer: &SessionWriter) -> NodeId {
    writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval() && node.text.contains("startup.md")).unwrap().id)
}

pub async fn connect_loa(manager: &Manager, name: &str, config: &SessionConfig, seconds: u64) {
    let loa = config.mcp_servers.iter().find(|server| server.name == "loa").unwrap();
    manager.add(ServerSpec::new(name, loa.transport.clone()).unwrap()).unwrap();
    let mut status = manager.watch(name).unwrap();
    tokio::time::timeout(Duration::from_secs(seconds), status.wait_for(|status| *status == Status::Running)).await.unwrap().unwrap();
}

pub fn antigravity_ask_support() -> DelegationSupport {
    DelegationSupport(AccessLevel::ALL.map(|effective| match effective {
        AccessLevel::ReadOnly | AccessLevel::Ask => LevelStatus::Unverified { caveat: "auto may execute".into(), effective },
        AccessLevel::Edits | AccessLevel::Full => LevelStatus::Unsupported { reason: "no".into() },
    }))
}

pub async fn poll<T>(seconds: u64, interval_ms: u64, failure: &str, mut condition: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(seconds), async {
        loop {
            if let Some(value) = condition() { return value; }
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
        }
    }).await.expect(failure)
}
