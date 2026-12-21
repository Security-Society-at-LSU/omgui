use super::{FakeProcess, WatchSink};
use omgui_base_api::delegation::AccessLevel;
use omgui_core::MemorySink;
use omgui_core_api::{Dom, ElementKind, NodeId, Value, attr, writer::DomWriter};
use omgui_harness_api::Prompt;
use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_util_api::error::Errc;
use std::{path::Path, sync::Arc};

pub const NEW_SESSION: &str = r#"< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1"}}
"#;
pub const END_TURN: &str = r#"> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"end_turn"}}
"#;

pub fn exchange(method: &str, id: &str, result: impl std::fmt::Display) -> String {
    format!("< {method} {id}\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{{id}}}}},\"result\":{result}}}\n")
}

pub fn delegated(id: &str, dir: &Path, access: AccessLevel) -> SessionConfig {
    SessionConfig { session_id: id.into(), cwd: dir.to_owned(), delegated_access: Some(access), private_dir: Some(dir.join("private")), ..Default::default() }
}

pub fn seed_session(sink: &MemorySink, id: &str, harness: &str, read_only: bool) -> NodeId {
    let mut attrs: Vec<(&str, Value)> = vec![
        (attr::ID, id.into()), (attr::HARNESS, harness.into()), (attr::NODE, "owner".into()),
        (attr::CREATED, 1_i64.into()), (attr::SCHEMA, 1_i64.into()), (attr::NATIVE_ID, "native-1".into()),
    ];
    if read_only { attrs.push((attr::DELEGATED_ACCESS, "read-only".into())); }
    DomWriter::new(sink).insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "").unwrap()
}

pub fn cancelled(dom: &Dom) -> bool {
    dom.iter().any(|node| node.kind == ElementKind::Turn && node.str_attr(attr::STATUS) == Some("cancelled"))
}

pub fn prompt(text: &str) -> Prompt {
    Prompt { text: text.into(), by: "owner".into(), ..Default::default() }
}

pub async fn unsupported(adapter: &dyn Adapter, config: SessionConfig, expected: &[&str]) -> Arc<WatchSink> {
    let sink = Arc::<WatchSink>::default();
    let error = adapter.start(config, sink.clone()).await.err().expect("startup should be refused");
    assert_eq!(error.code, Errc::Unsupported, "{error}");
    for text in expected {
        assert!(error.message.contains(text), "expected {text:?} in {error}");
    }
    sink
}

pub async fn unverified(fake: &FakeProcess, adapter: &dyn Adapter, config: SessionConfig, reason: &str) -> Arc<WatchSink> {
    let sink = unsupported(adapter, config, &["target_access_unsupported", reason]).await;
    assert!(!fake.received().iter().any(|frame| frame["method"] == "session/new"), "no session is created");
    sink
}
