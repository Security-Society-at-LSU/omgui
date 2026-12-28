use std::collections::{BTreeMap, HashMap, HashSet};

use omgui_util_api::error::{Errc, Error, Result, fail};

use super::config::{DISABLED, ENABLED, OmpConfig, PROVIDER_ORDER, global};
use super::models_yml::{APIS, ApiKeySetting, ModelsYml, api_key};
pub use super::models_yml::{AuthMode, is_env_var_name, is_provider_id};
type RpcModel = omgui_account_api::rpc::ModelInfo<serde_json::Map<String, serde_json::Value>>;
use omgui_settings_api::selector::split_model;
use super::yaml::{Yaml, entries, ymap, ystr};

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ModelSettings {
    pub models: Vec<ModelToggle>,
    pub providers: Vec<ProviderToggle>,
    pub overrides: Vec<ModelOverride>,
    pub custom_providers: Vec<CustomProvider>,
    pub harnesses: Vec<HarnessModel>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessModel {
    pub harness: String,
    pub name: String,
    pub config_path: String,
    pub model: String,
    pub effort: String,
    pub efforts: Vec<String>,
}

pub const STALE: &str = "Changed on disk. Reload the saved configuration before editing again.";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ModelToggle { pub selector: String, pub enabled: bool }

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProviderToggle { pub id: String, pub name: String, pub enabled: bool }

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelOverride { pub selector: String, pub fields: BTreeMap<String, FieldValue> }

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum FieldValue { Text(String), Int(i64), Float(f64), Bool(bool) }

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldKind { Text, Count, Flag }

pub const OVERRIDE_FIELDS: [(&str, FieldKind); 8] = [
    ("name", FieldKind::Text),
    ("contextWindow", FieldKind::Count),
    ("maxContextWindow", FieldKind::Count),
    ("maxTokens", FieldKind::Count),
    ("reasoning", FieldKind::Flag),
    ("contextPromotionTarget", FieldKind::Text),
    ("compactionModel", FieldKind::Text),
    ("preferWebsockets", FieldKind::Flag),
];

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CustomProvider {
    pub id: String,
    pub base_url: String,
    pub api: String,
    pub auth: AuthMode,
    pub api_key: Option<ApiKeySetting>,
    pub models: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationError { pub location: String, pub message: String }

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderInput {
    pub id: String, pub base_url: String, pub api: String, pub models: Vec<String>,
    pub auth: String, pub api_key_env: String,
}

fn at(location: &str) -> impl Fn(Error) -> Vec<ValidationError> + '_ {
    move |error| vec![ValidationError { location: location.into(), message: error.message }]
}

fn pattern_matches(pattern: &str, selector: &str, id: &str) -> bool {
    let glob = |text: &str| omgui_util_api::text::wildcard_match(pattern, text);
    pattern == selector || pattern == id || (pattern.contains(['*', '?']) && (glob(selector) || (!pattern.contains('/') && glob(id))))
}

pub fn settings(config: &OmpConfig, models: &ModelsYml, available: &[RpcModel], provider_names: &HashMap<String, String>) -> ModelSettings {
    let disabled = config.globals(DISABLED);
    ModelSettings {
        models: selectors(&config.globals(ENABLED), available).map(|(selector, enabled)| ModelToggle { selector, enabled }).collect(),
        providers: provider_ids(config, available, &disabled).map(|id| ProviderToggle {
            id: id.to_owned(), name: provider_names.get(id).cloned().unwrap_or_default(), enabled: !disabled.contains(&id),
        }).collect(),
        overrides: models.providers().flat_map(|(id, provider)| entries(&provider["modelOverrides"]).map(move |(model, fields)| {
            ModelOverride { selector: format!("{id}/{model}"), fields: override_fields(fields) }
        })).collect(),
        custom_providers: models.providers().filter_map(|(id, p)| custom_provider(id, p)).collect(),
        ..Default::default()
    }
}

fn selectors<'a>(patterns: &'a [&'a str], available: &'a [RpcModel]) -> impl Iterator<Item = (String, bool)> + 'a {
    let catalog = available.iter().map(move |m| {
        let selector = m.selector();
        let enabled = patterns.is_empty() || patterns.iter().any(|p| pattern_matches(p, &selector, &m.id));
        (selector, enabled)
    });
    let extra = patterns.iter().enumerate().filter_map(move |(i, &pattern)| {
        (pattern.contains('/') && !pattern.contains(['*', '?']) && !patterns[..i].contains(&pattern)
            && !available.iter().any(|m| split_model(pattern) == Some((m.provider.as_str(), m.id.as_str())))).then_some(pattern)
    });
    catalog.chain(extra.map(|s| (s.to_owned(), true)))
}

