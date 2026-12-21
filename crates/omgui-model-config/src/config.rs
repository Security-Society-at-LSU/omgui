use std::path::Path;

use omgui_util_api::error::Result;
use omgui_fs::Snapshot;

use omgui_settings_api::validation::SettingsValidator;
use omgui_settings_api::selector::invalid;
use omgui_settings_api::selector::{Selector, validate_role_name};
use super::yaml::{Yaml, YamlDocument, items, load_doc, to_json, ymap, ystr, ystrs};

const KIND_ROLES: [&str; 5] = ["image", "web", "speech", "dictation", "judge"];
const PATH_KEYS: [&str; 4] = ["path", "paths", "pathPrefix", "pathPrefixes"];
const VALUE_KEYS: [&str; 5] = ["models", "providers", "values", "items", "patterns"];
const PROVIDER_ORDER: &str = "modelProviderOrder";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleAssignment { pub role: String, pub candidates: Vec<Selector> }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopedEntry { Everywhere(String), Paths { paths: Vec<String>, values: Vec<String> } }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopedList { EnabledModels, DisabledProviders }

impl ScopedList {
    fn keys(self) -> (&'static str, &'static str) {
        match self { Self::EnabledModels => ("enabledModels", "models"), Self::DisabledProviders => ("disabledProviders", "providers") }
    }
}

#[derive(Debug, Clone)]
pub struct OmpConfig {
    doc: YamlDocument,
    snapshot: Snapshot,
    touched: Vec<String>,
}

impl OmpConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let (snapshot, doc) = load_doc(path)?;
        Ok(Self { doc, snapshot, touched: Vec::new() })
    }

    pub fn from_snapshot(snapshot: Snapshot) -> Result<Self> {
        let doc = YamlDocument::parse(snapshot.text()?, &snapshot.path().display().to_string())?;
        Ok(Self { doc, snapshot, touched: Vec::new() })
    }

    pub(super) fn roles_from_snapshot(snapshot: Snapshot) -> Result<(Vec<RoleAssignment>, Snapshot)> {
        let config = Self::from_snapshot(snapshot)?;
        config.snapshot.ensure_current()?;
        Ok((config.model_roles()?, config.snapshot))
    }

    pub fn snapshot(&self) -> &Snapshot { &self.snapshot }
    pub fn text(&self) -> &str { self.doc.text() }

    pub fn save(&mut self) -> Result<()> {
        self.snapshot.save_checked(self.doc.text().as_bytes())?;
        self.touched.clear();
        Ok(())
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
        let changed = match value {
            Some(value) => self.doc.set(path, value).map(|()| true)?,
            None => self.doc.remove(path)?,
        };
        let key = if path.starts_with(&["retry", "fallbackChains"]) { "retry.fallbackChains" } else { path[0] };
        if changed && !self.touched.iter().any(|s| s == key) {
            self.touched.push(key.to_owned());
        }
        Ok(changed)
    }

    pub fn model_roles(&self) -> Result<Vec<RoleAssignment>> {
        let Some(map) = self.doc.get(&["modelRoles"]).and_then(Yaml::as_hash) else { return Ok(Vec::new()) };
        map.iter()
            .filter_map(|(k, v)| Some((k.as_str()?, v.as_str()?)))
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
        [self.doc.get(&["modelRoles"]), self.doc.get(&["retry", "fallbackChains"])]
            .into_iter().flatten().filter_map(Yaml::as_hash).flat_map(|map| map.keys().filter_map(Yaml::as_str))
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
        let Some(value @ (Yaml::Array(_) | Yaml::String(_))) = self.doc.get(&["retry", "fallbackChains", role]) else { return Ok(None) };
        items(value).iter().filter_map(Yaml::as_str).map(Selector::parse).collect::<Result<_>>().map(Some)
    }

    pub fn set_fallback_chain(&mut self, role: &str, fallbacks: &[Selector]) -> Result<()> {
        validate_role_name(role)?;
        fallbacks.iter().try_for_each(Selector::validate)?;
        self.put(&["retry", "fallbackChains", role], Some(ystrs(fallbacks.iter().map(ToString::to_string)))).map(drop)
    }

    pub fn clear_fallback_chain(&mut self, role: &str) -> Result<bool> {
        self.put(&["retry", "fallbackChains", role], None)
    }

    pub fn scoped_list(&self, list: ScopedList) -> Vec<ScopedEntry> {
        let items = self.doc.get(&[list.keys().0]).and_then(Yaml::as_vec);
        items.map(|items| items.iter().filter_map(parse_scoped).collect()).unwrap_or_default()
    }

    pub fn set_scoped_list(&mut self, list: ScopedList, entries: &[ScopedEntry]) -> Result<()> {
        let (key, value_key) = list.keys();
        let items = entries.iter().map(|entry| match entry {
            ScopedEntry::Everywhere(value) => check_value(key, value).map(|()| ystr(value)),
            ScopedEntry::Paths { paths, values } => {
                if paths.is_empty() || values.is_empty() {
                    return Err(invalid(key, "a path scoped entry needs at least one path and one value"));
                }
                paths.iter().chain(values).try_for_each(|v| check_value(key, v))?;
                let path = match paths.as_slice() {
                    [one] => ("path", ystr(one)),
                    many => ("paths", ystrs(many)),
                };
                Ok(ymap([path, (value_key, ystrs(values))]))
            }
        });
        let items = items.collect::<Result<Vec<_>>>()?;
        self.put(&[key], (!items.is_empty()).then_some(Yaml::Array(items))).map(drop)
    }

    pub fn provider_order(&self) -> Vec<String> {
        let items = self.doc.get(&[PROVIDER_ORDER]).and_then(Yaml::as_vec);
        items.map(|items| items.iter().filter_map(Yaml::as_str).map(str::to_owned).collect()).unwrap_or_default()
    }

    pub fn set_provider_order(&mut self, providers: &[String]) -> Result<()> {
        for (i, value) in providers.iter().enumerate() {
            check_value(PROVIDER_ORDER, value)?;
            if providers[..i].contains(value) {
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

fn parse_scoped(item: &Yaml) -> Option<ScopedEntry> {
    let map = match item {
        Yaml::String(s) => return Some(ScopedEntry::Everywhere(s.clone())),
        Yaml::Hash(map) => map,
        _ => return None,
    };
    let strings = |keys: &[&str]| -> Vec<String> {
        keys.iter().filter_map(|key| map.get(&ystr(*key))).flat_map(items)
            .filter_map(Yaml::as_str).map(str::to_owned).collect()
    };
    let (paths, values) = (strings(&PATH_KEYS), strings(&VALUE_KEYS));
    (!paths.is_empty() && !values.is_empty()).then_some(ScopedEntry::Paths { paths, values })
}

#[cfg(test)]
mod tests;
