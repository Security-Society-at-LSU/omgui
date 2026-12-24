use std::{path::Path, time::{Duration, Instant}};
use omgui_app::{Application, delegation::{Delegate, Outcome}};
use omgui_harness_runtime::SessionConfig;

pub fn config(cwd: &Path, approval: &str, model: Option<String>) -> SessionConfig {
    SessionConfig { session_id: "lead".into(), cwd: cwd.into(), approval_mode: Some(approval.into()), model, ..Default::default() }
}

pub async fn delegate(app: &Application, request: Delegate, deadline: Instant) -> Outcome {
    loop {
        match app.delegate("lead", request.clone()).await {
            Err("session_starting") if Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(100)).await,
            result => return result,
        }
    }
}
