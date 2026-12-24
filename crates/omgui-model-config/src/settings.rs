use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;

use omgui_util_api::error::{Errc, Result, fail};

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section { All, Models, Providers, Overrides, CustomProviders, Harnesses }

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ModelToggle { pub selector: String, pub enabled: bool }

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProviderToggle { pub id: String, pub name: String, pub enabled: bool }

#[derive(Clone, Debug, PartialEq)]
pub struct ModelOverride { pub selector: String, pub fields: Vec<OverrideField> }

#[derive(Clone, Debug, PartialEq)]
pub struct OverrideField { pub key: String, pub value: FieldValue }

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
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

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Edited { pub config: bool, pub models: bool }

fn error(location: &str, message: impl Display) -> ValidationError {
    ValidationError { location: location.into(), message: message.to_string() }
}

fn tried(errors: &mut Vec<ValidationError>, location: &str, edit: Result<bool>) -> bool {
    edit.unwrap_or_else(|e| {
        errors.push(error(location, e));
        false
    })
}

fn pattern_matches(pattern: &str, selector: &str, id: &str) -> bool {
    let glob = |text: &str| omgui_util_api::text::wildcard_match(pattern, text);
    pattern == selector || pattern == id || (pattern.contains(['*', '?']) && (glob(selector) || (!pattern.contains('/') && glob(id))))
}

pub fn settings(config: &OmpConfig, models: &ModelsYml, available: &[RpcModel], provider_names: &HashMap<String, String>, section: Section) -> ModelSettings {
    let include = |part| section == Section::All || section == part;
    ModelSettings {
        models: if include(Section::Models) { model_toggles(config, available) } else { Vec::new() },
        providers: if include(Section::Providers) { provider_toggles(config, available, provider_names) } else { Vec::new() },
        overrides: if include(Section::Overrides) { overrides(models) } else { Vec::new() },
        custom_providers: if include(Section::CustomProviders) { custom_providers(models) } else { Vec::new() },
        ..Default::default()
    }
}

fn model_toggles(config: &OmpConfig, available: &[RpcModel]) -> Vec<ModelToggle> {
    let patterns = config.globals(ENABLED);
    let mut toggles: Vec<_> = available.iter().map(|m| {
        let selector = m.selector();
        let enabled = patterns.is_empty() || patterns.iter().any(|p| pattern_matches(p, &selector, &m.id));
        ModelToggle { selector, enabled }
    }).collect();
    for pattern in &patterns {
        if pattern.contains('/') && !pattern.contains(['*', '?']) && !toggles.iter().any(|t| t.selector == *pattern) {
            toggles.push(ModelToggle { selector: (*pattern).to_owned(), enabled: true });
        }
    }
    toggles
}

fn provider_toggles(config: &OmpConfig, available: &[RpcModel], provider_names: &HashMap<String, String>) -> Vec<ProviderToggle> {
    let disabled = config.globals(DISABLED);
    let order = config.globals(PROVIDER_ORDER);
    let mut seen: HashSet<_> = order.iter().copied().collect();
    let extra = available.iter().map(|m| m.provider.as_str()).chain(disabled.iter().copied()).filter(|id| seen.insert(*id));
    order.into_iter().chain(extra).map(|id| ProviderToggle {
        id: id.to_owned(), name: provider_names.get(id).cloned().unwrap_or_default(), enabled: !disabled.contains(&id),
    }).collect()
}

fn read_field(kind: FieldKind, value: &Yaml) -> Option<FieldValue> {
    match (kind, value) {
        (FieldKind::Text, Yaml::String(s)) => Some(FieldValue::Text(s.clone())),
        (FieldKind::Count, Yaml::Integer(n)) if *n >= 0 => Some(FieldValue::Int(*n)),
        (FieldKind::Flag, Yaml::Boolean(b)) => Some(FieldValue::Bool(*b)),
        _ => None,
    }
}

fn overrides(models: &ModelsYml) -> Vec<ModelOverride> {
    models.providers().flat_map(|(id, provider)| {
        entries(&provider["modelOverrides"]).map(move |(model, fields)| {
            let fields = OVERRIDE_FIELDS.iter().filter_map(|&(key, kind)| Some(OverrideField { key: key.into(), value: read_field(kind, &fields[key])? }));
            ModelOverride { selector: format!("{id}/{model}"), fields: fields.collect() }
        })
    }).collect()
}

fn custom_providers(models: &ModelsYml) -> Vec<CustomProvider> {
    models.providers().filter_map(|(id, p)| {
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
    }).collect()
}

