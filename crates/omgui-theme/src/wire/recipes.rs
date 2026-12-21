use std::collections::BTreeMap;

use serde::Serialize;

use super::{Values, fields, recipe_key};
use crate::recipe::{BG, BORDER, BORDER_WIDTH, RecipeField};
use crate::model::Color;
use crate::{Interaction, Paint, StyleKey, StyleSpec, StyleState, TokenSet, hex_string};

#[derive(Serialize)]
#[serde(transparent)]
pub struct Recipes(BTreeMap<String, Recipe>);

impl Recipes {
    pub fn style(&self, part: &str, state: Interaction) -> Option<&BTreeMap<&'static str, String>> {
        let recipe = self.0.get(part)?;
        let mask = state.selected as usize | if state.disabled {
            16
        } else {
            (state.hovered as usize) << 1 | (state.pressed as usize) << 2 | (state.focused as usize) << 3
        };
        Some(&recipe.faces[recipe.states[mask] as usize])
    }

    pub fn solid_background(&self) -> Option<&str> {
        self.0.get("container.ground")?.solid_bg.as_deref()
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

pub(super) fn origin<'a>(set: &TokenSet, declared: &'a Values, key: StyleKey, state: Interaction, (field, get): RecipeField) -> Option<&'a str> {
    if declared.is_empty() { return None; }
    let (slot, state) = set.field_slot(key, state, get)?;
    declared.get(&recipe_key(slot, state, field)).map(String::as_str)
}

pub(super) fn resolve(set: &TokenSet, declared: &Values) -> Recipes {
    Recipes(set.styles.keys().map(|&key| {
        let base = set.spec_of(key, StyleState::Base);
        let bare = matches!((key.component, key.part), ("editor" | "input", "bare"));
        let ground = (key.component, key.part) == ("container", "ground") && set.active_ground().is_some();
        let mut solid_bg = None;
        let mut specs: Vec<StyleSpec> = Vec::new();
        let states = std::array::from_fn(|mask| {
            let state = interaction(mask);
            let mut spec = if mask == 0 { base } else { set.spec_with(key, state) };
            spec.padding_x = base.padding_x;
            spec.padding_y = base.padding_y;
            if bare {
                let authored = |field| origin(set, declared, key, state, field).is_some();
                if !authored(BG) { spec.bg = Some(Paint::Literal(Color::TRANSPARENT)); }
                if !authored(BORDER) && !authored(BORDER_WIDTH) {
                    spec.border = Some(Paint::Literal(Color::TRANSPARENT));
                    spec.border_width = Some(0.0);
                }
            }
            if ground && let Some(bg) = spec.bg && set.look_for(key, spec).bg.is_none() {
                if mask == 0 { solid_bg = Some(hex_string(set.paint(bg))); }
                spec.bg = Some(Paint::Literal(Color::TRANSPARENT));
            }
            specs.iter().position(|s| *s == spec).unwrap_or_else(|| {
                specs.push(spec);
                specs.len() - 1
            }) as u8
        });
        let faces = specs.into_iter().map(|spec| {
            let mut face = BTreeMap::new();
            fields(set, spec, |(name, _), value| { face.insert(name, value); });
            face
        }).collect();
        (format!("{}.{}", key.component, key.part), Recipe { states, faces, solid_bg })
    }).collect())
}
