use std::collections::HashSet;
use std::path::{Component, Path};

use super::{ActionKind, Button, ParamType, Profile, TileDef};

use omgui_settings_api::theme::{valid_control_id, valid_slug};

pub(super) fn portable_script_path(file: &Path) -> bool {
    if file.as_os_str().is_empty() {
        return false;
    }
    file.components().all(|component| match component {
        Component::Normal(name) => {
            let name = name.to_string_lossy();
            !name.contains('\\')
                && !(name.len() >= 2 && name.as_bytes()[0].is_ascii_alphabetic() && name.as_bytes()[1] == b':')
        }
        _ => false,
    })
}

pub fn validate_button(button: &Button) -> std::result::Result<(), String> {
    if !valid_control_id(&button.id) {
        return Err(format!("invalid id `{}`: must match [a-z0-9-]+", button.id));
    }
    if let Some(source) = &button.legacy {
        if !button.actions.is_empty() || source.len() > 64 * 1024 {
            return Err("legacy buttons must contain only source text up to 64 KiB".into());
        }
        return Ok(());
    }
    if !(1..=64).contains(&button.actions.len()) {
        return Err("a button needs 1 to 64 actions".into());
    }
    let mut total = 0;
    for action in &button.actions {
        let text = &action.value;
        match (action.kind, &action.key) {
            (ActionKind::Set, Some(key)) if !key.trim().is_empty() && key.len() <= 512 && !key.chars().any(char::is_control) => total += key.len(),
            (ActionKind::Set, _) => return Err("set needs a non-empty key up to 512 bytes".into()),
            (_, Some(_)) => return Err("only set accepts a key".into()),
            _ => {}
        }
        let (max, multiline) = match action.kind {
            ActionKind::Command => {
                if text.trim().is_empty() || text.trim_start().starts_with("button.") {
                    return Err("empty or nested button commands are not allowed".into());
                }
                (16 * 1024, false)
            }
            ActionKind::Shell => (64 * 1024, true),
            ActionKind::Open | ActionKind::Close | ActionKind::Focus | ActionKind::Theme => (256, false),
            ActionKind::Profile => {
                if !valid_slug(text) { return Err("invalid profile slug".into()); }
                (128, false)
            }
            _ => (16 * 1024, true),
        };
        total += text.len();
        if total > 256 * 1024 || text.len() > max || text.chars().any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\r' | '\t'))) {
            return Err("invalid or oversized button action".into());
        }
    }
    Ok(())
}

pub fn validate_tile(tile: &TileDef) -> std::result::Result<(), String> {
    if !valid_control_id(&tile.id) {
        return Err(format!("invalid id `{}`: must match [a-z0-9-]+", tile.id));
    }
    if tile.api < 1 {
        return Err("api must be at least 1".into());
    }
    if !portable_script_path(&tile.file) {
        return Err(format!("script file must be a relative path inside scripts/, found {}", tile.file.display()));
    }
    for (name, spec) in &tile.params {
        use serde_json::Value as V;
        let ok = matches!(
            (&spec.default, spec.r#type),
            (None, _) | (Some(V::String(_)), ParamType::String) | (Some(V::Number(_)), ParamType::Number) | (Some(V::Bool(_)), ParamType::Bool)
        );
        if !ok {
            return Err(format!("param `{name}` default doesn't match its type"));
        }
    }
    Ok(())
}

fn retain_controls<T>(
    items: &mut Vec<T>, label: &str, distinct: bool, reasons: &mut Vec<String>,
    check: impl Fn(&T) -> (&str, Result<(), String>),
) -> HashSet<String> {
    let mut seen = HashSet::new();
    items.retain(|item| {
        let (id, result) = check(item);
        let reason = match result {
            Err(reason) => reason,
            Ok(()) if distinct && !seen.insert(id.to_owned()) => "duplicate id".into(),
            Ok(()) => return true,
        };
        reasons.push(format!("{label} `{id}` skipped: {reason}"));
        false
    });
    seen
}

pub(super) fn retain_buttons(buttons: &mut Vec<Button>, distinct: bool, reasons: &mut Vec<String>) -> HashSet<String> {
    retain_controls(buttons, "Button", distinct, reasons, |button| (&button.id, validate_button(button)))
}

pub(super) fn retain_valid_tiles(tiles: &mut Vec<TileDef>, reasons: &mut Vec<String>) {
    retain_controls(tiles, "Tile", true, reasons, |tile| (&tile.id, validate_tile(tile)));
}

impl Profile {
    pub fn validate_controls(&mut self) -> Vec<String> {
        let mut reasons = Vec::new();
        let valid = retain_buttons(&mut self.buttons, true, &mut reasons);
        let mut seen = HashSet::new();
        self.bars.retain(|bar| {
            let reason = if !valid_control_id(&bar.id) {
                "invalid id, must match [a-z0-9-]+".to_owned()
            } else if !seen.insert(bar.id.clone()) {
                "duplicate id".to_owned()
            } else if let Some(missing) = bar.buttons.iter().find(|id| !valid.contains(id.as_str())) {
                format!("references missing button `{missing}`")
            } else {
                return true;
            };
            reasons.push(format!("Bar `{}` skipped: {reason}", bar.id));
            false
        });
        retain_valid_tiles(&mut self.tiles, &mut reasons);
        reasons
    }
}

#[cfg(test)]
mod tests;
