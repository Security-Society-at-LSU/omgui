use std::path::Path;
use omgui_harness_runtime::SessionConfig;

pub fn config(cwd: &Path, approval: &str, model: Option<String>) -> SessionConfig {
    SessionConfig { session_id: "lead".into(), cwd: cwd.into(), approval_mode: Some(approval.into()), model, ..Default::default() }
}
