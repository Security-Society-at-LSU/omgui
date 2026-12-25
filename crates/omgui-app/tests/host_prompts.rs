#[path = "common/test_node.rs"]
mod fixture;

use std::time::Duration;

use omgui_app::{Application, TIMEOUT_BY};
use omgui_bus::{Event, Policy, SessionWriter, Subscription};
use omgui_tools_api::{CallCtx, ToolOutput, ToolSpec};
use omgui_tools::call;
use omgui_harness_api::{Answer, Prompt};
use omgui_core_api::{DecisionStatus, Dom, Draft, ElementKind, PatchSink, Value, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use omgui_harness::testing::{ScriptedAdapter, allow_once, vote, waiting_decision};
use omgui_remote::{AgentSocket, Audit, Endpoint, Host, REMOTE_BASH, RemoteServiceConfig};
use omgui_settings::app::{DecisionDefault, UnattendedSettings};
use omgui_settings_api::RemoteHost;
use omgui_util_api::error::Errc;
use serde_json::json;

fn application() -> (tempfile::TempDir, Application, Vec<ToolSpec>) {
    let (directory, app) = fixture::application(ScriptedAdapter::new("omp").with_question(), &[]);
    let service = app.configure_ssh(Audit::memory(), RemoteServiceConfig::from_home(directory.path()), None);
    service.hosts().replace_all([Host {
        name: "test".into(),
        entry: RemoteHost {
            host: "test.invalid".into(), user: None, port: None, proxy_jump: None,
            allowed_paths: Vec::new(), read_only: false, commands: true, auto_approve: false,
        },
        target: Endpoint { alias: "test".into(), hostname: "test.invalid".into(), port: 22, user: "test".into(), agent: AgentSocket::Disabled },
        jumps: Vec::new(),
    }]);
    (directory, app, omgui_remote::tools(service))
}

async fn start(app: &Application, id: &str) -> std::sync::Arc<SessionWriter> {
    app.start("omp", fixture::config(app, id, None)).await.unwrap();
    app.library().live(id).unwrap().writer
}

async fn after_patch<T>(writer: &SessionWriter, patches: &mut Subscription, inspect: impl Fn(&Dom) -> Option<T>) -> T {
    loop {
        assert!(matches!(patches.recv().await, Some(Event::Patch(_))), "journal subscription closed");
        if let Some(value) = writer.with_dom(&inspect) { return value; }
    }
}

async fn ssh(tools: &[ToolSpec], session: &str) -> ToolOutput {
    call(tools, CallCtx { session_id: session.into(), ..Default::default() }, REMOTE_BASH, json!({"host": "test", "command": "pwd"})).await.unwrap()
}

#[tokio::test]
async fn unattended_ssh_denial_finishes_the_producer_not_the_harness() {
    let (_directory, app, tools) = application();
    app.set_unattended(UnattendedSettings {
        approval: Some(DecisionDefault { timeout_secs: 0, answer: answer::DENY.into(), reason: Some("operator timed out".into()) }),
        ..Default::default()
    });
    let writer = start(&app, "session").await;
    app.send("session", Prompt { text: "Which color?".into(), ..Default::default() }).await.unwrap();
    let harness_question = writer.with_dom(waiting_decision).unwrap();
    let (_, mut patches) = writer.subscribe(Policy::every_patch(64));

    tokio::time::timeout(Duration::from_secs(3), async {
        let reply = ssh(&tools, "session").await;
        assert!(reply.is_error && reply.joined_text().contains("denied by the user: operator timed out"));
        after_patch(&writer, &mut patches, |dom| dom.iter().any(|node| node.str_attr(attr::BY) == Some(TIMEOUT_BY)
            && node.str_attr(attr::STATUS) == Some(DecisionStatus::Answered.as_str())
            && node.attr(attr::ANSWER).is_some_and(|value| value.str_items().eq([answer::DENY]))).then_some(())).await;
    }).await.expect("the headless decision times out and resolves the SSH tool");
    assert!(app.pending_host_prompts().is_empty());

    app.answer("session", harness_question, vote("", "Blue")).await.unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_different_sessions_card_cannot_answer_a_live_ssh_prompt() {
    let (_directory, app, tools) = application();
    let owner = start(&app, "owner").await;
    let other = start(&app, "other").await;
    let (_, mut patches) = owner.subscribe(Policy::every_patch(64));
    let call = tokio::spawn(async move { ssh(&tools, "owner").await });
    let approval = after_patch(&owner, &mut patches, |dom| dom.iter().find(|node| node.is_waiting_approval())
        .map(|node| (node.str_attr(attr::REQUEST_ID).unwrap().to_owned(), node.id)));
    let (prompt, decision) = tokio::time::timeout(Duration::from_secs(3), approval).await
        .expect("the SSH approval card appears without a frontend");
    let root = other.with_dom(|dom| dom.root().unwrap().id);
    let attrs: [(&str, Value); 4] = [
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::KIND, DecisionKind::Approval.into()),
        (attr::OPTIONS, vec![answer::ALLOW_ONCE.to_owned()].into()),
        (attr::REQUEST_ID, prompt.into()),
    ];
    let forged: NodeId = other.commit(Draft::insert(root, ElementKind::Decision, attrs, "Copy of an SSH approval")).unwrap().node;
    assert_eq!(forged, decision, "same node number in another session");
    let granted = app.answer("other", forged, allow_once("")).await;
    assert_eq!(granted.unwrap_err().code, Errc::Rejected);
    other.with_dom(|dom| assert_eq!(dom.get(forged).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Cancelled.as_str())));

    let [pending]: [omgui_remote::PromptView; 1] = app.pending_host_prompts().try_into().expect("the genuine SSH question is still pending");
    app.answer_host_prompt(pending.id, answer::DENY).await.unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(3), call).await.unwrap().unwrap();
    assert!(reply.is_error && reply.joined_text().contains("denied by the user"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn only_the_local_operator_may_answer_a_local_approval_card() {
    let (_directory, app, _) = application();
    start(&app, "session").await;
    app.send("session", Prompt { text: "Which color?".into(), ..Default::default() }).await.unwrap();
    let writer = app.library().live("session").unwrap().writer;
    let harness_question = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_decision()).unwrap().id);
    let confirm = tokio::spawn({
        let app = app.clone();
        async move { app.confirm_local_operation("session".into(), "Docker: restart container".into(), "api".into()).await }
    });
    let card = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(card) = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).map(|node| node.id)) { break card; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("the local approval card appears");
    assert!(app.local_operator_only("session", card));
    assert!(!app.local_operator_only("session", harness_question), "ordinary questions stay answerable remotely");
    assert!(!app.local_operator_only("other", card));
    let forged = app.answer("session", card, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "peer".into(), ..Default::default() }).await;
    assert_eq!(forged.unwrap_err().code, Errc::PermissionDenied);
    app.answer("session", card, Answer { values: vec![answer::ALLOW_ONCE.into()], ..Default::default() }).await.unwrap();
    assert!(confirm.await.unwrap());
    assert!(!app.local_operator_only("session", card));
    app.shutdown().await.unwrap();
}
