use omgui_util_api::error::Result;
use omgui_fs::Snapshot;

use omgui_settings_api::validation::SettingsValidator;
use omgui_settings_api::selector::invalid;
use omgui_settings_api::selector::{Selector, validate_role_name};
use super::yaml::{Yaml, YamlFile, items, to_json, ymap, ystr, ystrs};

const KIND_ROLES: [&str; 5] = ["image", "web", "speech", "dictation", "judge"];
const PATH_KEYS: [&str; 4] = ["path", "paths", "pathPrefix", "pathPrefixes"];
const VALUE_KEYS: [&str; 5] = ["models", "providers", "values", "items", "patterns"];
pub(super) const PROVIDER_ORDER: &str = "modelProviderOrder";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleAssignment { pub role: String, pub candidates: Vec<Selector> }

pub(super) const ENABLED: &str = "enabledModels";
pub(super) const DISABLED: &str = "disabledProviders";

pub type OmpConfig = YamlFile<Vec<String>>;

impl OmpConfig {
    pub(super) fn roles_from_snapshot(snapshot: Snapshot) -> Result<(Vec<RoleAssignment>, Snapshot)> {
        let config = Self::from_snapshot(snapshot)?;
        config.snapshot.ensure_current()?;
        Ok((config.model_roles()?, config.snapshot))
    }

    pub async fn validate(&self, validator: &dyn SettingsValidator<serde_json::Value>) -> Result<()> {
        let expected: Vec<_> = self.touched.iter().map(|key| {
            let value = self.doc.get(&key.split('.').collect::<Vec<_>>());
            (key.clone(), value.map_or(serde_json::Value::Null, to_json))
        }).collect();
        validator.check_config(self.doc.text(), &expected).await
    }

    pub fn is_edited(&self) -> bool { !self.touched.is_empty() }

    fn put(&mut self, path: &[&str], value: Option<Yaml>) -> Result<bool> {
        let changed = self.doc.update(path, value)?;
        let key = if path.starts_with(&["retry", "fallbackChains"]) { "retry.fallbackChains" } else { path[0] };
        if changed && !self.touched.iter().any(|s| s == key) {
            self.touched.push(key.to_owned());
        }
        Ok(changed)
    }

    pub fn model_roles(&self) -> Result<Vec<RoleAssignment>> {
        self.doc.entries(&["modelRoles"])
            .filter_map(|(role, value)| Some((role, value.as_str()?)))
            .map(|(role, value)| {
                let candidates = value.split(',').filter(|s| !s.trim().is_empty()).map(Selector::parse).collect::<Result<_>>()?;
                Ok(RoleAssignment { role: role.to_owned(), candidates })
            })
            .collect()
    }

    pub fn model_role(&self, role: &str) -> Result<Option<RoleAssignment>> {
        Ok(self.model_roles()?.into_iter().find(|r| r.role == role))
    }

    pub fn set_model_role(&mut self, role: &str, candidates: &[Selector]) -> Result<()> {
        validate_role_name(role)?;
        if candidates.is_empty() {
            return Err(invalid("modelRoles", "a role needs at least one model; clear it instead"));
        }
        for c in candidates {
            c.validate()?;
            if KIND_ROLES.contains(&role) && c.thinking().is_some() {
                return Err(invalid("modelRoles", format!("`{role}` selects a runner and takes no thinking suffix")));
            }
        }
        let value = candidates.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
        self.put(&["modelRoles", role], Some(ystr(value))).map(drop)
    }

    pub fn clear_model_role(&mut self, role: &str) -> Result<bool> {
        self.put(&["modelRoles", role], None)
    }

    pub fn role_names(&self) -> impl Iterator<Item = &str> {
        self.doc.entries(&["modelRoles"]).chain(self.doc.entries(&["retry", "fallbackChains"])).map(|(role, _)| role)
    }

