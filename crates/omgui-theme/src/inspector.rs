use super::{Interaction, Paint, StyleKey, ThemeCatalog, TokenSet, UserTheme, builtin_tokens, hex_string};
use crate::recipe::{FIELDS, Value};
use std::collections::HashMap;
use crate::Appearance;
use std::fmt::Write;
#[cfg(test)]
use super::{ColorRole, Variant};

pub struct Field {
    pub name: &'static str,
    pub value: String,
    pub source: String,
}

pub fn inspect(catalog: &ThemeCatalog, set: &TokenSet, appearance: &Appearance, key: StyleKey, state: Interaction) -> Vec<Field> {
    inspect_layers(set, &catalog.theme_chain(appearance.theme.as_str()), &appearance.overrides, key, state)
}

struct Dependencies<'a> {
    builtin: String,
    declared: HashMap<String, &'a str>,
    scratch: Option<TokenSet>,
}

impl Dependencies<'_> {
    fn paint(&self, paint: Paint, out: &mut String) {
        let (Paint::Role(color) | Paint::Scaled(color, _) | Paint::Alpha(color, _)) = paint else { return };
        match color.inherited(|role| self.scratch.as_ref().is_some_and(|set| set.is_explicit(role))) {
            Some(base) => self.paint(base, out),
            None => self.note(out, &format!("color.{color}")),
        }
        if let Paint::Alpha(_, alpha) = paint { self.note(out, &format!("alpha.{alpha}")); }
    }

    fn note(&self, out: &mut String, key: &str) {
        let source = self.declared.get(key).copied().unwrap_or(&self.builtin);
        let _ = write!(out, "\n{key}: {source}");
    }
}

fn inspect_layers(set: &TokenSet, chain: &[&UserTheme], overrides: &toml::Table, key: StyleKey, state: Interaction) -> Vec<Field> {
    let layers: Vec<_> = chain.iter().enumerate().map(|(i, theme)| {
        let kind = if i + 1 == chain.len() { "Active" } else { "Parent" };
        let mut source = format!("{kind} theme: {}", theme.name);
        if theme.name != theme.id { let _ = write!(source, " ({})", theme.id); }
        (&theme.table, source)
    }).collect();
    let mut deps = Dependencies { builtin: format!("Built-in ({})", set.variant), declared: HashMap::new(), scratch: None };
    let themes = layers.iter().map(|(table, label)| (*table, label.as_str()));
    for (table, layer) in themes.chain([(overrides, "Profile override")]) {
        let mut relevant = table.iter().filter(|(key, _)| {
            matches!(key.split('.').next(), Some("style" | "color" | "radius" | "alpha" | "scale"))
        }).peekable();
        if relevant.peek().is_none() { continue; }
        let scratch = deps.scratch.get_or_insert_with(|| (*builtin_tokens(set.variant)).clone());
        let _ = scratch.apply_table_traced(relevant, None, |tokens, key| {
            tokens.canonical_keys(key, |name| { deps.declared.insert(name.to_owned(), layer); });
        });
    }

    let (spec, origin) = set.resolve_spec(key, state);
    let resolved = spec.with_defaults();
    FIELDS.into_iter().filter_map(|(name, get)| {
        let Some(value) = get(&spec) else {
            let (value, source) = match get(&resolved) {
                Some(Value::Pixels(n)) => (px(n), "Built-in recipe default".into()),
                _ if name.starts_with("cut.") || name.starts_with("rail.") => return None,
                _ => ("Not set".into(), String::new()),
            };
            return Some(Field { name, value, source });
        };
        let mut source = origin((name, get)).map_or_else(String::new, |(slot, state)| {
            let path = format!("{}.{}.{}", slot.component, slot.part, state);
            let layer = deps.declared.get(&format!("style.{path}.{name}")).copied().unwrap_or(&deps.builtin);
            format!("{layer} · {path}")
        });
        let value = match value {
            Value::Paint(_) if name == "bg" && set.transparent_ground(key, spec.bg) => "Transparent (window ground)".into(),
            Value::Paint(paint) => {
                deps.paint(paint, &mut source);
                hex_string(set.paint(paint))
            }
            Value::Radius(role) => {
                deps.note(&mut source, &format!("radius.{role}"));
                px(set.radius(role))
            }
            Value::Padding(n) => {
                deps.note(&mut source, "scale.space");
                px(n * set.space_scale)
            }
            Value::Pixels(n) => px(n),
        };
        Some(Field { name, value, source })
    }).collect()
}

fn px(value: f32) -> String { format!("{value} px") }

#[cfg(test)]
mod tests;
