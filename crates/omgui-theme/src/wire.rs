use std::collections::BTreeMap;

mod recipes;

pub use recipes::Recipes;
use crate::Appearance;
use omgui_util_api::error::Error;

use crate::recipe::{RecipeField, FIELDS, Value};
use crate::tokens::{STYLES, visit};
use crate::{AlphaRole, ColorRole, LayoutRole, LineRole, Paint, RadiusRole, SpaceRole, StyleKey, StyleSpec, StyleState, TextRole, ThemeCatalog, TokenSet, Variant, font_name, hex_string};

pub type Values = BTreeMap<String, String>;

pub struct WireTokens {
    pub values: Values,
    pub overrides: Values,
    pub sources: Values,
    pub recipes: Recipes,
}

pub fn resolve(catalog: &ThemeCatalog, appearance: &Appearance, preferred: Variant) -> (TokenSet, WireTokens, Vec<Error>) {
    let mut declared = Values::new();
    let (set, errors) = catalog.resolve_traced(appearance, preferred, |set, theme, key| {
        let owner = theme.map_or("Profile override", |theme| theme.name.as_str());
        set.canonical_keys(key, |key| { declared.insert(key.to_owned(), owner.to_owned()); });
    });
    let builtin = format!("Built-in ({})", set.variant.as_str());
    let mut values = Values::new();
    let mut sources = Values::new();
    {
        let mut add = |key: String, value: String, source: Option<&str>| {
            sources.insert(key.clone(), source.or_else(|| declared.get(&key).map(String::as_str)).unwrap_or(&builtin).to_owned());
            values.insert(key, value);
        };
        for &role in ColorRole::ALL {
            let key = format!("color.{role}");
            let mut origin = role;
            while let Some(Paint::Role(next) | Paint::Alpha(next, _)) = origin.inherited(|r| set.is_explicit(r)) {
                origin = next;
            }
            let source = if origin == role { None } else { declared.get(&format!("color.{origin}")) };
            add(key, hex_string(set.color(role)), source.map(String::as_str));
        }
        for &r in SpaceRole::ALL { add(format!("space.{r}"), set.space(r).to_string(), None); }
        for &r in RadiusRole::ALL { add(format!("radius.{r}"), set.radius(r).to_string(), None); }
        for &r in AlphaRole::ALL { add(format!("alpha.{r}"), set.alpha(r).to_string(), None); }
        for &r in LineRole::ALL { add(format!("line.{r}"), set.line(r).to_string(), None); }
        for &r in LayoutRole::ALL { add(format!("layout.{r}"), set.layout(r).to_string(), None); }
        for &r in TextRole::ALL { add(format!("text.{r}"), set.text(r).to_string(), None); }
        for (name, role) in TextRole::ALL.iter().map(|&r| (r.as_str(), r)).chain([("ui", TextRole::Body)]) {
            let f = set.font(role);
            let family = font_name(f).unwrap_or(if role == TextRole::Mono { "monospace" } else { "sans-serif" });
            let family_key = format!("font.{name}.family");
            add(format!("font.{name}"), family.to_owned(), declared.get(&family_key).map(String::as_str));
            add(family_key, family.to_owned(), None);
            add(format!("font.{name}.weight"), ((f.weight as u16 + 1) * 100).to_string(), None);
            add(format!("font.{name}.style"), STYLES[f.style as usize].1.to_owned(), None);
            add(format!("font.{name}.stretch"), CSS_STRETCHES[f.stretch as usize].to_owned(), None);
        }
        set.settings(|section, name, value| {
            use crate::tokens::Setting::*;
            let text = match value {
                Number(n) => n.to_string(),
                Spacing(n) => (n * set.space_scale).to_string(),
                Integer(n) => n.to_string(),
                Flag(b) => b.to_string(),
                Text(s) => s,
                Color(p) => hex_string(set.paint(p)),
                Stops([]) => return,
                Stops(stops) => {
                    let stops: Vec<_> = stops.iter().map(|&(p, at)| (hex_string(set.paint(p)), at)).collect();
                    serde_json::to_string(&stops).expect("validated stops")
                }
            };
            add([section, ".", name].concat(), text, None);
        });
        if set.icon.dir.is_none() { add("icon.set".into(), "lucide".into(), None); }
    }
    for &key in set.styles.keys() {
        for &state in StyleState::ALL {
            let mut spec = set.spec_of(key, state).with_defaults();
            if set.transparent_ground(key, spec.bg) { spec.bg = Some(Paint::Literal(crate::model::Color::TRANSPARENT)); }
            fields(&set, spec, |field, value| {
                let source = recipes::origin(&set, &declared, key, state.into(), field).unwrap_or(&builtin);
                let path = recipe_key(key, state, field.0);
                sources.insert(path.clone(), source.to_owned());
                values.insert(path, value);
            });
        }
    }
    let mut overrides = Values::new();
    visit("", &appearance.overrides, &mut |key, value| {
        overrides.insert(key, value.as_str().map_or_else(|| value.to_string(), str::to_owned));
    });
    let recipes = recipes::resolve(&set, &declared);
    (set, WireTokens { values, overrides, sources, recipes }, errors)
}