pub fn apply_settings(config: &mut OmpConfig, models: &mut ModelsYml, before: &ModelSettings, after: &ModelSettings) -> Result<Edited, Vec<ValidationError>> {
    let mut errors = Vec::new();
    let e = &mut errors;
    let config_edited = (before.models != after.models && tried(e, "Enabled models", apply_enabled_models(config, &after.models)))
        | (before.providers != after.providers && tried(e, "Providers", apply_providers(config, &before.providers, &after.providers)));
    let models_edited = apply_custom_providers(models, &before.custom_providers, &after.custom_providers, e)
        | (before.overrides != after.overrides && apply_overrides(models, &before.overrides, &after.overrides, e));
    if errors.is_empty() { Ok(Edited { config: config_edited, models: models_edited }) } else { Err(errors) }
}

fn apply_enabled_models(config: &mut OmpConfig, toggles: &[ModelToggle]) -> Result<bool> {
    Errc::InvalidArgument.reject_if(!toggles.iter().any(|t| t.enabled),
        "at least one model must stay enabled")?;
    let mut list = Vec::new();
    if toggles.iter().any(|t| !t.enabled) {
        let matched = |pattern: &str, t: &ModelToggle| split_model(&t.selector).is_some_and(|(_, id)| pattern_matches(pattern, &t.selector, id));
        let mut kept = config.globals(ENABLED);
        kept.retain(|p| !toggles.iter().any(|t| t.selector == *p || (!t.enabled && matched(p, t))));
        let listed = toggles.iter().filter(|t| t.enabled && !kept.iter().any(|p| matched(p, t))).map(|t| t.selector.as_str());
        for pattern in kept.iter().copied().chain(listed) {
            list.push(global(ENABLED, pattern)?);
        }
    }
    config.retain_scoped(ENABLED, |_| false, &mut list)?;
    config.set_list(ENABLED, list)?;
    Ok(true)
}

fn apply_providers(config: &mut OmpConfig, before: &[ProviderToggle], after: &[ProviderToggle]) -> Result<bool> {
    fn disabled(list: &[ProviderToggle]) -> Vec<&str> {
        let mut ids: Vec<_> = list.iter().filter(|p| !p.enabled).map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        ids
    }
    let reordered = before.iter().map(|p| &p.id).ne(after.iter().map(|p| &p.id));
    if reordered {
        config.set_provider_order(after.iter().map(|p| &p.id))?;
    }
    let toggled = disabled(before) != disabled(after);
    if toggled {
        let mut list = Vec::new();
        config.retain_scoped(DISABLED, |id| !after.iter().any(|p| p.id == id), &mut list)?;
        for provider in after.iter().filter(|p| !p.enabled) {
            list.push(global(DISABLED, &provider.id)?);
        }
        config.set_list(DISABLED, list)?;
    }
    Ok(reordered || toggled)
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

fn apply_overrides(models: &mut ModelsYml, before: &[ModelOverride], after: &[ModelOverride], errors: &mut Vec<ValidationError>) -> bool {
    fn fields(list: &[ModelOverride]) -> BTreeMap<&str, &[OverrideField]> {
        list.iter().map(|o| (o.selector.as_str(), o.fields.as_slice())).collect()
    }
    let (old, new) = (fields(before), fields(after));
    let updated = old.iter().map(|(&s, &fields)| (s, Some(fields), new.get(s).copied()));
    let added = new.iter().filter(|(s, _)| !old.contains_key(*s)).map(|(&s, &fields)| (s, None, Some(fields)));
    let mut changed = false;
    for (selector, old_fields, new_fields) in updated.chain(added).filter(|(_, a, b)| a != b) {
        let at = format!("Model overrides › {selector}");
        let Some((provider, model)) = split_model(selector).filter(|(provider, _)| is_provider_id(provider)) else {
            errors.push(error(&at, "write the model as provider/model"));
            continue;
        };
        let old = old_fields.unwrap_or_default();
        let new = new_fields.unwrap_or_default();
        let removed = OVERRIDE_FIELDS.iter().filter_map(|&(key, _)| {
            (old.iter().any(|f| f.key == key) && !new.iter().any(|f| f.key == key)).then_some((key, Ok(None)))
        });
        let updated = new.iter().filter(|f| !old.contains(f)).map(|f| (f.key.as_str(), field_yaml(&f.key, &f.value).map(Some)));
        for (key, value) in removed.chain(updated) {
            let path = ["providers", provider, "modelOverrides", model, key];
            changed |= tried(errors, &at, value.and_then(|v| models.doc.update(&path, v)));
        }
    }
    changed
}

fn apply_custom_providers(models: &mut ModelsYml, before: &[CustomProvider], after: &[CustomProvider], errors: &mut Vec<ValidationError>) -> bool {
    let mut changed = false;
    for old in before.iter().filter(|old| !after.iter().any(|new| new.id == old.id)) {
        changed |= tried(errors, &format!("Custom providers › {}", old.id), models.doc.update(&["providers", old.id.as_str()], None));
    }
    for new in after {
        let old = before.iter().find(|old| old.id == new.id);
        if old != Some(new) {
            changed |= tried(errors, &format!("Custom providers › {}", new.id), write_custom_provider(models, old, new).map(|()| true));
        }
    }
    changed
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
