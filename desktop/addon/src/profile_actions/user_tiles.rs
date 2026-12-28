use napi::Result;
use napi_derive::napi;
use omgui_harness_api::SessionState;
use omgui_core_api::{Dom, ElementKind, Role, attr};
use omgui_util_api::text::clip;
use omgui_util_api::error::Errc;
use serde::Serialize;
use serde_json::{Value, json};

use crate::runtime::Lease;
use omgui_node_settings::user_tile_store as store;
use omgui_napi::{Operation, operation_error, validate_session_id};

const MAX_INSPECTED_NODES: usize = 4096;
const MAX_MESSAGES: usize = 32;
const MAX_MESSAGE_BYTES: usize = 2048;

#[napi]
async fn user_tiles(data_dir: String, known: Option<String>) -> Result<Option<String>> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, catalog| {
        catalog.read(lease.data_dir(), known.as_deref()).operation("List user tiles")
    }).await
}

#[napi]
async fn save_user_tile(data_dir: String, input: String) -> Result<()> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        store::save(lease.data_dir(), &input).operation("Save user tile")
    }).await
}

#[napi]
async fn grant_user_tile(data_dir: String, id: String, allow: bool, reviewed: Option<String>) -> Result<Option<String>> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        if allow && reviewed.is_none() {
            return store::grant_review(lease.data_dir(), &id).map(Some).operation("Review user tile grant");
        }
        store::set_grant(lease.data_dir(), &id, allow, reviewed.as_deref())
            .map(|()| None).operation("Change user tile grant")
    }).await
}

fn load<'a>(lease: &Lease, instance: &'a str, revision: &str) -> Result<(store::LoadedTile, store::Instance<'a>)> {
    let key = store::parse_instance(instance).operation("Open user tile instance")?;
    let loaded = crate::extension_rpc::load(lease, key.id, revision)?;
    Ok((loaded, key))
}

#[napi]
async fn user_tile_state(data_dir: String, instance: String, revision: String, session: Option<String>) -> Result<String> {
    if let Some(session) = &session {
        validate_session_id(session)?;
    }
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let (loaded, key) = load(lease, &instance, &revision)?;
        let stored = loaded.read_state(&key).operation("Read user tile state")?;
        let snapshot = match session {
            Some(id) if loaded.definition.session_read && loaded.definition.granted => snapshot(lease, &id)?,
            _ => None,
        };
        let mut state = json!({"saved": stored.pointer("/resume/value"), "snapshot": snapshot});
        if snapshot.is_none() {
            let events = crate::extension_rpc::events(lease, &loaded.definition)?;
            if !events.is_empty() { state["events"] = json!(events); }
        }
        Ok(state.to_string())
    }).await
}

#[napi]
async fn persist_user_tile(data_dir: String, instance: String, revision: String, value: String) -> Result<()> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        let (loaded, key) = load(lease, &instance, &revision)?;
        let value: Value = serde_json::from_str(&value).operation("Decode user tile state")?;
        loaded.write_state(&key, &json!({"resume": {"value": value}})).operation("Save user tile state")
    }).await
}

fn snapshot(lease: &Lease, session: &str) -> Result<Option<Value>> {
    lease.with_history(|app| {
        let Some(app) = app else { return Ok(None); };
        let messages = match omgui_node_sessions::with_session_dom(app.library(), session, messages) {
            Ok(messages) => messages,
            Err(error) if error.code == Errc::NotFound => return Ok(None),
            Err(error) => return Err(operation_error("Read selected session", error)),
        };
        let status = app.binding(session).map_or(SessionState::Closed, |binding| binding.state());
        let (busy, status) = match status {
            SessionState::Idle => (false, "idle"),
            SessionState::Running => (true, "running"),
            SessionState::Waiting => (true, "waiting"),
            SessionState::Closed => (false, "closed"),
        };
        Ok(Some(json!({"session": session, "busy": busy, "status": status, "messages": messages})))
    })
}

#[derive(Serialize)]
struct Message {
    role: &'static str,
    text: String,
}

