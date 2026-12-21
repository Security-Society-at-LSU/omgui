use super::{ColorRole, Interaction, Paint, StyleKey, ThemeCatalog, TokenSet, UserTheme, Variant, builtin_tokens, hex_string};
use crate::recipe::{FIELDS, Value};
use std::collections::HashMap;
use crate::Appearance;
use std::fmt;

pub struct Field {
    pub name: &'static str,
    pub value: String,
    pub source: String,
}

pub fn inspect(catalog: &ThemeCatalog, set: &TokenSet, appearance: &Appearance, key: StyleKey, state: Interaction) -> Vec<Field> {
    inspect_layers(set, &catalog.theme_chain(appearance.theme.as_str()), &appearance.overrides, key, state)
}

#[derive(Clone, Copy)]
enum Layer<'a> {
    Builtin(Variant),
    Parent(&'a UserTheme),
    Active(&'a UserTheme),
    Profile,
}

impl fmt::Display for Layer<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Builtin(variant) => write!(f, "Built-in ({variant})"),
            Self::Parent(theme) | Self::Active(theme) => {
                let kind = if matches!(self, Self::Parent(_)) { "Parent" } else { "Active" };
                write!(f, "{kind} theme: {}", theme.name)?;
                if theme.name != theme.id { write!(f, " ({})", theme.id)?; }
                Ok(())
            }
            Self::Profile => f.write_str("Profile override"),
        }
    }
}

struct Dependencies<'a> {
    builtin: Layer<'a>,
    declared: HashMap<String, Layer<'a>>,
}

impl Dependencies<'_> {
    fn color(&self, color: ColorRole, out: &mut String) {
        let key = format!("color.{color}");
        if !self.declared.contains_key(&key) {
            if let Some(source) = color.syntax_source() {
                let source = format!("color.{source}");
                if self.declared.contains_key(&source) { return self.note(out, &source); }
            }
            if let Some(fallback) = color.fallback() { return self.paint(fallback, out); }
        }
        self.note(out, &key);
    }

    fn paint(&self, paint: Paint, out: &mut String) {
        match paint {
            Paint::Role(c) | Paint::Scaled(c, _) => self.color(c, out),
            Paint::Alpha(c, a) => {
                self.color(c, out);
                self.note(out, &format!("alpha.{a}"));
            }
            Paint::Literal(_) => {}
        }
    }

    fn note(&self, out: &mut String, key: &str) {
        use fmt::Write;
        let source = self.declared.get(key).unwrap_or(&self.builtin);
        let _ = write!(out, "\n{key}: {source}");
    }
}

fn inspect_layers(set: &TokenSet, chain: &[&UserTheme], overrides: &toml::Table, key: StyleKey, state: Interaction) -> Vec<Field> {
    let mut deps = Dependencies { builtin: Layer::Builtin(set.variant), declared: HashMap::new() };
    let mut scratch = None;
    let layers = chain.iter().enumerate().map(|(i, theme)| {
        let source = if i + 1 == chain.len() { Layer::Active(theme) } else { Layer::Parent(theme) };
        (&theme.table, source)
    }).chain(std::iter::once((overrides, Layer::Profile)));
    for (table, layer) in layers {
        let mut relevant = table.iter().filter(|(key, _)| {
            matches!(key.split('.').next(), Some("style" | "color" | "radius" | "alpha" | "scale"))
        }).peekable();
        if relevant.peek().is_none() { continue; }
        let scratch = scratch.get_or_insert_with(|| (*builtin_tokens(set.variant)).clone());
        let _ = scratch.apply_table_traced(relevant, None, |tokens, key| {
            tokens.canonical_keys(key, |name| { deps.declared.insert(name.to_owned(), layer); });
        });
    }

    let spec = set.spec_with(key, state);
    let look = set.look_for(key, spec);
    FIELDS.into_iter().filter_map(|(name, get)| {
        let mut source = set.field_slot(key, state, get).map_or_else(String::new, |(slot, state)| {
            let path = format!("{}.{}.{}", slot.component, slot.part, state);
            let layer = deps.declared.get(&format!("style.{path}.{name}")).unwrap_or(&deps.builtin);
            format!("{layer} · {path}")
        });
        let value = match get(&spec) {
            Some(Value::Paint(_)) if name == "bg" && look.bg.is_none() => {
                "Transparent (window ground)".into()
            }
            Some(Value::Paint(paint)) => {
                deps.paint(paint, &mut source);
                hex_string(set.paint(paint))
            }
            Some(Value::Radius(role)) => {
                deps.note(&mut source, &format!("radius.{role}"));
                px(set.radius(role))
            }
            Some(Value::Padding(n)) => {
                deps.note(&mut source, "scale.space");
                px(n * set.space_scale)
            }
            Some(Value::Pixels(n)) => px(n),
            None => {
                let default = match name {
                    "border_width" if spec.border.is_some() => Some(look.border.width),
                    "rail.width" => look.rail.map(|rail| rail.width),
                    "rail.gap" => look.rail.map(|rail| rail.gap),
                    _ => None,
                };
                match default {
                    Some(n) => {
                        source = "Built-in recipe default".into();
                        px(n)
                    }
                    None if name.starts_with("cut.") || name.starts_with("rail.") => return None,
                    None => "Not set".into(),
                }
            }
        };
        Some(Field { name, value, source })
    }).collect()
}

fn px(value: f32) -> String { format!("{value} px") }

#[cfg(test)]
mod tests;