fn provider_ids<'a>(config: &'a OmpConfig, available: &'a [RpcModel], disabled: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    let order = config.globals(PROVIDER_ORDER);
    let mut seen: HashSet<_> = order.iter().copied().collect();
    let extra = available.iter().map(|m| m.provider.as_str()).chain(disabled.iter().copied()).filter(move |id| seen.insert(*id));
    order.into_iter().chain(extra)
}

fn read_field(kind: FieldKind, value: &Yaml) -> Option<FieldValue> {
    match (kind, value) {
        (FieldKind::Text, Yaml::String(s)) => Some(FieldValue::Text(s.clone())),
        (FieldKind::Count, Yaml::Integer(n)) if *n >= 0 => Some(FieldValue::Int(*n)),
        (FieldKind::Flag, Yaml::Boolean(b)) => Some(FieldValue::Bool(*b)),
        _ => None,
    }
}

fn override_fields(fields: &Yaml) -> BTreeMap<String, FieldValue> {
    OVERRIDE_FIELDS.iter().filter_map(|&(key, kind)| Some((key.into(), read_field(kind, &fields[key])?))).collect()
}

fn custom_provider(id: &str, p: &Yaml) -> Option<CustomProvider> {
    let base_url = p["baseUrl"].as_str();
    let api = p["api"].as_str();
    let auth = p["auth"].as_str().and_then(AuthMode::parse);
    let api_key = api_key(p);
    let models: Vec<_> = p["models"].as_vec().into_iter().flatten().filter_map(|m| m["id"].as_str().map(str::to_owned)).collect();
    if base_url.is_none() && api.is_none() && auth.is_none() && api_key.is_none() && models.is_empty() && p["discovery"]["type"].as_str().is_none() {
        return None;
    }
    Some(CustomProvider {
        id: id.to_owned(), base_url: base_url.unwrap_or_default().into(), api: api.unwrap_or_default().into(),
        auth: auth.unwrap_or_default(), api_key, models,
    })
}

pub fn set_model(config: &mut OmpConfig, available: &[RpcModel], id: &str, enabled: bool) -> Result<(), Vec<ValidationError>> {
    let invalid = at("Enabled models");
    let patterns = config.globals(ENABLED);
    let matched = |pattern: &str, selector: &str| split_model(selector).is_some_and(|(_, model)| pattern_matches(pattern, selector, model));
    let kept: Vec<_> = patterns.iter().copied().filter(|p| (!p.contains('/') || p.contains(['*', '?']))
        && (enabled || !matched(p, id))).collect();
    let mut listed = Vec::new();
    let (mut found, mut any, mut all) = (false, false, true);
    for (selector, mut on) in selectors(&patterns, available) {
        if !found && selector == id {
            if on == enabled { return Ok(()); }
            on = enabled;
            found = true;
        }
        any |= on;
        all &= on;
        if on && !kept.iter().any(|p| matched(p, &selector)) { listed.push(selector); }
    }
    Errc::Conflict.reject_if(!found, STALE).map_err(&invalid)?;
    Errc::InvalidArgument.reject_if(!any, "at least one model must stay enabled").map_err(&invalid)?;
    let mut list = Vec::new();
    if !all {
        for pattern in kept.into_iter().chain(listed.iter().map(String::as_str)) {
            list.push(global(ENABLED, pattern).map_err(&invalid)?);
        }
    }
    config.retain_scoped(ENABLED, |_| false, &mut list).map_err(&invalid)?;
    config.set_list(ENABLED, list).map_err(invalid)
}