    pub fn editable_candidates(&self, role: &str) -> Result<Vec<Selector>> {
        match self.doc.get(&["modelRoles", role]) {
            None => Ok(Vec::new()),
            Some(Yaml::String(value)) => value.split(',').map(Selector::parse).collect(),
            Some(_) => Err(invalid("modelRoles", "expected a string of model selectors")),
        }
    }

    pub fn editable_fallbacks(&self, role: &str) -> Result<Vec<Selector>> {
        let Some(value) = self.doc.get(&["retry", "fallbackChains", role]) else { return Ok(Vec::new()) };
        items(value).iter().map(|item| {
            Selector::parse(item.as_str().ok_or_else(|| invalid("retry.fallbackChains", "expected a model selector string"))?)
        }).collect()
    }

    pub fn fallback_chain(&self, role: &str) -> Result<Option<Vec<Selector>>> {
        self.doc.strings(&["retry", "fallbackChains", role])
            .map(|values| values.map(Selector::parse).collect()).transpose()
    }

    pub fn set_fallback_chain(&mut self, role: &str, fallbacks: &[Selector]) -> Result<()> {
        validate_role_name(role)?;
        fallbacks.iter().try_for_each(Selector::validate)?;
        self.put(&["retry", "fallbackChains", role], Some(ystrs(fallbacks.iter().map(ToString::to_string)))).map(drop)
    }

    pub fn clear_fallback_chain(&mut self, role: &str) -> Result<bool> {
        self.put(&["retry", "fallbackChains", role], None)
    }

    fn list(&self, key: &str) -> &[Yaml] {
        self.doc.get(&[key]).and_then(Yaml::as_vec).map_or(&[], Vec::as_slice)
    }

    pub(super) fn globals(&self, key: &str) -> Vec<&str> {
        self.list(key).iter().filter_map(Yaml::as_str).collect()
    }

    pub(super) fn retain_scoped(&self, key: &str, keep: impl Fn(&str) -> bool, out: &mut Vec<Yaml>) -> Result<()> {
        for entry in self.list(key) {
            if let Some(value) = entry.as_str().filter(|s| keep(s)) {
                out.push(global(key, value)?);
            }
            let Some(map) = entry.as_hash() else { continue };
            let strings = |keys: &[&str]| -> Vec<&str> {
                keys.iter().filter_map(|key| map.get(&ystr(*key))).flat_map(items).filter_map(Yaml::as_str).collect()
            };
            let (paths, values) = (strings(&PATH_KEYS), strings(&VALUE_KEYS));
            if paths.is_empty() || values.is_empty() { continue; }
            paths.iter().chain(&values).try_for_each(|s| check_value(key, s))?;
            let path = match paths.as_slice() {
                [one] => ("path", ystr(*one)),
                _ => ("paths", ystrs(paths)),
            };
            let value_key = if key == ENABLED { "models" } else { "providers" };
            out.push(ymap([path, (value_key, ystrs(values))]));
        }
        Ok(())
    }

    pub(super) fn set_list(&mut self, key: &str, entries: Vec<Yaml>) -> Result<()> {
        self.put(&[key], (!entries.is_empty()).then_some(Yaml::Array(entries))).map(drop)
    }

    pub fn set_provider_order(&mut self, providers: &[String]) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for value in providers {
            check_value(PROVIDER_ORDER, value)?;
            if !seen.insert(value) {
                return Err(invalid(PROVIDER_ORDER, format!("`{value}` is listed twice")));
            }
        }
        self.put(&[PROVIDER_ORDER], (!providers.is_empty()).then(|| ystrs(providers))).map(drop)
    }
}

fn check_value(field: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() || value.chars().any(char::is_control) || value != value.trim() {
        return Err(invalid(field, format!("`{value}` is not a valid entry")));
    }
    Ok(())
}

pub(super) fn global(key: &str, value: &str) -> Result<Yaml> {
    check_value(key, value)?;
    Ok(ystr(value))
}

#[cfg(test)]
mod tests;
