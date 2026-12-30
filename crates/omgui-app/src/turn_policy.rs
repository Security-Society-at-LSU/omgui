use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use omgui_bus::SessionWriter;
use omgui_harness_api::{ContextDelivery, Feature, Prompt};
use omgui_harness_runtime::{HarnessSession, SessionConfig};
use omgui_core_api::{Dom, attr};
use omgui_core_api::NodeId;
use omgui_journal::commands::{latest_omp_commands, latest_acp_commands};
use omgui_projects::Summarizers;
use omgui_session::hooks::{self, Advisor, SMALL_MODEL, TurnHooks};
use omgui_settings::app::SessionHook;
use omgui_util_api::LockExt;

use crate::{AppEvent, Application};

#[derive(Default)]
pub(super) struct TurnPolicy {
    pub(super) hooks: TurnHooks,
    epoch: u64,
    latest_review: Option<NodeId>,
    reported_failure: bool,
}

impl Application {
    pub fn configure_session_services(&self, home: PathBuf, summarizers: Summarizers) {
        *self.0.session_services.locked() = Some((home, summarizers));
    }

    fn rules(&self, cwd: &Path) -> Option<String> {
        let home = self.0.session_services.locked().as_ref().map(|(home, _)| home.clone());
        let home = home.or_else(omgui_exec::paths::home).unwrap_or_default();
        hooks::rules_context(&hooks::discover_rules(cwd, &home))
    }

    fn enabled_hooks(&self, harness: &str) -> impl Fn(SessionHook) -> bool {
        let settings = self.adapter(harness).filter(|adapter| !adapter.capabilities().has(Feature::AdvisorRules))
            .and_then(|_| self.config().load_shared().ok());
        move |hook| settings.as_ref().is_some_and(|settings| settings.interop.hook(harness, hook))
    }

    pub(super) fn create_turn_hooks(&self, harness: &str, config: &mut SessionConfig) -> TurnHooks {
        if config.delegated_access.is_none() && harness != "opencode"
            && self.adapter(harness).is_some_and(|adapter| adapter.capabilities().context_delivery.contains(&ContextDelivery::SystemPrompt))
            && self.enabled_hooks(harness)(SessionHook::Rules)
            && let Some(rules) = self.rules(&config.cwd)
        {
            return TurnHooks::start(config, rules);
        }
        TurnHooks::default()
    }

    pub(super) fn before_turn(&self, running: &dyn HarnessSession, dom: &SessionWriter, policy: &Mutex<TurnPolicy>, prompt: &mut Prompt) {
        let (delegated, cwd, native) = dom.with_dom(|dom| {
            let root = dom.root();
            (root.is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()),
                root.and_then(|root| root.str_attr(attr::CWD)).map(PathBuf::from), native_command(dom, &prompt.text))
        });
        if delegated || native { return; }
        let enabled = self.enabled_hooks(running.harness());
        let rules = enabled(SessionHook::Rules).then(|| cwd.as_deref().and_then(|cwd| self.rules(cwd)));
        policy.locked().hooks.before_turn(rules, enabled(SessionHook::Advisor), &mut prompt.text);
    }

    pub(super) fn observe_advisor(&self, id: &str, running: &Arc<dyn HarnessSession>, writer: &Arc<SessionWriter>, turn: NodeId) {
        let harness = running.harness();
        let enabled = self.enabled_hooks(harness);
        if !enabled(SessionHook::Advisor) { return; }
        let Some(policy) = self.turn_policy(id, running) else { return; };
        let (epoch, review) = {
            let mut state = policy.locked();
            if state.latest_review == Some(turn) { return; }
            let rules = state.hooks.rules().filter(|_| enabled(SessionHook::Rules));
            let Some(review) = writer.with_dom(|dom| {
                if dom.root()?.attr(attr::DELEGATED_ACCESS).is_some() { return None; }
                Advisor::prepare(dom, turn, rules)
            }) else { return; };
            state.latest_review = Some(turn);
            (state.epoch, review)
        };
        let client = self.0.session_services.locked().as_ref().map(|(_, client)| client.clone());
        let model = client.map_or_else(|| self.small_model(), |client| client(Some(SMALL_MODEL)).0);
        let app = Arc::downgrade(&self.0);
        let writer = Arc::downgrade(writer);
        let running = Arc::downgrade(running);
        let id = id.to_owned();
        tokio::spawn(async move {
            let result = review.review(model).await;
            let (Some(app), Some(writer), Some(running)) = (app.upgrade().map(Application), writer.upgrade(), running.upgrade()) else { return; };
            let Some(current) = app.turn_policy(&id, &running) else { return; };
            if !Arc::ptr_eq(&current, &policy) || !app.enabled_hooks(harness)(SessionHook::Advisor) { return; }
            let mut state = current.locked();
            if state.epoch != epoch { return; }
            let Some(latest) = writer.with_dom(|dom| {
                dom.get(turn)?;
                Some(dom.turns().next_back().is_some_and(|last| last.id == turn))
            }) else { return };
            let message = match result {
                Ok(Some(note)) => {
                    let error = hooks::record_note(writer.as_ref(), turn, &note).err();
                    if latest { state.hooks.advise(note); }
                    error.map(|error| format!("Can't record the advisor's note: {error}"))
                }
                Err(error) if !std::mem::replace(&mut state.reported_failure, true) => Some(format!("The advisor failed: {error}")),
                _ => None,
            };
            if let Some(message) = message { app.publish(AppEvent::Problem { session: id, message }); }
        });
    }

    pub(super) fn clear_rewound_notes(&self, id: &str, running: &Arc<dyn HarnessSession>) {
        if let Some(policy) = self.turn_policy(id, running) {
            let mut policy = policy.locked();
            policy.epoch += 1;
            policy.hooks.clear_note();
        }
    }
}

