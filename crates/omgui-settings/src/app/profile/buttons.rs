use super::Button;
use crate::app::{ActionKind, ButtonAction, button_validation::portable_script_path};
use serde::Deserialize;
use std::io::Read;
use std::path::Path;

#[derive(Deserialize)]
pub(super) struct OldButton {
    #[serde(default)]
    steps: Vec<String>,
    script: Option<String>,
    file: Option<String>,
    #[serde(flatten)]
    button: Button,
}

impl OldButton {
    pub(super) fn migrate(self, source: &mut impl FnMut(&Path) -> Option<String>) -> Result<Button, String> {
        let mut button = self.button;
        if !button.actions.is_empty() || button.legacy.is_some() {
            return Err("unexpected v2 button fields".into());
        }
        match (self.steps.is_empty(), self.script.filter(|s| !s.trim().is_empty()), self.file) {
            (false, None, None) => button.actions = self.steps.iter().map(|step| parse_step(step)).collect::<Result<_, _>>()?,
            (true, Some(script), None) => button.legacy = Some(script),
            (true, None, Some(file)) => {
                let file = file.replace('\\', "/");
                let path = Path::new(&file);
                if !portable_script_path(path) || file.contains(':') {
                    return Err("script file must be a relative path inside scripts/".into());
                }
                button.legacy = Some(source(path).unwrap_or_else(|| format!("Source unavailable: scripts/{file}")));
            }
            _ => return Err("expected exactly one of steps, script or file".into()),
        }
        Ok(button)
    }
}

fn parse_step(step: &str) -> Result<ButtonAction, String> {
    use serde::de::value::{Error, StrDeserializer};
    let step = step.trim();
    let (kind, value) = step.split_once(':').and_then(|(prefix, value)| {
        let kind = ActionKind::deserialize(StrDeserializer::<Error>::new(prefix.trim())).ok()?;
        (kind != ActionKind::Command).then_some((kind, value.trim()))
    }).unwrap_or((ActionKind::Command, step));
    let (key, value) = if kind == ActionKind::Set {
        let (key, value) = value.split_once('=').ok_or("expected set: key=value")?;
        (Some(key.trim().into()), value.trim())
    } else {
        (None, value)
    };
    Ok(ButtonAction { kind, key, value: value.into(), when: None })
}

pub(super) fn local_source(dir: &Path, file: &Path) -> Option<String> {
    let scripts = dir.canonicalize().ok()?.join("scripts");
    let path = omgui_fs::confined(&scripts, file).ok()?.canonicalize().ok()?;
    if !path.starts_with(scripts) || !path.is_file() { return None; }
    let mut source = String::new();
    std::fs::File::open(path).ok()?.take(65537).read_to_string(&mut source).ok()?;
    (source.len() <= 65536).then_some(source)
}
