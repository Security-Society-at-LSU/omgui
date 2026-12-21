mod button_validation;
mod controls;
mod preferences;
mod profile;
mod schema;
mod validate;

pub use button_validation::{validate_button, validate_tile};
pub use controls::{ActionKind, Button, ButtonAction, ButtonCondition, Instances, ParamSpec, ParamType, TileDef};
pub use preferences::ThemePreferences;

pub use profile::{
    ActivityBarPlacement, Axis, Bar, HiddenStack, Layout, Origin, PINNED_COMPOSER_BAR, PROFILE_VERSION, Place, Profile, ProfileStamp,
    ProfileStamps, ProfileStore, Tile, TileInstance, TilePresentation, WindowTab, next_tile_tab, parse_tile_tab, tile_tab,
};
pub use schema::{
    ActiveProject, Appearance, ApprovalPreference, BrowserCapture, BusySendMode, CHAT_LINE_LENGTH_MAX, CHAT_LINE_LENGTH_MIN, CHAT_TEXT_SIZE_DEFAULT, CHAT_TEXT_SIZE_MAX, CHAT_TEXT_SIZE_MIN, CHAT_TEXT_SIZE_STEP, CURRENT_VERSION, Config, DecisionDefault, Discovery, HarnessSettings, InteropHarness, InteropSettings,
    ComposerGlowPalette, ComposerGlowSettings, ComposerGlowSource,
    default_sandbox,
    NetworkSettings, Relay, SessionHook, SurfaceSettings, UnattendedSettings, UpdateChannel, UpdaterSettings, valid_chat_text_size,
};

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use omgui_util_api::LockExt;
use omgui_util_api::error::{Context, Errc, Error, Result, fail};
use toml::{Table, Value};

fn present<'de, D: serde::Deserializer<'de>, T: serde::Deserialize<'de>>(d: D) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

pub(crate) fn invalid(key: impl Into<String>, reason: impl Into<String>) -> Error {
    omgui_util_api::error::err(Errc::InvalidArgument, format!("`{}` {}", key.into(), reason.into()))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UnknownKey {
    path: Vec<String>,
    value: Value,
}

pub fn valid_path_component(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 || name.ends_with(['.', ' '])
        || name.chars().any(|c| c.is_control() || "/\\:<>\"|?*".contains(c)) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_lowercase();
    !omgui_settings_api::theme::reserved_device_name(&stem)
        && !matches!(stem.as_str(), "conin$" | "conout$" | "com¹" | "com²" | "com³" | "lpt¹" | "lpt²" | "lpt³")
}

pub fn checked_entry(path: &Path, directory: bool, context: &str) -> std::io::Result<Option<std::fs::Metadata>> {
    use std::io::{Error, ErrorKind};
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let expected = if directory { meta.is_dir() } else { meta.is_file() };
    if omgui_fs::is_link(&meta) || !expected {
        return Err(Error::new(ErrorKind::PermissionDenied, format!("Unsafe {context} path: {}", path.display())));
    }
    Ok(Some(meta))
}

pub type Stamp = (SystemTime, u64);
type CachedConfig = (Stamp, Arc<Config>);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[derive(Clone, Debug)]
pub struct ConfigStore {
    path: PathBuf,
    cache: Arc<Mutex<Option<CachedConfig>>>,
}

impl ConfigStore {
    pub fn in_dir(config_dir: &Path) -> Self {
        Self { path: config_dir.join("config.toml"), cache: Arc::default() }
    }

    pub fn path(&self) -> &Path { &self.path }

    pub fn load(&self) -> Result<Config> { self.load_shared().map(Arc::unwrap_or_clone) }

    pub fn into_config(self) -> Result<Config> {
        let config = self.load_shared()?;
        drop(self);
        Ok(Arc::unwrap_or_clone(config))
    }

    pub fn load_shared(&self) -> Result<Arc<Config>> {
        let on_disk = stamp(&self.path);
        if let Some((cached, config)) = self.cache.locked().as_ref()
            && Some(*cached) == on_disk
        {
            return Ok(config.clone());
        }
        let Some(text) = omgui_fs::read_optional(&self.path).with_context(|| format!("can't read {}", self.path.display()))? else {
            *self.cache.locked() = None;
            return Ok(Arc::default());
        };
        let config = Arc::new(Self::decode(&text)?);
        *self.cache.locked() = on_disk.map(|at| (at, config.clone()));
        Ok(config)
    }

    pub fn decode(bytes: &[u8]) -> Result<Config> {
        let (doc, version) = document(bytes, "config", CURRENT_VERSION)?;
        match version {
            None => fail(Errc::InvalidArgument, "the config has no top level `version` key"),
            Some(v) if v < CURRENT_VERSION => fail(Errc::Unsupported, format!("there is no migration from config version {v} to {}", v + 1)),
            _ => decode(doc),
        }
    }

    pub fn save(&self, config: &Config) -> Result<()> { self.persist(Cow::Borrowed(config)) }

    fn persist(&self, config: Cow<'_, Config>) -> Result<()> {
        config.validate()?;
        *self.cache.locked() = None;
        omgui_fs::write_atomic(&self.path, encode(&config)?.as_bytes(), None).with_context(|| format!("can't write {}", self.path.display()))?;
        *self.cache.locked() = stamp(&self.path).map(|at| {
            let mut cached = config.into_owned();
            cached.legacy_theme = None;
            (at, Arc::new(cached))
        });
        Ok(())
    }

    pub fn edit<R>(&self, change: impl FnOnce(&mut Config) -> R) -> Result<R> {
        let before = self.load_shared()?;
        let mut config = (*before).clone();
        let out = change(&mut config);
        if config != *before { self.persist(Cow::Owned(config))?; }
        Ok(out)
    }

    pub fn stamp(&self) -> Option<Stamp> { stamp(&self.path) }
}

fn document(bytes: &[u8], label: &str, supported: u32) -> Result<(Table, Option<u32>)> {
    let text = std::str::from_utf8(bytes).map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("the {label} isn't UTF-8: {e}")))?;
    let mut doc: Table = text.parse().map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("the {label} isn't valid TOML: {e}")))?;
    let Some(value) = doc.remove("version") else { return Ok((doc, None)) };
    let found = value.as_integer().and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| invalid("version", format!("must be a non-negative integer, found {value}")))?;
    if found > supported {
        return fail(Errc::Unsupported, format!("the {label} is schema version {found} but this app understands up to version {supported}; update the app to use it"));
    }
    Ok((doc, Some(found)))
}

