use super::*;
use omgui_core_api::{Dom, Draft};
use omgui_ext_api::{ExtensionHandle, InProcess};
use omgui_settings::app::ConfigStore;
use serde_json::json;

fn manifest(id: &str) -> Manifest {
    serde_json::from_value(json!({
        "manifest":1, "id":id, "title":"Fixture", "version":"1.0", "enabledByDefault":true,
        "permissions":["sessions.read", "commands.register", "tools.register"], "trust":"bundled",
        "entry":{"runtime":"native","main":"fixture"},
        "contributes":{
            "commands":[{"name":"draw","aliases":["paint"],"match":"leadingKeyword","description":"Draw"}],
            "tools":[{"name":"draw_shape","description":"Draw","inputSchema":{},"readOnly":false,"destructive":true}],
            "settings":{"schema":{"type":"object","properties":{"size":{"type":"integer","minimum":1}},"additionalProperties":false},"scopes":["user"]}
        }
    })).unwrap()
}

struct Fixture {
    events: Arc<Mutex<Vec<String>>>,
    subscribe: bool,
}

impl ExtensionHandle for Fixture {
    fn dispatch(&mut self, call: ExtensionCall, host: &mut dyn Host) -> RpcResult {
        match call {
            ExtensionCall::Initialize { protocol, .. } => return Ok(json!({"protocol":protocol})),
            ExtensionCall::Activate {} if self.subscribe => { host.call(HostCall::Subscribe { session: Some("mine".into()) })?; }
            ExtensionCall::Activate {} => self.events.locked().push("enabled".into()),
            ExtensionCall::Deactivate {} => self.events.locked().push("disabled".into()),
            _ if !self.subscribe => return Err("unexpected request".into()),
            ExtensionCall::Command { name, args, .. } => return Ok(json!({"handled":true,"prompt":format!("{name}:{args}")})),
            ExtensionCall::Session(event) => self.events.locked().push(event.session),
            ExtensionCall::Settings { settings } => self.events.locked().push(settings.to_string()),
            _ => panic!("unexpected extension method"),
        }
        Ok(Value::Null)
    }
}

pub(super) fn transport(events: Arc<Mutex<Vec<String>>>, subscribe: bool) -> Box<dyn Transport> {
    Box::new(InProcess::new(Box::new(Fixture { events, subscribe })).unwrap())
}

fn install(app: &Application, manifest: Manifest, events: Arc<Mutex<Vec<String>>>) -> Result<(), String> {
    app.install_extension(manifest, Trust::Bundled, "rev", None, transport(events, true))
}

#[test]
fn grants_are_declared_bound_to_revision_and_not_self_attested() {
    use Capability::*;
    let mut item = manifest("sample");
    assert!(registry::grants(&item, Trust::Imported, "r1", None).is_err());
    item.trust = Trust::Imported;
    item.entry.runtime = omgui_ext_api::Runtime::Js;
    item.permissions = vec![StorageExtension, SessionsRead];
    let approval = Approval { id: item.id.clone(), version: item.version.clone(), revision: "r1".into(), grants: vec![StorageExtension, SessionsRead, ExecGated] };
    assert_eq!(registry::grants(&item, item.trust, "r1", Some(&approval)).unwrap(), [Ui, StorageExtension, SessionsRead]);
    assert_eq!(registry::grants(&item, item.trust, "r2", Some(&approval)).unwrap(), [Ui, StorageExtension]);
    item.trust = Trust::Local;
    assert!(registry::grants(&item, item.trust, "r1", None).is_err());
    item.version = "2.0".into();
    assert!(registry::grants(&item, item.trust, "r1", Some(&approval)).is_err());
}

#[test]
fn aliases_collide_at_registration_and_commands_only_match_at_the_start() {
    let (_dir, app) = Application::test_local("fixture");
    install(&app, manifest("first"), Arc::default()).unwrap();
    let mut other = manifest("second");
    other.contributes.tools.clear();
    other.contributes.commands[0].name = "new".into();
    assert!(install(&app, other, Arc::default()).unwrap_err().contains("paint"));
    for (text, expected) in [("  /paint red", "draw:red"), ("DRAW x", "draw:x"), ("please draw", "please draw"), ("draw_more", "draw_more")] {
        let mut prompt = Prompt { text: text.into(), by: "user".into(), ..Default::default() };
        app.with_orchestration(|runtime| prepare_send(runtime, "mine", &mut prompt));
        assert_eq!(prompt.text, expected);
    }
    let tool = app.interop_tools().into_iter().find(|tool| tool.name == "draw_shape").unwrap();
    assert!(!tool.read_only && tool.destructive);
    let mut duplicate = manifest("second");
    duplicate.contributes.commands.clear();
    assert!(install(&app, duplicate, Arc::default()).unwrap_err().contains("draw_shape"));
}

