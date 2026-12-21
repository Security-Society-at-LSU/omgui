use std::collections::BTreeMap;

use serde::Serialize;

use super::Values;
use crate::recipe::{BG, BORDER, BORDER_WIDTH, FIELDS, RecipeField, Value};
use crate::model::Color;
use crate::{Interaction, Paint, StyleKey, StyleSpec, StyleState, TokenSet, hex_string};

#[derive(Serialize)]
#[serde(transparent)]
pub struct Recipes(BTreeMap<String, Recipe>);

impl Recipes {
    pub fn style(&self, part: &str, state: Interaction) -> Option<&BTreeMap<&'static str, String>> {
        let recipe = self.0.get(part)?;
        Some(&recipe.faces[recipe.states[mask(state)] as usize])
    }
}

fn mask(state: Interaction) -> usize {
    state.selected as usize | if state.disabled {
        16
    } else {
        (state.hovered as usize) << 1 | (state.pressed as usize) << 2 | (state.focused as usize) << 3
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Recipe {
    states: [u8; 18],
    faces: Vec<BTreeMap<&'static str, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    solid_bg: Option<String>,
}

fn interaction(mask: usize) -> Interaction {
    Interaction {
        selected: mask & 1 != 0,
        hovered: mask & 2 != 0,
        pressed: mask & 4 != 0,
        focused: mask & 8 != 0,
        disabled: mask & 16 != 0,
    }
}

fn recipe_key(key: StyleKey, state: StyleState, field: &str) -> String {
    format!("style.{}.{}.{}.{field}", key.component, key.part, state.as_str())
}

fn fields(set: &TokenSet, spec: StyleSpec) -> impl Iterator<Item = (RecipeField, String)> {
    FIELDS.into_iter().filter_map(move |field @ (_, get)| {
        let value = match get(&spec)? {
            Value::Paint(p) => hex_string(set.paint(p)),
            Value::Radius(r) => set.radius(r).to_string(),
            Value::Padding(n) => (n * set.space_scale).to_string(),
            Value::Pixels(n) => n.to_string(),
        };
        Some((field, value))
    })
}

pub(super) fn resolve(set: &TokenSet, declared: &Values, mut add: impl FnMut(String, String, Option<&str>)) -> Recipes {
    let has_styles = declared.keys().any(|key| key.starts_with("style."));
    let mut named = [None; 18];
    for &state in StyleState::ALL { named[mask(state.into())] = Some(state); }
    Recipes(set.styles.keys().map(|&key| {
        let base = set.spec_of(key, StyleState::Base);
        let bare = matches!((key.component, key.part), ("editor" | "input", "bare"));
        let mut solid_bg = None;
        let mut specs: Vec<StyleSpec> = Vec::new();
        let states = std::array::from_fn(|mask| {
            let state = interaction(mask);
            let mut spec = if mask == 0 { base } else { set.spec_with(key, state) };
            let origin = |(field, get): RecipeField| {
                if !has_styles { return None; }
                let (slot, state) = set.field_slot(key, state, get)?;
                declared.get(&recipe_key(slot, state, field)).map(String::as_str)
            };
            if let Some(bg) = spec.bg && set.transparent_ground(key, spec.bg) {
                if mask == 0 { solid_bg = Some(hex_string(set.paint(bg))); }
                spec.bg = Some(Paint::Literal(Color::TRANSPARENT));
            }
            if let Some(name) = named[mask] {
                for (field, value) in fields(set, spec.with_defaults()) {
                    add(recipe_key(key, name, field.0), value, origin(field));
                }
            }
            spec.padding_x = base.padding_x;
            spec.padding_y = base.padding_y;
            if bare {
                if origin(BG).is_none() { spec.bg = Some(Paint::Literal(Color::TRANSPARENT)); }
                if origin(BORDER).is_none() && origin(BORDER_WIDTH).is_none() {
                    spec.border = Some(Paint::Literal(Color::TRANSPARENT));
                    spec.border_width = Some(0.0);
                }
            }
            specs.iter().position(|s| *s == spec).unwrap_or_else(|| {
                specs.push(spec);
                specs.len() - 1
            }) as u8
        });
        let faces = specs.into_iter().map(|spec| {
            fields(set, spec).map(|((name, _), value)| (name, value)).collect()
        }).collect();
        (format!("{}.{}", key.component, key.part), Recipe { states, faces, solid_bg })
    }).collect())
}
