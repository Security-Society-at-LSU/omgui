use omgui_harness_runtime::usage_report::{CallTokens, UsageReporter, routed_through_munch};
use serde_json::Value as Json;
use std::collections::{BTreeMap, HashMap, HashSet};

pub(crate) struct Meter {
    reporter: UsageReporter,
    proxied: HashSet<String>,
    proxied_env: Vec<String>,
    recorded: HashSet<String>,
    sub_agents: HashSet<String>,
    models: HashMap<(String, String), (String, String)>,
}

pub(crate) fn proxied_providers(response: &Json) -> HashSet<String> {
    response.get("providers")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|provider| Some((provider.get("id")?.as_str()?, provider)))
        .flat_map(|(id, provider)| {
            let whole = proxied_url(provider, "/options/baseURL").then(|| id.to_owned());
            let models = provider.get("models").and_then(Json::as_object).into_iter().flatten();
            whole.into_iter().chain(models.filter(|(_, model)| proxied_url(model, "/api/url")).map(move |(model, _)| format!("{id}/{model}")))
        })
        .collect()
}

fn proxied_url(value: &Json, path: &str) -> bool {
    value.pointer(path).and_then(Json::as_str).is_some_and(routed_through_munch)
}

fn provider_env_prefix(provider: &str) -> String {
    let mut prefix = String::with_capacity(provider.len() + 1);
    for ch in provider.chars() {
        if ch.is_alphanumeric() {
            prefix.extend(ch.to_uppercase());
        } else {
            prefix.push('_');
        }
    }
    prefix.push('_');
    prefix
}

fn collect_proxied_env(config_env: &BTreeMap<String, String>) -> Vec<String> {
    let mut vars: HashMap<String, String> = std::env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.into_string().ok()?;
            if !key.ends_with("BASE_URL") {
                return None;
            }
            let value = value.into_string().ok()?;
            Some((key, value))
        })
        .collect();
    for (key, value) in config_env {
        if key.ends_with("BASE_URL") {
            vars.insert(key.clone(), value.clone());
        }
    }
    vars.into_iter()
        .filter(|(_, value)| routed_through_munch(value))
        .map(|(key, _)| key)
        .collect()
}

fn count(part: &Json, ptr: &str) -> u64 {
    let Some(value) = part.pointer(ptr) else { return 0 };
    value.as_u64()
        .or_else(|| value.as_f64().filter(|f| f.is_finite() && *f >= 0.0 && f.fract() == 0.0).map(|f| f as u64))
        .unwrap_or(0)
}

impl Meter {
    pub(crate) fn new(reporter: UsageReporter, proxied: HashSet<String>, launch_env: Option<&BTreeMap<String, String>>) -> Self {
        Self {
            reporter,
            proxied,
            proxied_env: launch_env.map(collect_proxied_env).unwrap_or_default(),
            recorded: HashSet::new(),
            sub_agents: HashSet::new(),
            models: HashMap::new(),
        }
    }

    pub(crate) fn adopt(&mut self, session: &str) { self.sub_agents.insert(session.to_owned()); }

    pub(crate) fn adopted(&self, session: &str) -> bool { self.sub_agents.contains(session) }

    pub(crate) fn remember_message(&mut self, session: &str, id: &str, info: &Json) {
        if session.is_empty() || id.is_empty() || info["role"] == "user" {
            return;
        }
        if let (Some(provider), Some(model)) = (info.get("providerID").and_then(Json::as_str), info.get("modelID").and_then(Json::as_str))
            && !provider.is_empty() && !model.is_empty()
        {
            self.models.insert((session.to_owned(), id.to_owned()), (provider.to_owned(), model.to_owned()));
        }
    }

    pub(crate) fn remember_child_message(&mut self, session: &str, info: &Json) {
        if info["role"] == "assistant" && let Some(id) = info.get("id").and_then(Json::as_str) {
            self.remember_message(session, id, info);
        }
    }

    fn is_proxied(&self, provider: &str, model: &str) -> bool {
        if self.proxied.contains(provider) || self.proxied.contains(&format!("{provider}/{model}")) {
            return true;
        }
        let prefix = provider_env_prefix(provider);
        self.proxied_env.iter().any(|name| name.starts_with(&prefix))
    }

    pub(crate) fn record_step(&mut self, owner_session: &str, report_session: &str, id: &str, message: &str, part: &Json, fallback: Option<&str>) {
        if report_session.is_empty() || id.is_empty() || self.recorded.contains(id) {
            return;
        }
        let model = self.models.get(&(owner_session.to_owned(), message.to_owned()))
            .map(|(provider, model)| (provider.as_str(), model.as_str()))
            .or_else(|| fallback.and_then(|value| value.split_once('/')));
        let Some((provider, model)) = model.filter(|(provider, model)| !provider.is_empty() && !model.is_empty()) else {
            return;
        };
        if self.is_proxied(provider, model) || !self.recorded.insert(id.to_owned()) {
            return;
        }
        let tokens = CallTokens {
            input: count(part, "/tokens/input"),
            output: count(part, "/tokens/output").saturating_add(count(part, "/tokens/reasoning")),
            cache_read: count(part, "/tokens/cache/read"),
            cache_write: count(part, "/tokens/cache/write"),
        };
        self.reporter.record(report_session, id, provider, model, tokens);
    }
}