#[test]
fn wrapped_acp_mcp_calls_are_never_auto_approved() {
    use omgui_core::DomEdit;
    use omgui_core_api::{ElementKind, Value, DecisionKind, DecisionStatus, attr};
    let (_dir, app) = Application::test_local("fixture");
    install(&app, manifest("sample"), Arc::default()).unwrap();
    let entry = app.with_orchestration(|runtime| runtime.state.interop.extensions.lookup("sample")).unwrap();
    let mut dom = Dom::new();
    let root = dom.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("mine")), (attr::TITLE, "Title".into()), (attr::NODE, "node".into()),
        (attr::HARNESS, "omp".into()), (attr::CREATED, 1_i64.into()),
    ], ""), 1).unwrap();
    let turn = dom.commit(Draft::insert(root.node, ElementKind::Turn, [(attr::STATUS, "running")], ""), 1).unwrap();
    for (tool, allowed) in [("call_mcp_tool", false), ("delegate", true)] {
        let call = dom.commit(Draft::insert(turn.node, ElementKind::Call, [(attr::TOOL, tool), (attr::STATUS, "running")], ""), 1).unwrap().node;
        if tool == "call_mcp_tool" {
            let wrapper = json!({"ServerName": "loa", "ToolName": "delegate", "Arguments": {"task": "t", "harness": "claude", "access": "read-only"}});
            dom.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], wrapper.to_string()), 1).unwrap();
        }
        let decision = dom.commit(Draft::insert(call, ElementKind::Decision, [
            (attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, Value::from(DecisionStatus::Waiting)),
        ], ""), 1).unwrap().node;
        assert_eq!(context::app_approval(&dom, dom.get(decision).unwrap(), &entry), allowed, "{tool}");
    }
}

#[test]
fn an_exec_grant_and_a_claimed_review_are_not_a_gesture() {
    let (_dir, app) = Application::test_local("fixture");
    let mut item = manifest("sample");
    item.permissions.push(Capability::ExecGated);
    install(&app, item, Arc::default()).unwrap();
    let reply = app.extension_rpc("sample", json!({
        "jsonrpc":"2.0","id":3,"method":"exec.request",
        "params":{"session":"mine","invocation":["echo","test"],"review":"claimed"}
    })).unwrap();
    assert_eq!(reply["error"]["message"], "gesture required");
    let approval = app.extension_rpc("sample", json!({
        "jsonrpc":"2.0","id":4,"method":"approval.request","params":{"session":"mine","action":{"cmd":"echo"}}
    })).unwrap();
    assert_eq!(approval["error"]["message"], "approval requires an active invocation");
}

#[test]
fn settings_are_validated_before_persisting_and_disable_stops_delivery() {
    let (_dir, app) = Application::test_local("fixture");
    let events = Arc::default();
    install(&app, manifest("sample"), Arc::clone(&events)).unwrap();
    let event = |session: &str| app.with_orchestration(|runtime| changed(runtime, session, &EventKind::DecisionAnswered));
    event("other");
    event("mine");
    let denied = app.extension_rpc("sample", json!({"jsonrpc":"2.0","id":2,"method":"storage.kv.get","params":{"key":"x"}})).unwrap();
    assert!(denied.get("error").is_some());
    assert!(app.configure_extension("sample", true, json!({"size":0})).is_err());
    app.configure_extension("sample", true, json!({"size":3})).unwrap();
    let entry = app.with_orchestration(|runtime| runtime.state.interop.extensions.lookup("sample")).unwrap();
    let (job, mut stopped) = tokio::sync::oneshot::channel();
    let (worker, mut closed) = tokio::sync::oneshot::channel();
    entry.activation.locked().jobs.insert("attempt".into(), job);
    entry.activation.locked().workers.insert("attempt".into(), worker);
    app.configure_extension("sample", false, json!({"size":3})).unwrap();
    for receiver in [&mut stopped, &mut closed] {
        assert_eq!(receiver.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed));
    }
    event("mine");
    assert_eq!(*events.locked(), ["mine", r#"{"size":3}"#, "disabled"]);
    let loaded = ConfigStore::in_dir(app.data_dir()).load().unwrap();
    assert_eq!(loaded.extensions["sample"].enabled, Some(false));
    assert_eq!(loaded.extensions["sample"].settings["size"], 3);
    assert!(!app.interop_tools().iter().any(|tool| tool.name == "draw_shape"));
}