pub fn set_provider(config: &mut OmpConfig, available: &[RpcModel], id: &str, enabled: bool) -> Result<(), Vec<ValidationError>> {
    let invalid = at("Providers");
    let disabled = config.globals(DISABLED);
    let order = config.globals(PROVIDER_ORDER);
    let mut remaining: HashSet<_> = disabled.iter().copied().collect();
    Errc::Conflict.reject_if(!remaining.contains(id) && !order.contains(&id) && !available.iter().any(|m| m.provider == id), STALE).map_err(&invalid)?;
    if enabled != remaining.contains(id) { return Ok(()); }
    if enabled { remaining.remove(id); } else { remaining.insert(id); }
    let mut list = Vec::new();
    config.retain_scoped(DISABLED, |_| false, &mut list).map_err(&invalid)?;
    for provider in order.into_iter().chain(available.iter().map(|m| m.provider.as_str())).chain(disabled) {
        if remaining.remove(provider) { list.push(global(DISABLED, provider).map_err(&invalid)?); }
    }
    config.set_list(DISABLED, list).map_err(invalid)
}

fn field_yaml(key: &str, value: &FieldValue) -> Result<Yaml> {
    let Some(&(_, kind)) = OVERRIDE_FIELDS.iter().find(|(name, _)| *name == key) else {
        let names: Vec<&str> = OVERRIDE_FIELDS.iter().map(|(name, _)| *name).collect();
        return fail(Errc::InvalidArgument, format!("`{key}` is not an override field this screen edits ({})", names.join(", ")));
    };
    match (kind, value) {
        (FieldKind::Text, FieldValue::Text(s)) if !s.trim().is_empty() && !s.contains(char::is_control) => Ok(ystr(s.as_str())),
        (FieldKind::Count, FieldValue::Int(n)) if *n > 0 && *n <= 1 << 53 => Ok(Yaml::Integer(*n)),
        (FieldKind::Flag, FieldValue::Bool(b)) => Ok(Yaml::Boolean(*b)),
        (FieldKind::Text, _) => fail(Errc::InvalidArgument, format!("`{key}` is one line of text")),
        (FieldKind::Count, _) => fail(Errc::InvalidArgument, format!("`{key}` is a whole number above zero")),
        (FieldKind::Flag, _) => fail(Errc::InvalidArgument, format!("`{key}` is yes or no")),
    }
}

pub fn set_override(models: &mut ModelsYml, change: ModelOverride) -> Result<bool, Vec<ValidationError>> {
    let ModelOverride { selector, fields } = change;
    let error = |message| ValidationError { location: format!("Model overrides › {selector}"), message };
    let Some((provider, model)) = split_model(&selector).filter(|(provider, _)| is_provider_id(provider)) else {
        return Err(vec![error("write the model as provider/model".into())]);
    };
    let old = models.doc.get(&["providers", provider, "modelOverrides", model]).map(override_fields).unwrap_or_default();
    let removed = old.keys().filter(|key| !fields.contains_key(*key)).map(|key| (key, Ok(None)));
    let updated = fields.iter().filter(|(key, value)| old.get(*key) != Some(*value))
        .map(|(key, value)| (key, field_yaml(key, value).map(Some)));
    let mut errors = Vec::new();
    let mut changed = false;
    for (key, value) in removed.chain(updated) {
        let path = ["providers", provider, "modelOverrides", model, key.as_str()];
        match value.and_then(|v| models.doc.update(&path, v)) {
            Ok(edited) => changed |= edited,
            Err(e) => errors.push(error(e.message)),
        }
    }
    if errors.is_empty() { Ok(changed) } else { Err(errors) }
}

pub fn remove_custom_provider(models: &mut ModelsYml, id: &str) -> Result<bool, Vec<ValidationError>> {
    let path = ["providers", id];
    if models.doc.get(&path).and_then(|p| custom_provider(id, p)).is_none() { return Ok(false); }
    models.doc.update(&path, None).map_err(at(&format!("Custom providers › {id}")))
}

