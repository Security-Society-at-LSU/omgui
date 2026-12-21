use omgui_util_api::error::{Context, Errc, Error, OrCode, Result, err};
use omgui_fs::Snapshot;
use serde_json::{Map, Value};
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table, value};

pub trait ConfigDoc: Sized {
    fn parse(text: &str, what: &str) -> Result<Self>;
    fn get(&self, path: &[&str]) -> Option<String>;
    fn set(&mut self, path: &[&str], value: Option<&str>) -> Result<()>;
    fn render(&self) -> String;
}

pub fn edit_file<D: ConfigDoc>(snapshot: &mut Snapshot, text: &str, edit: impl FnOnce(&mut D) -> Result<()>) -> Result<bool> {
    let what = snapshot.path().display().to_string();
    let mut doc = D::parse(text, &what)?;
    let before = doc.render();
    edit(&mut doc)?;
    let after = doc.render();
    if before == after { return Ok(false); }
    D::parse(&after, &what)?;
    snapshot.save_checked(after.as_bytes())?;
    Ok(true)
}

pub fn load(path: &Path) -> Result<(Snapshot, String)> {
    let snapshot = Snapshot::load(path).with_context(|| path.display())?;
    let text = snapshot.text()?.to_owned();
    Ok((snapshot, text))
}

fn not_a(what: &str, parent: &str, kind: &str) -> Error {
    err(Errc::Unsupported, format!("{what}: {parent:?} is not {kind}"))
}

fn empty_path() -> Error {
    err(Errc::InvalidArgument, "empty key path")
}

pub struct JsonDoc {
    pub root: Map<String, Value>,
    what: String,
}

impl ConfigDoc for JsonDoc {
    fn parse(text: &str, what: &str) -> Result<Self> {
        let text = if text.trim().is_empty() { "{}" } else { text };
        let value = serde_json::from_str(text).context(what)?;
        let Value::Object(root) = value else { return Err(not_a(what, "the root", "an object")) };
        Ok(Self { root, what: what.into() })
    }

    fn get(&self, path: &[&str]) -> Option<String> {
        let (first, rest) = path.split_first()?;
        rest.iter().try_fold(self.root.get(*first)?, |item, key| item.get(*key))?.as_str().map(str::to_owned)
    }

    fn set(&mut self, path: &[&str], value: Option<&str>) -> Result<()> {
        let (key, parents) = path.split_last().ok_or_else(empty_path)?;
        let mut map = &mut self.root;
        if let Some(text) = value {
            for &parent in parents {
                let item = map.entry(parent).or_insert_with(|| Value::Object(Map::new()));
                map = item.as_object_mut().ok_or_else(|| not_a(&self.what, parent, "an object"))?;
            }
            map.insert((*key).to_owned(), Value::from(text));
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
        let (key, parents) = path.split_last().ok_or_else(empty_path)?;
        let Some(text) = setting else {
            let parent = parents.iter().try_fold(self.doc.as_item_mut(), |item, key| item.as_table_like_mut()?.get_mut(key));
            if let Some(table) = parent.and_then(Item::as_table_like_mut) { table.remove(key); }
            return Ok(());
        };
        let mut table: &mut dyn toml_edit::TableLike = self.doc.as_table_mut();
        for parent in parents {
            if !table.contains_key(parent) { table.insert(parent, Item::Table(Table::new())); }
            table = table.get_mut(parent).and_then(Item::as_table_like_mut)
                .ok_or_else(|| not_a(&self.what, parent, "a table"))?;
        }
        if let Some(existing) = table.get_mut(key).and_then(Item::as_value_mut) {
            let decor = std::mem::take(existing.decor_mut());
            *existing = toml_edit::Value::from(text);
            *existing.decor_mut() = decor;
        } else {
            table.insert(key, value(text));
        }
        Ok(())
    }

    fn render(&self) -> String {
        self.doc.to_string()
    }
}

#[cfg(test)]
#[path = "configdoc_tests.rs"]
mod tests;