fn field_error(error: serde_path_to_error::Error<toml::de::Error>) -> Error {
    let key = error.path().to_string();
    invalid(if key == "." { "(top level)".to_owned() } else { key }, error.into_inner().message().to_owned())
}

fn decode(mut doc: Table) -> Result<Config> {
    if let Some(legacy) = doc.remove("jam") {
        let Value::Table(legacy) = legacy else { return Err(invalid("jam", "expected a table")); };
        let mut target = &mut doc;
        for key in ["extensions", "jam", "settings"] {
            target = target.entry(key).or_insert_with(|| Value::Table(Table::new())).as_table_mut()
                .ok_or_else(|| invalid(key, "expected a table"))?;
        }
        for (key, value) in legacy { target.entry(key).or_insert(value); }
    }
    let mut source = doc.clone();
    let mut unknown = Vec::new();
    let mut on_ignored = |path: serde_ignored::Path<'_>| {
        if let Some(path) = segments(&path)
            && let Some((last, parents)) = path.split_last()
            && let Some(value) = nested_table(&mut source, parents).and_then(|table| table.remove(last))
        {
            unknown.push(UnknownKey { path, value });
        }
    };
    let mut config: Config = serde_path_to_error::deserialize(serde_ignored::Deserializer::new(doc, &mut on_ignored)).map_err(field_error)?;
    if let Some(mode) = config.harness.approval_mode.take() {
        let adapter = match mode.as_str() {
            "always-ask" | "always-ask-cached" | "write" | "yolo" => Some("omp"),
            "default" | "plan" | "dontAsk" | "acceptEdits" | "bypassPermissions" | "auto" => Some("claude-code"),
            _ => None,
        };
        if let Some(adapter) = adapter {
            config.harness.approval_modes.entry(adapter.to_owned()).or_insert(ApprovalPreference { mode, selection: String::new() });
        }
    }
    config.unknown = unknown;
    config.validate()?;
    Ok(config)
}

fn encode(config: &Config) -> Result<String> {
    let serialize = |e: toml::ser::Error| omgui_util_api::error::err(Errc::Internal, format!("can't serialize the config: {e}"));
    let mut doc = Table::try_from(config).map_err(serialize)?;
    doc.insert("version".to_owned(), Value::Integer(CURRENT_VERSION.into()));
    for key in &config.unknown {
        let Some((last, parents)) = key.path.split_last() else { continue };
        if parents.first().is_some_and(|key| key == "composer_glow") {
            doc.entry("composer_glow").or_insert_with(|| Value::Table(Table::new()));
        }
        if let Some(table) = nested_table(&mut doc, parents) {
            table.entry(last.clone()).or_insert_with(|| key.value.clone());
        }
    }
    toml::to_string(&doc).map_err(serialize)
}

#[cfg(test)]
mod jam_tests;

fn segments(path: &serde_ignored::Path<'_>) -> Option<Vec<String>> {
    use serde_ignored::Path;
    match path {
        Path::Root => Some(Vec::new()),
        Path::Seq { .. } => None,
        Path::Map { parent, key } => {
            let mut v = segments(parent)?;
            v.push(key.clone());
            Some(v)
        }
        Path::Some { parent } | Path::NewtypeStruct { parent } | Path::NewtypeVariant { parent } => segments(parent),
    }
}

fn nested_table<'a>(doc: &'a mut Table, path: &[String]) -> Option<&'a mut Table> {
    path.iter().try_fold(doc, |table, key| table.get_mut(key)?.as_table_mut())
}