pub fn set_custom_provider(models: &mut ModelsYml, value: ProviderInput) -> Result<bool, Vec<ValidationError>> {
    let ProviderInput { id, base_url, api, models: ids, auth, api_key_env } = value;
    let location = format!("Custom providers › {id}");
    let error = |message: &str| vec![ValidationError { location: location.clone(), message: message.into() }];
    let old = models.doc.get(&["providers", &id]).and_then(|p| custom_provider(&id, p));
    if auth != "apiKey" && !api_key_env.is_empty() { return Err(error("API key variable requires API key authentication")); }
    let (auth, api_key) = if auth == "keep" {
        let current = old.as_ref().ok_or_else(|| error(STALE))?;
        (current.auth, current.api_key.clone())
    } else {
        let auth = AuthMode::parse(&auth).ok_or_else(|| error("Choose None, API key or OAuth for authentication"))?;
        (auth, (auth == AuthMode::ApiKey).then_some(ApiKeySetting::EnvVar(api_key_env)))
    };
    let new = CustomProvider { id, base_url, api, models: ids, auth, api_key };
    if old.as_ref() == Some(&new) { return Ok(false); }
    write_custom_provider(models, old.as_ref(), &new).map_err(at(&location))?;
    Ok(true)
}

fn write_custom_provider(models: &mut ModelsYml, old: Option<&CustomProvider>, new: &CustomProvider) -> Result<()> {
    let invalid = Errc::InvalidArgument;
    let changed = |f: fn(&CustomProvider) -> &str| old.is_none_or(|old| f(old) != f(new));
    let text = |s: &str| (!s.is_empty()).then(|| ystr(s));
    invalid.reject_if(!is_provider_id(&new.id), "a provider id is letters, digits, `-`, `_` or `.`")?;
    let mut edits: Vec<(&str, Option<Yaml>)> = Vec::new();
    if changed(|p| &p.base_url) {
        invalid.reject_if(!new.base_url.is_empty() && !omgui_util_api::text::is_http_url(&new.base_url),
            "the base URL must be an http or https URL")?;
        edits.push(("baseUrl", text(&new.base_url)));
    }
    if changed(|p| &p.api) {
        if !new.api.is_empty() && !APIS.contains(&new.api.as_str()) {
            return fail(invalid, format!("`{}` is not an api omp knows", new.api));
        }
        edits.push(("api", text(&new.api)));
    }
    invalid.reject_if(new.auth == AuthMode::ApiKey && new.api_key.is_none() && !new.models.is_empty(),
        "API key: enter an environment variable name such as LOCAL_API_KEY, or choose None or OAuth")?;
    if old.and_then(|p| p.api_key.as_ref()) != new.api_key.as_ref() {
        let key = match &new.api_key {
            Some(ApiKeySetting::EnvVar(name)) if new.auth == AuthMode::ApiKey && is_env_var_name(name) => Some(ystr(name.as_str())),
            None => None,
            _ => return fail(invalid, "API key: enter only an environment variable name such as LOCAL_API_KEY, never a secret"),
        };
        edits.push(("apiKey", key));
    }
    if old.map_or(AuthMode::ApiKey, |p| p.auth) != new.auth {
        edits.push(("auth", Some(ystr(new.auth.as_str()))));
    }
    if old.is_none_or(|old| old.models != new.models) {
        invalid.reject_if(new.models.iter().any(|m| m.trim().is_empty() || m.contains(char::is_control)),
            "model ids must not be empty")?;
        let entries = models.doc.get(&["providers", new.id.as_str(), "models"]).and_then(Yaml::as_vec);
        let kept: HashMap<_, _> = entries.into_iter().flatten().rev().filter_map(|m| Some((m["id"].as_str()?, m))).collect();
        let list = new.models.iter().map(|id| kept.get(id.as_str()).copied().cloned().unwrap_or_else(|| ymap([("id", ystr(id.as_str()))])));
        edits.push(("models", (!new.models.is_empty()).then(|| Yaml::Array(list.collect()))));
    }
    let mut doc = models.doc.clone();
    for (key, value) in edits {
        doc.update(&["providers", new.id.as_str(), key], value)?;
    }
    models.doc = doc;
    Ok(())
}

#[cfg(test)]
mod tests;