fn messages(dom: &Dom) -> Vec<Message> {
    #[cfg(test)]
    tests::READ_DOM.set(std::ptr::from_ref(dom).addr());
    let mut messages: Vec<_> = dom.root().into_iter().flat_map(|root| root.children.iter().rev())
        .filter_map(|id| dom.get(*id))
        .flat_map(|node| {
            let children = if node.kind == ElementKind::Turn { node.children.as_slice() } else { &[] };
            std::iter::once(node).chain(children.iter().rev().filter_map(|id| dom.get(*id)))
        })
        .take(MAX_INSPECTED_NODES)
        .filter_map(|node| {
            if node.kind != ElementKind::Message || node.is_thinking()
                || matches!(node.str_attr(attr::BY), Some("delegate" | "jam")) {
                return None;
            }
            let role @ (Role::User | Role::Assistant) = node.str_attr(attr::ROLE).and_then(Role::parse)? else { return None; };
            let text = clip(&node.text, MAX_MESSAGE_BYTES);
            (!text.trim().is_empty()).then(|| Message { role: role.as_str(), text: text.to_owned() })
        })
        .take(MAX_MESSAGES)
        .collect();
    messages.reverse();
    messages
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{expect_message, response, session_root, with_local, with_workspace};
    use omgui_core_api::writer::DomWriter;
    use omgui_core_api::TurnStatus;

    const INSTANCE: &str = "user:memo:00000000-0000-4000-8000-000000000001";
    const SOURCE: &str = "function view() { return ui.text('Memo') }";

    thread_local! {
        pub(super) static READ_DOM: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[tokio::test]
    async fn live_tile_reads_project_messages_without_copying_the_dom() {
        with_local(async |dir, app| {
            let lease = Lease::acquire(dir.into()).await.unwrap();
            let writer = app.library().create("projected").unwrap().writer;
            let w = DomWriter::new(&*writer).at(1);
            let root = w.commit(session_root("projected", "omp", app.node(), 1, [])).unwrap();
            let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "").unwrap();
            for i in 0..MAX_MESSAGES + 3 {
                w.insert(turn, ElementKind::Message, [(attr::ROLE, "user")], format!("message {i}")).unwrap();
            }
            let original = writer.with_dom(|dom| std::ptr::from_ref(dom).addr());
            let mut copies = 0;
            for _ in 0..8 {
                READ_DOM.set(0);
                let state = snapshot(&lease, "projected").unwrap().unwrap();
                let observed = READ_DOM.get();
                assert_ne!(observed, 0);
                copies += usize::from(observed != original);
                assert_eq!(state["messages"].as_array().unwrap().len(), MAX_MESSAGES);
                assert_eq!(state["messages"][0]["text"], "message 3");
            }
            assert_eq!(copies, 0, "live DOM copies over eight reads");
            let closing = app.library().defer_close(&writer).unwrap();
            assert!(app.library().live("projected").is_none());
            READ_DOM.set(0);
            let last = snapshot(&lease, "projected").unwrap().unwrap();
            assert_eq!(READ_DOM.get(), original);
            assert!(closing.finish(false).unwrap());
            assert_eq!(snapshot(&lease, "projected").unwrap().unwrap(), last);
            assert!(snapshot(&lease, "missing").unwrap().is_none());
        }).await;
    }

    fn definition(source: &str) -> String {
        json!({"id": "memo", "title": "Memo", "source": source, "sessionRead": true}).to_string()
    }

    #[tokio::test]
    async fn edits_preserve_persisted_state_and_reject_stale_writes() {
        with_workspace(async |dir| {
            save_user_tile(dir.into(), definition(SOURCE)).await.unwrap();
            let catalog: Value = serde_json::from_str(&user_tiles(dir.into(), None).await.unwrap().unwrap()).unwrap();
            let revision = catalog["definitions"][0]["revision"].as_str().unwrap();
            let save = |n: i32| persist_user_tile(dir.into(), INSTANCE.into(), revision.into(), n.to_string());
            save(42).await.unwrap();
            let other = "user:memo:00000000-0000-4000-8000-000000000002";
            assert_eq!(response(user_tile_state(dir.into(), other.into(), revision.into(), None).await)["saved"], Value::Null);
            save_user_tile(dir.into(), definition(&SOURCE.replace("Memo", "Revised"))).await.unwrap();
            expect_message(save(7).await, "definition changed");
            let refreshed = user_tiles(dir.into(), Some(catalog["revision"].as_str().unwrap().into())).await.unwrap().unwrap();
            let refreshed: Value = serde_json::from_str(&refreshed).unwrap();
            let next = refreshed["definitions"][0]["revision"].as_str().unwrap();
            assert_eq!(response(user_tile_state(dir.into(), INSTANCE.into(), next.into(), None).await)["saved"], 42);
        }).await;
    }

    #[tokio::test]
    async fn only_a_reviewed_tile_can_read_visible_messages() {
        with_local(async |dir, app| {
            let writer = app.library().create("chat").unwrap().writer;
            let w = DomWriter::new(&*writer).at(1);
            let root = w.commit(session_root("chat", "omp", app.node(), 1, [])).unwrap();
            let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "").unwrap();
            w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant"), (attr::KIND, "thinking")], "hidden").unwrap();
            w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant")], "answer").unwrap();

            save_user_tile(dir.into(), definition(SOURCE)).await.unwrap();
            let catalog: Value = serde_json::from_str(&user_tiles(dir.into(), None).await.unwrap().unwrap()).unwrap();
            let revision = catalog["definitions"][0]["revision"].as_str().unwrap();
            let read = || user_tile_state(dir.into(), INSTANCE.into(), revision.into(), Some("chat".into()));
            let grant = |reviewed| grant_user_tile(dir.into(), "memo".into(), true, reviewed);
            let review = grant(None).await.unwrap().unwrap();
            assert_eq!(response(read().await)["snapshot"], Value::Null);
            grant(Some(review.clone())).await.unwrap();
            assert_eq!(response(read().await)["snapshot"]["messages"], json!([{"role":"assistant", "text":"answer"}]));
            grant_user_tile(dir.into(), "memo".into(), false, None).await.unwrap();
            assert_eq!(response(read().await)["snapshot"], Value::Null);
            save_user_tile(dir.into(), definition(&SOURCE.replace("Memo", "Changed"))).await.unwrap();
            expect_message(grant(Some(review)).await, "changed after review");
        }).await;
    }
}