pub(crate) fn native_command(dom: &Dom, text: &str) -> bool {
    let Some(name) = text.trim_start().strip_prefix('/').and_then(|text| text.split_whitespace().next()) else { return false; };
    let Some(protocol) = dom.root().and_then(|root| root.str_attr(attr::HARNESS)) else { return false; };
    let omp = protocol == omgui_harness_omp::HARNESS;
    let commands = if omp {
        latest_omp_commands(dom, omgui_core_api::DOCUMENT)
    } else if protocol == crate::acp::BACKEND.id || protocol == omgui_harness_antigravity::HARNESS {
        latest_acp_commands(dom)
    } else {
        return false;
    };
    commands.is_some_and(|list| list.iter().any(|command| command["name"] == name
        || omp && command["aliases"].as_array().is_some_and(|aliases| aliases.iter().any(|alias| alias == name))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core_api::writer::DomWriter;
    use omgui_core::MemorySink;
    use omgui_harness_omp::HARNESS;
    use omgui_journal::commands::COMMANDS;
    use crate::acp;
    use serde_json::json;

    #[test]
    fn native_command_matches_exact_names_and_aliases_from_the_latest_advertisement() {
        let (sink, root) = command_fixture(HARNESS);
        let writer = DomWriter::new(&sink);
        let native = |text| sink.with_dom(|dom| native_command(dom, text));
        writer.ext(root, HARNESS, COMMANDS, json!({"commands":[
            {"name":"skill:docs/write","aliases":["write-docs"]}, {"aliases":["legacy"]}
        ]})).unwrap();
        for text in ["  /skill:docs/write here", "/write-docs", "/legacy"] {
            assert!(native(text), "{text}");
        }
        for text in ["write-docs", "/WRITE-DOCS", "/write-docs-extra", "/"] {
            assert!(!native(text), "{text}");
        }
        writer.ext(root, "acp", COMMANDS, json!({"commands":[{"name":"write-docs"}]})).unwrap();
        assert!(!native("/write-docs"));
        writer.ext(root, HARNESS, COMMANDS, json!({"availableCommands":[{"name":"write-docs"}]})).unwrap();
        assert!(native("/write-docs"));
        writer.ext(root, HARNESS, COMMANDS, json!({"commands": [], "availableCommands":[{"name":"write-docs"}]})).unwrap();
        assert!(!native("/write-docs"));
    }

    fn command_fixture(harness: &str) -> (MemorySink, NodeId) {
        let sink = MemorySink::new();
        let writer = DomWriter::new(&sink);
        let root = writer.commit(crate::tests::session_root("local", harness, "fixture", 1, [])).unwrap();
        (sink, root)
    }

    #[tokio::test]
    async fn an_advertised_acp_slash_command_keeps_its_leading_slash() {
        for harness in [acp::BACKEND.id, omgui_harness_antigravity::HARNESS] {
            let dir = tempfile::tempdir().unwrap();
            let (home, cwd) = (dir.path().join("home"), dir.path().join("project"));
            let rule = cwd.join(".omp/rules/style.md");
            std::fs::create_dir_all(rule.parent().unwrap()).unwrap();
            std::fs::write(&rule, "---\nalwaysApply: true\n---\nUse tabs").unwrap();
            let adapter = omgui_harness::testing::ScriptedAdapter::new(harness);
            let app = Application::open_local(dir.path().into(), omgui_bus_api::NodeKey([1; 32]), "local".into()).unwrap();
            app.register_adapter(Arc::new(adapter.clone()), &[]);
            app.configure_session_services(home, Arc::new(|_| (Arc::new(|_, _| Box::pin(async { Ok(String::new()) })), None)));
            app.config().edit(|cfg| cfg.set_session_hook(harness, SessionHook::Rules, true)).unwrap();
            let live = app.library().create("local").unwrap();
            let config = SessionConfig { session_id: "local".into(), node: "local".into(), cwd, ..Default::default() };
            let running = omgui_harness_runtime::Adapter::start(&adapter, config, live.writer.clone()).await.unwrap();
            let root = live.writer.with_dom(|dom| dom.root().unwrap().id);
            let writer = DomWriter::new(live.writer.as_ref());
            let native = |text| live.writer.with_dom(|dom| native_command(dom, text));
            writer.ext(root, acp::BACKEND.id, COMMANDS, json!({"availableCommands":[
                {"name":"modern-web-guidance","description":"Modern web guidance"}
            ]})).unwrap();
            assert!(native("/modern-web-guidance"), "{harness}");
            assert!(native("  /modern-web-guidance extra"), "{harness}");
            for text in ["/modern", "/MODERN-WEB-GUIDANCE", "/guidance", "modern-web-guidance"] {
                assert!(!native(text), "{harness} {text}");
            }

            let policy = Mutex::new(TurnPolicy::default());
            let send = |text: &str| {
                let mut prompt = Prompt { text: text.to_owned(), ..Default::default() };
                app.before_turn(running.as_ref(), &live.writer, &policy, &mut prompt);
                prompt.text
            };
            assert_eq!(send("/modern-web-guidance"), "/modern-web-guidance", "{harness}");
            let non_native = send("/modern");
            assert!(non_native.starts_with("[Project rules]\n") && non_native.contains("Use tabs") && non_native.ends_with("\n\n/modern"), "{harness}: {non_native}");

            writer.ext(root, acp::BACKEND.id, COMMANDS, json!({"availableCommands":[]})).unwrap();
            assert!(!native("/modern-web-guidance"), "{harness}: a removed command is not native");
        }
    }
}
