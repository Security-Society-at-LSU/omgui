use omgui_account_api::ModelSettings;
use omgui_util_api::error::{Context, Errc, Error, OrCode, Result, err, fail};
use omgui_fs::Snapshot;
use serde_json::{Map, Value};
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table};

pub trait ConfigDoc: Sized {
    fn parse(text: &str, what: &str) -> Result<Self>;
    fn get(&self, path: &[&str]) -> Option<String>;
    fn set(&mut self, path: &[&str], value: Option<&str>) -> Result<()>;
    fn render(&self) -> String;
}

pub struct ModelFields {
    pub effort_key: &'static str,
    pub efforts: &'static [&'static str],
    pub default_model: Option<&'static str>,
}

impl ModelFields {
    fn load<D: ConfigDoc>(&self, path: &Path) -> Result<(Snapshot, D, ModelSettings)> {
        let snapshot = Snapshot::load(path).with_context(|| path.display())?;
        let doc = D::parse(snapshot.text()?, &path.display().to_string())?;
        let model = doc.get(&["model"]).filter(|name| Some(name.as_str()) != self.default_model);
        let effort = doc.get(&[self.effort_key]).filter(|e| self.efforts.contains(&e.as_str()));
        Ok((snapshot, doc, ModelSettings { model, effort }))
    }

    pub fn read<D: ConfigDoc>(&self, path: &Path) -> Result<ModelSettings> {
        self.load::<D>(path).map(|(_, _, settings)| settings)
    }

    pub fn write<D: ConfigDoc>(&self, path: &Path, settings: &ModelSettings) -> Result<()> {
        if let Some(effort) = settings.effort.as_deref() && !self.efforts.contains(&effort) {
            return fail(Errc::InvalidArgument, format!("{}: {effort:?} is not one of {}", self.effort_key, self.efforts.join(", ")));
        }
        let model = settings.model.as_deref().filter(|&name| Some(name) != self.default_model);
        if let Some(name) = model { super::validate_model_name("model", name)?; }
        let (mut snapshot, mut doc, current) = self.load::<D>(path)?;
        if current == *settings { return Ok(()) }
        let original = doc.render();
        if current.model != settings.model { doc.set(&["model"], model)?; }
        if current.effort != settings.effort { doc.set(&[self.effort_key], settings.effort.as_deref())?; }
        let updated = doc.render();
        if updated == original { return Ok(()) }
        D::parse(&updated, &path.display().to_string())?;
        snapshot.save_checked(updated.as_bytes())
    }
}

fn not_a(what: &str, parent: &str, kind: &str) -> Error {
    err(Errc::Unsupported, format!("{what}: {parent:?} is not {kind}"))
}

const EMPTY_PATH: &str = "empty key path";

pub struct JsonDoc {
    pub root: Map<String, Value>,
    what: String,
}

impl ConfigDoc for JsonDoc {
    fn parse(text: &str, what: &str) -> Result<Self> {
        let text = if text.trim().is_empty() { "{}" } else { text };
        let Value::Object(root) = serde_json::from_str(text).context(what)? else { return Err(not_a(what, "the root", "an object")) };
        Ok(Self { root, what: what.into() })
    }

    fn get(&self, path: &[&str]) -> Option<String> {
        let (first, rest) = path.split_first()?;
        rest.iter().try_fold(self.root.get(*first)?, |item, key| item.get(*key))?.as_str().map(str::to_owned)
    }

    fn set(&mut self, path: &[&str], value: Option<&str>) -> Result<()> {
        let [parents @ .., key] = path else { return fail(Errc::InvalidArgument, EMPTY_PATH) };
        let mut map = &mut self.root;
        if let Some(text) = value {
            for &parent in parents {
                let item = map.entry(parent).or_insert_with(|| Value::Object(Map::new()));
                map = item.as_object_mut().ok_or_else(|| not_a(&self.what, parent, "an object"))?;
            }
            map.insert((*key).into(), text.into());
        } else if let Some(parent) = parents.iter().try_fold(map, |map, key| map.get_mut(*key)?.as_object_mut()) {
            parent.shift_remove(*key);
        }
        Ok(())
    }

    fn render(&self) -> String {
        serde_json::to_string_pretty(&self.root).expect("JSON values always serialize") + "\n"
    }
}

pub struct TomlDoc {
    doc: DocumentMut,
    what: String,
}

impl ConfigDoc for TomlDoc {
    fn parse(text: &str, what: &str) -> Result<Self> {
        let doc = text.parse::<DocumentMut>().or_code(Errc::Parse).context(what)?;
        Ok(Self { doc, what: what.into() })
    }

    fn get(&self, path: &[&str]) -> Option<String> {
        path.iter().try_fold(self.doc.as_item(), |item, key| item.get(*key))?.as_str().map(str::to_owned)
    }

    fn set(&mut self, path: &[&str], setting: Option<&str>) -> Result<()> {
        let [parents @ .., key] = path else { return fail(Errc::InvalidArgument, EMPTY_PATH) };
        let mut table: &mut dyn toml_edit::TableLike = self.doc.as_table_mut();
        for parent in parents {
            if setting.is_some() && !table.contains_key(parent) { table.insert(parent, Item::Table(Table::new())); }
            table = match table.get_mut(parent).and_then(Item::as_table_like_mut) {
                Some(child) => child,
                None if setting.is_none() => return Ok(()),
                None => return Err(not_a(&self.what, parent, "a table")),
            };
        }
        let Some(text) = setting else { table.remove(key); return Ok(()) };
        let slot = table.entry(key).or_insert(Item::None);
        let mut value = toml_edit::Value::from(text);
        if let Some(old) = slot.as_value_mut() { std::mem::swap(old.decor_mut(), value.decor_mut()); }
        *slot = Item::Value(value);
        Ok(())
    }

    fn render(&self) -> String {
        self.doc.to_string()
    }
}

#[cfg(test)]
#[path = "configdoc_tests.rs"]
mod tests;
