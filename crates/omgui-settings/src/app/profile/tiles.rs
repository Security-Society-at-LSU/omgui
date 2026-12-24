use super::{ProfileStore, valid_control_id};
use crate::app::invalid;
use omgui_util_api::error::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::PathBuf;

const PREFIX: &str = "tile.";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TileInstance {
    pub params: Map<String, Value>,
    pub saved: Option<Value>,
}

pub fn tile_tab(id: &str) -> String { format!("{PREFIX}{id}") }

pub fn parse_tile_tab(tab: &str) -> Option<(&str, Option<u32>)> {
    let mut parts = tab.strip_prefix(PREFIX)?.splitn(2, '#');
    let id = parts.next()?;
    if !valid_control_id(id) { return None; }
    let Some(n) = parts.next() else { return Some((id, None)) };
    if !matches!(n.as_bytes().first(), Some(b'1'..=b'9')) { return None; }
    Some((id, Some(n.parse().ok()?)))
}

pub fn next_tile_tab<'a>(id: &str, existing: impl IntoIterator<Item = &'a str>) -> String {
    let taken: std::collections::HashSet<u32> = existing.into_iter()
        .filter_map(parse_tile_tab)
        .filter_map(|(other, n)| n.filter(|_| other == id))
        .collect();
    let n = (1u32..).find(|n| !taken.contains(n)).unwrap();
    format!("{PREFIX}{id}#{n}")
}

impl ProfileStore {
    fn tile_instance_path(&self, slug: &str, tab: &str) -> Result<PathBuf> {
        Self::check_slug(slug)?;
        parse_tile_tab(tab).ok_or_else(|| invalid("tab", format!("{tab:?} is not a tile tab id")))?;
        let name = format!("{}.json", tab.replace('#', "."));
        Ok(self.dir(slug).join("tiles").join(name))
    }

    pub fn load_tile_instance(&self, slug: &str, tab: &str) -> Option<TileInstance> {
        omgui_fs::read_json(&self.tile_instance_path(slug, tab).ok()?).ok().flatten()
    }

    pub fn save_tile_instance(&self, slug: &str, tab: &str, instance: &TileInstance) -> Result<()> {
        let path = self.tile_instance_path(slug, tab)?;
        let bytes = serde_json::to_vec_pretty(instance).expect("JSON values serialize");
        omgui_fs::write_atomic(&path, &bytes, None).with_context(|| format!("can't write {}", path.display()))
    }

    pub fn remove_tile_instance(&self, slug: &str, tab: &str) -> Result<()> {
        let path = self.tile_instance_path(slug, tab)?;
        omgui_fs::optional(std::fs::remove_file(&path)).with_context(|| path.display()).map(drop)
    }
}

#[cfg(test)]
mod tests;
