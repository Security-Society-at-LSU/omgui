use super::*;
use omgui_account_api::{LoginUpdate, ModelSettings};
use omgui_models::{default_model, login::ProviderKey, service::Backend};
use omgui_account_api::rpc::LogoutAccount;
use omgui_harness::testing::{FakeProcess, handshake_v2, reply};
use std::sync::Mutex;

#[derive(Default)]
struct Opener(Mutex<Vec<String>>);

impl UrlOpener for Opener {
    fn open_url(&self, url: &str) -> omgui_util_api::error::Result<()> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn the_service_logs_in_lists_models_logs_out_and_dismisses_stray_dialogs() {
    let mut script = handshake_v2();
    script.push_str("< login login\n");
    script.push_str("> {\"type\":\"extension_ui_request\",\"id\":\"u1\",\"method\":\"open_url\",\"url\":\"https://auth.example/authorize\",\"launchUrl\":\"http://127.0.0.1:9/l\"}\n");
    script.push_str("> {\"type\":\"extension_ui_request\",\"id\":\"u2\",\"method\":\"input\",\"title\":\"Paste the callback URL\"}\n< extension_ui_response\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{login}}\",\"command\":\"login\",\"success\":true}\n");
    script.push_str("< get_available_models gm\n> {\"type\":\"extension_ui_request\",\"id\":\"d1\",\"method\":\"confirm\",\"title\":\"Trust?\"}\n< extension_ui_response\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{gm}}\",\"command\":\"get_available_models\",\"success\":true,\"data\":{\"models\":[{\"id\":\"m1\",\"name\":\"M One\",\"provider\":\"gw\"}]}}\n");
    let accounts = r#"{"accounts":[{"credentialId":7,"provider":"anthropic","label":"me@example.com","detail":"Claude Max","type":"oauth","active":true}]}"#;
    script.push_str(&reply("get_logout_accounts", accounts));
    script.push_str(&reply("logout", r#"{"remainingSource":"ANTHROPIC_API_KEY"}"#));
    script.push_str(&reply("logout", "{}"));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let opener = Arc::new(Opener::default());
    let executables = BTreeMap::from([("omp".into(), fake.executable().to_owned())]);
    let parts = parts(&executables, opener.clone());
    let rpc = parts.rpc.clone();
    let backend = Backend::new(parts);
    let key = ProviderKey::new("omp", "anthropic");
    let mut updates = backend.login(key.clone());
    assert!(matches!(updates.recv().await, Some(LoginUpdate::Url { url, .. }) if url == "https://auth.example/authorize"));
    assert!(matches!(updates.recv().await, Some(LoginUpdate::Prompt { message, .. }) if message == "Paste the callback URL"));
    backend.submit_input(&key, "http://127.0.0.1:9/cb?code=1".into());
    assert_eq!(updates.recv().await, Some(LoginUpdate::Succeeded { account: None }));
    assert_eq!(updates.recv().await, None);
    assert_eq!(*opener.0.lock().unwrap(), ["https://auth.example/authorize"]);
    assert_eq!(rpc.get_available_models().await.unwrap()[0].id, "m1");
    let account = |credential_id, label: &str| LogoutAccount { credential_id, provider: "anthropic".into(), label: label.into(), detail: "Claude Max".into(), kind: "oauth".into(), active: true };
    assert_eq!(rpc.get_logout_accounts("anthropic").await.unwrap(), [account(7, "me@example.com")]);
    assert_eq!(rpc.logout("anthropic", 7).await.unwrap().as_deref(), Some("ANTHROPIC_API_KEY"));
    assert_eq!(rpc.logout("anthropic", 9).await.unwrap(), None);
    let sent = fake.received();
    assert!(sent.iter().any(|f| f["type"] == "extension_ui_response" && f["id"] == "u2" && f["value"] == "http://127.0.0.1:9/cb?code=1"));
    assert!(sent.iter().any(|f| f["type"] == "extension_ui_response" && f["id"] == "d1" && f["cancelled"] == true));
    assert!(sent.iter().any(|f| f["type"] == "logout" && f["credentialId"] == 9));
}

#[tokio::test]
async fn the_account_edits_the_default_role_without_losing_other_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "exit 64\n").unwrap();
    let config = dir.path().join("config.yml");
    std::fs::write(&config, "# keep\nmodelRoles:\n  default: old/model:low,other/model\n").unwrap();
    let launch = OmpLaunch { executable: fake.executable().to_owned().into(), cwd: None, env: vec![("PI_CODING_AGENT_DIR".into(), dir.path().as_os_str().into())] };
    let resolved = launch.resolve().await.unwrap().config();
    assert_eq!(resolved, config);
    assert_eq!(default_model::read(&resolved).unwrap(), ModelSettings { model: Some("old/model".into()), effort: Some("low".into()) });
    let after = ModelSettings { model: Some("new/model".into()), effort: Some("high".into()) };
    default_model::write(&resolved, &after).unwrap();
    assert_eq!(default_model::read(&resolved).unwrap(), after);
    let text = std::fs::read_to_string(config).unwrap();
    assert!(text.contains("# keep") && text.contains("new/model:high,other/model"));
}
