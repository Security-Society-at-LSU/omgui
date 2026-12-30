use super::str_at;
use omgui_harness_runtime::usage_report::{CallTokens, UsageReporter, routed_through_munch};
use serde_json::Value as Json;
use std::collections::{HashMap, HashSet};

const MUNCH_PROVIDER: &str = "munch_chatgpt";

fn proxied(provider: &str, native: &Json) -> bool {
    let config = &native["config"];
    let openai = str_at(config, "openai_base_url").filter(|_| provider == "openai");
    let custom = config.get("model_providers").and_then(|p| p.get(provider)).and_then(|p| str_at(p, "base_url"));
    [openai, custom].into_iter().flatten().any(routed_through_munch)
}

pub(super) struct Meter {
    reporter: UsageReporter,
    provider: String,
    main_thread: String,
    live: HashSet<(String, String)>,
    totals: HashMap<String, u64>,
    agent_models: HashMap<String, String>,
}

impl Meter {
    pub fn new(reporter: UsageReporter, provider: &str, main_thread: &str, native: &Json) -> Option<Self> {
        if provider == MUNCH_PROVIDER || proxied(provider, native) {
            return None;
        }
        Some(Self {
            reporter,
            provider: provider.to_owned(),
            main_thread: main_thread.to_owned(),
            live: HashSet::new(),
            totals: HashMap::new(),
            agent_models: HashMap::new(),
        })
    }

    pub fn observe(&mut self, method: &str, params: &Json, current_model: Option<&str>) {
        match method {
            "turn/started" => {
                if let Some(turn_id) = params.pointer("/turn/id").and_then(Json::as_str) {
                    let thread = str_at(params, "threadId").unwrap_or(&self.main_thread);
                    self.live.insert((thread.to_owned(), turn_id.to_owned()));
                }
            }
            "turn/completed" => {
                if let Some(turn_id) = params.pointer("/turn/id").and_then(Json::as_str) {
                    let thread = str_at(params, "threadId").unwrap_or(&self.main_thread);
                    self.live.remove(&(thread.to_owned(), turn_id.to_owned()));
                }
            }
            "item/started" => {
                let Some(item) = params.get("item") else { return };
                if str_at(item, "type") != Some("subAgentActivity") { return; }
                let (Some(agent), Some(model)) = (str_at(item, "agentThreadId"), str_at(item, "model")) else { return };
                if agent != self.main_thread && !model.is_empty() {
                    self.agent_models.insert(agent.to_owned(), model.to_owned());
                }
            }
            "thread/tokenUsage/updated" => self.record(params, current_model),
            _ => {}
        }
    }

    fn record(&mut self, params: &Json, current_model: Option<&str>) {
        let Some(turn_id) = str_at(params, "turnId") else { return };
        let thread = str_at(params, "threadId").unwrap_or(&self.main_thread);
        let Some(last) = params.pointer("/tokenUsage/last").and_then(Json::as_object) else { return };
        let Some(total) = params.pointer("/tokenUsage/total/totalTokens").and_then(Json::as_u64) else { return };
        let repeated = self.totals.insert(thread.to_owned(), total) == Some(total);
        if repeated || !self.live.contains(&(thread.to_owned(), turn_id.to_owned())) { return; }
        let count = |key| last.get(key).and_then(Json::as_u64).unwrap_or(0);
        let (cache_read, cache_write) = (count("cachedInputTokens"), count("cacheWriteInputTokens"));
        let tokens = CallTokens {
            input: count("inputTokens").saturating_sub(cache_read).saturating_sub(cache_write),
            output: count("outputTokens"),
            cache_read,
            cache_write,
        };
        if tokens == CallTokens::default() { return; }
        let model = self.agent_models.get(thread).map(String::as_str).or(current_model).unwrap_or_default();
        self.reporter.record(thread, &format!("{thread}:{total}"), &self.provider, model, tokens);
    }
}
