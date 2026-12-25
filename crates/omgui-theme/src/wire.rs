use std::collections::BTreeMap;

mod recipes;

pub use recipes::Recipes;
use crate::Appearance;
use omgui_util_api::error::Error;

use crate::tokens::{STYLES, visit};
use crate::{ColorRole, Paint, TextRole, ThemeCatalog, TokenSet, Variant, font_name, hex_string};

pub type Values = BTreeMap<String, String>;
type Declarations<'a> = BTreeMap<String, &'a str>;

pub struct WireTokens {
    pub values: Values,
    pub overrides: Values,
    pub sources: Values,
    pub recipes: Recipes,
}

pub fn resolve(catalog: &ThemeCatalog, appearance: &Appearance, preferred: Variant) -> (TokenSet, WireTokens, Vec<Error>) {
    let mut declared = Declarations::new();
    let (set, errors) = catalog.resolve_traced(appearance, preferred, |set, theme, key| {
        let owner = theme.map_or("Profile override", |theme| theme.name.as_str());
        set.canonical_keys(key, |key| { declared.insert(key.to_owned(), owner); });
    });
    let builtin = format!("Built-in ({})", set.variant.as_str());
    let mut values = Values::new();
    let mut sources = Values::new();
    let recipes = {
        let mut add = |key: String, value: String, source: Option<&str>| {
            sources.insert(key.clone(), source.or_else(|| declared.get(&key).copied()).unwrap_or(&builtin).to_owned());
            values.insert(key, value);
        };
        for &role in ColorRole::ALL {
            let key = format!("color.{role}");
            let mut origin = role;
            while let Some(Paint::Role(next) | Paint::Alpha(next, _)) = origin.inherited(|r| set.is_explicit(r)) {
                origin = next;
            }
            let source = if origin == role { None } else { declared.get(&format!("color.{origin}")) };
            add(key, hex_string(set.color(role)), source.copied());
        }
        for (name, role) in font_roles() {
            let f = set.font(role);
            let family = font_name(f).unwrap_or(if role == TextRole::Mono { "monospace" } else { "sans-serif" });
            let family_key = format!("font.{name}.family");
            add(format!("font.{name}"), family.to_owned(), declared.get(&family_key).copied());
            add(family_key, family.to_owned(), None);
            add(format!("font.{name}.weight"), ((f.weight as u16 + 1) * 100).to_string(), None);
            add(format!("font.{name}.style"), STYLES[f.style as usize].1.to_owned(), None);
            add(format!("font.{name}.stretch"), css_stretch(f.stretch).to_owned(), None);
        }
        set.settings(|section, name, value| {
            use crate::tokens::Setting::*;
            let text = match value {
                Number(n) => n.to_string(),
                Scaled(n, scale) => (n * scale).to_string(),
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
        recipes::resolve(&set, &declared, |path, value, source| add(path, value, Some(source.unwrap_or(&builtin))))
    };
    let mut overrides = Values::new();
    visit("", &appearance.overrides, &mut |key, value| {
        overrides.insert(key, value.as_str().map_or_else(|| value.to_string(), str::to_owned));
    });
    (set, WireTokens { values, overrides, sources, recipes }, errors)
}

pub(super) fn font_roles() -> impl Iterator<Item = (&'static str, TextRole)> {
    TextRole::ALL.iter().map(|&r| (r.as_str(), r)).chain([("ui", TextRole::Body)])
}

pub(super) fn css_stretch(stretch: crate::model::font::Stretch) -> &'static str {
    CSS_STRETCHES[usize::from(stretch.to_number() - 1)]
}

const CSS_STRETCHES: [&str; 9] = [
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