fn recipe_key(key: StyleKey, state: StyleState, field: &str) -> String {
    format!("style.{}.{}.{}.{field}", key.component, key.part, state.as_str())
}

fn fields(set: &TokenSet, spec: StyleSpec, mut add: impl FnMut(RecipeField, String)) {
    for field @ (_, get) in FIELDS {
        let Some(value) = get(&spec) else { continue };
        add(field, match value {
            Value::Paint(p) => hex_string(set.paint(p)),
            Value::Radius(r) => set.radius(r).to_string(),
            Value::Padding(n) => (n * set.space_scale).to_string(),
            Value::Pixels(n) => n.to_string(),
        });
    }
}

pub(super) const CSS_STRETCHES: [&str; 9] = [
    "ultra-condensed", "extra-condensed", "condensed", "semi-condensed", "normal",
    "semi-expanded", "expanded", "extra-expanded", "ultra-expanded",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_round_trips_as_a_boolean_with_literal_wire_values() {
        let mut appearance = Appearance::default();
        let catalog = ThemeCatalog::default();
        let (_, wire, _) = resolve(&catalog, &appearance, Variant::Dark);
        assert_eq!(wire.values["window.glass"], "false");

        appearance.overrides = toml::from_str("window.glass = true\nwindow.plain = true").unwrap();
        let (set, wire, errors) = resolve(&catalog, &appearance, Variant::Dark);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(wire.values["window.glass"], "true");
        assert_eq!(wire.values["window.plain"], "true");
        assert_eq!(wire.sources["window.glass"], "Profile override");

        let exported = set.export_table();
        assert_eq!(crate::override_value(&exported, "window.glass"), Some(&toml::Value::Boolean(true)));
        let mut reloaded = (*crate::builtin_tokens(Variant::Dark)).clone();
        let errors = reloaded.apply_table(&exported);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(reloaded.window.glass);
    }

    #[test]
    fn only_boolean_glass_overrides_replace_an_existing_layer() {
        let mut set = (*crate::builtin_tokens(Variant::Dark)).clone();
        let layer = |value| toml::from_str(&format!("window.glass = {value}")).unwrap();
        assert!(set.apply_table(&layer("true")).is_empty());

        for input in [r#""false""#, "0", "[false]", "{}"] {
            let errors = set.apply_table(&layer(input));
            assert!(matches!(errors.as_slice(), [error] if error.code == omgui_util_api::error::Errc::InvalidArgument
                && error.message.contains("window.glass")), "{input}: {errors:?}");
            assert!(set.window.glass, "{input} replaced the theme's glass value");
        }

        assert!(set.apply_table(&layer("false")).is_empty());
        assert!(!set.window.glass);
    }
}
