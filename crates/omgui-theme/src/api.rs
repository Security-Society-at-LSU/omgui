mod assets;

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use omgui_util_api::error::{Context, Errc, OrCode, Result, fail};
use crate::Appearance;
use crate::user::{builtin, valid_id};
use omgui_settings_api::theme::{ColorScheme, DEFAULT_PROFILE, ThemeCodec, ThemeConfig, ThemeRef};

type Config = ThemeConfig<toml::Table>;
use crate::{THEMES, ThemeCatalog, Variant, local_metadata, read_local, wire};
use serde::{Deserialize, Serialize};
use toml::Value;
use toml_edit::DocumentMut;

pub use assets::Asset;

const PROFILE_BYTES: u64 = 2 * 1024 * 1024;
const DIAGNOSTICS: usize = 128;
const MAX_DRAFT_EDITS: usize = 512;
pub const SCHEMA_VERSION: u32 = 1;

pub struct ThemeService<'a, C> {
    data: &'a Path,
    codec: &'a C,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThemeTarget {
    pub profile_slug: String,
    pub revision: String,
    pub system_dark: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeSnapshot {
    pub schema_version: u32,
    pub revision: String,
    pub target: Option<ThemeTarget>,
    pub active: String,
    pub profile_name: Option<String>,
    pub variant: &'static str,
    pub choices: Vec<ThemeChoice>,
    pub values: wire::Values,
    pub overrides: wire::Values,
    pub sources: wire::Values,
    pub recipes: wire::Recipes,
    pub notices: Vec<String>,
    pub assets: Vec<Asset>,
}

#[derive(Serialize)]
pub struct ThemeChoice {
    pub id: String,
    pub name: String,
    pub extends: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum ThemeCommand {
    Select { id: String },
    Override { key: String, value: Option<String> },
    Plain { value: bool },
    Save { id: String, name: String, include_sizing: bool, extend: bool },
    Export { id: String, name: String },
    Delete { id: String },
}

struct ProfileSource<'a, C: ThemeCodec<toml::Table>> {
    codec: &'a C,
    path: PathBuf,
    bytes: Option<Vec<u8>>,
    default: Option<C::Profile>,
}

impl<'a, C: ThemeCodec<toml::Table>> ProfileSource<'a, C> {
    fn read(data: &Path, codec: &'a C, config: &Config) -> io::Result<Self> {
        if !valid_id(&config.profile) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid active profile id"));
        }
        let root = data.join("profiles");
        let fresh = !optional_dir(&root)?;
        let path = codec.profile_path(root, &config.profile);
        let parent = path.parent().expect("profile file in profile directory");
        let bytes = if !fresh && optional_dir(parent)? { optional_document(&path)? } else { None };
        let default = (bytes.is_none() && config.profile == DEFAULT_PROFILE).then(|| codec.seed(config.legacy_theme.clone().unwrap_or_default(), fresh));
        if bytes.is_none() && default.is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("active profile `{}` not found", config.profile)));
        }
        Ok(Self { codec, path, bytes, default })
    }

    fn profile(&self) -> Result<(C::Profile, Vec<String>)> {
        match &self.bytes {
            Some(bytes) => self.codec.decode(bytes).context("Load active profile"),
            None => Ok((self.default.clone().expect("a missing profile has a seed"), Vec::new())),
        }
    }

    fn write(self, appearance: &Appearance) -> Result<()> {
        #[derive(Serialize)]
        struct ThemeTable<'a> { theme: &'a Appearance }
        let mut doc = match &self.bytes {
            Some(bytes) => parse_document(bytes).context("Read profile")?,
            None => toml_edit::ser::to_document(&self.default.expect("a missing profile has a seed"))
                .map_err(|e| omgui_util_api::error::err(Errc::Internal, format!("Create default profile: {e}")))?,
        };
        let mut change = toml_edit::ser::to_document(&ThemeTable { theme: appearance })
            .map_err(|e| omgui_util_api::error::err(Errc::Internal, format!("Serialize profile theme: {e}")))?;
        doc["theme"] = change.remove("theme").expect("theme field is serialized");
        let save = || -> io::Result<()> {
            let parent = self.path.parent().expect("profile file in profile directory");
            let root = parent.parent().expect("profile directory in profiles root");
            if !optional_dir(root)? { fs::create_dir_all(root)?; }
            if !optional_dir(parent)? { fs::create_dir(parent)?; }
            write_document(&self.path, self.bytes.as_deref(), doc)
        };
        save().context("Save active profile")
    }
}

fn parse_document(bytes: &[u8]) -> Result<DocumentMut> {
    std::str::from_utf8(bytes).or_code(Errc::Parse)?.parse().or_code(Errc::Parse)
}

fn write_document(path: &Path, original: Option<&[u8]>, doc: DocumentMut) -> io::Result<()> {
    let parent = path.parent().expect("document in data directory");
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(doc.to_string().as_bytes())?;
    temporary.as_file().sync_all()?;
    if let Some(original) = original {
        if optional_document(path)?.as_deref() != Some(original) {
            return Err(io::Error::other(format!("{} changed on disk; reopen Appearance and try again", path.display())));
        }
        temporary.persist(path).map_err(|e| e.error)?;
    } else {
        temporary.persist_noclobber(path).map_err(|e| e.error)?;
    }
    omgui_fs::sync_dir(parent)
}

fn clear_legacy_color_scheme(path: &Path, original: &[u8]) -> Result<()> {
    let mut doc = parse_document(original).context("Read app config")?;
    if let Some(prefix) = doc.as_table().key("color_scheme").and_then(|k| k.leaf_decor().prefix())
        .and_then(|raw| raw.as_str()).filter(|s| s.contains('#')) {
        doc.set_trailing(format!("{}{prefix}", doc.trailing().as_str().unwrap_or("")));
    }
    doc.remove("color_scheme");
    write_document(path, Some(original), doc).context("Save app config")
}

fn optional_dir(path: &Path) -> io::Result<bool> {
    match omgui_fs::optional(local_metadata(path))? {
        Some(meta) if meta.is_dir() => Ok(true),
        None => Ok(false),
        Some(_) => Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} isn't a directory", path.display()))),
    }
}

fn optional_document(path: &Path) -> io::Result<Option<Vec<u8>>> {
    omgui_fs::optional(read_local(path, PROFILE_BYTES))
}

fn preferred(config: &Config, dark: bool) -> Variant {
    let dark = config.color_scheme.map_or(dark, |scheme| scheme == ColorScheme::Dark);
    if dark { Variant::Dark } else { Variant::Light }
}

fn revision<C: ThemeCodec<toml::Table>>(data: &Path, dark: bool, cfg: &io::Result<Option<Vec<u8>>>, profile: &io::Result<ProfileSource<'_, C>>, files: u64) -> String {
    let mut hash = DefaultHasher::new();
    SCHEMA_VERSION.hash(&mut hash);
    data.hash(&mut hash);
    dark.hash(&mut hash);
    match cfg { Ok(bytes) => bytes.hash(&mut hash), Err(e) => e.to_string().hash(&mut hash) }
    match profile {
        Ok(source) => {
            source.path.hash(&mut hash);
            source.bytes.hash(&mut hash);
        }
        Err(e) => e.to_string().hash(&mut hash),
    }
    files.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

fn theme_target(config: &Config, system_dark: bool, appearance: &Appearance, files: u64) -> ThemeTarget {
    let mut hash = DefaultHasher::new();
    files.hash(&mut hash);
    system_dark.hash(&mut hash);
    config.color_scheme.map(|scheme| scheme == ColorScheme::Dark).hash(&mut hash);
    appearance.theme.as_str().hash(&mut hash);
    appearance.overrides.to_string().hash(&mut hash);
    ThemeTarget { profile_slug: config.profile.clone(), revision: format!("{:016x}", hash.finish()), system_dark }
}

fn theme_files(themes: &Path, profile: Option<&Path>) -> u64 {
    let mut hash = DefaultHasher::new();
    themes.hash(&mut hash);
    if let Some(path) = profile { stamp_tree(&path.with_file_name("fonts"), 1, &mut 128, &mut hash); }
    stamp(themes, &mut hash);
    for entry in crate::local_paths(themes, crate::MAX_THEMES).unwrap_or_default() {
        if stamp(&entry, &mut hash).is_some_and(|meta| meta.is_dir()) {
            stamp(&entry.join("theme.toml"), &mut hash);
            for (name, depth, mut budget) in [("fonts", 1, 128), ("icons", 1, 128), ("images", 8, 512)] {
                stamp_tree(&entry.join(name), depth, &mut budget, &mut hash);
            }
        }
    }
    hash.finish()
}

fn stamp(path: &Path, hash: &mut DefaultHasher) -> Option<fs::Metadata> {
    path.file_name().hash(hash);
    match local_metadata(path) {
        Ok(meta) => {
            crate::platform::hash_metadata(&meta, hash);
            Some(meta)
        }
        Err(e) => { e.kind().hash(hash); None }
    }
}

fn stamp_tree(path: &Path, depth: usize, remaining: &mut usize, hash: &mut DefaultHasher) {
    if stamp(path, hash).is_some_and(|meta| meta.is_dir()) && depth > 0 && *remaining > 0
        && let Ok(entries) = crate::local_paths(path, *remaining) {
        *remaining -= entries.len();
        for entry in entries { stamp_tree(&entry, depth - 1, remaining, hash); }
    }
}

fn checked_value(key: &str, input: &str) -> Result<Value> {
    let input = input.trim();
    Errc::InvalidArgument.reject_if(input.is_empty() || input.len() > 4096 || input.chars().any(char::is_control),
        "An override must be nonempty and at most 4096 bytes")?;
    let family = key.strip_prefix("font.").is_some_and(|key| !key.contains('.') || key.ends_with(".family"));
    let authored = if (!family || input.starts_with(['"', '\'']))
        && let Ok(mut table) = format!("value = {input}").parse::<toml::Table>()
        && table.len() == 1 && let Some(value) = table.remove("value")
        && !matches!(value, Value::Table(_) | Value::Datetime(_))
    {
        value
    } else { Value::String(input.to_owned()) };
    let mut trial = (*crate::builtin_tokens(Variant::Dark)).clone();
    if let Some(err) = trial.apply_table_traced([(key, &authored)], None, |_, _| {}).first() {
        return fail(Errc::InvalidArgument, format!("Invalid theme override: {err}"));
    }
    Ok(authored)
}

fn validate_id(id: &str) -> Result<()> {
    Errc::InvalidArgument.reject_if(!valid_id(id) || builtin(id), "Invalid user theme ID")
}

fn validate_name(name: &str) -> Result<&str> {
    let name = name.trim();
    Errc::InvalidArgument.reject_if(!crate::valid_name(name), "A theme name must be nonempty and at most 256 bytes")?;
    Ok(name)
}

struct Opened<'a, C: ThemeCodec<toml::Table>> {
    config_path: PathBuf,
    raw: Option<Vec<u8>>,
    config: Config,
    preferred: Variant,
    source: ProfileSource<'a, C>,
    name: String,
    before: Appearance,
}

impl<C: ThemeCodec<toml::Table>> Opened<'_, C> {
    fn clears_color_scheme(&self, commands: &[ThemeCommand]) -> bool {
        self.config.color_scheme.is_some()
            && commands.iter().any(|command| matches!(command, ThemeCommand::Select { id } if id == ThemeRef::SYSTEM))
    }

    fn clear_color_scheme(&self) -> Result<()> {
        self.raw.as_deref().map_or(Ok(()), |original| clear_legacy_color_scheme(&self.config_path, original))
    }

    fn restore_color_scheme(&self) -> Result<()> {
        let Some(original) = self.raw.as_deref() else { return Ok(()) };
        let cleared = optional_document(&self.config_path)?;
        write_document(&self.config_path, cleared.as_deref(), parse_document(original)?).context("Restore app config")
    }
}

impl<'a, C: ThemeCodec<toml::Table>> ThemeService<'a, C> {
    pub fn new(data: &'a Path, codec: &'a C) -> Self { Self { data, codec } }

    pub fn catalog(&self) -> (ThemeCatalog, Vec<String>) {
        ThemeCatalog::scan(&self.data.join("themes"))
    }

    pub fn read(&self, dark: bool, known: Option<&str>) -> Option<ThemeSnapshot> {
        let raw = optional_document(&self.codec.config_path(self.data));
        let settings = raw.as_ref().ok().and_then(|c| self.codec.config(c.as_deref()).ok());
        let valid = settings.is_some();
        let config = settings.unwrap_or_default();
        let source = ProfileSource::read(self.data, self.codec, &config);
        let themes = self.data.join("themes");
        let files = theme_files(&themes, source.as_ref().ok().map(|s| s.path.as_path()));
        let revision = revision(self.data, dark, &raw, &source, files);
        if known == Some(revision.as_str()) { return None; }
        let preferred = preferred(&config, dark);
        let mut notices = Vec::new();
        if !valid { notices.push("Appearance preferences could not be read; using defaults".into()); }
        let profile = source.as_ref().map_err(|e| omgui_util_api::error::err(Errc::Io, format!("Read active profile: {e}"))).and_then(ProfileSource::profile);
        let editable = valid && profile.is_ok();
        let (appearance, profile_name) = match profile {
            Ok((profile, warnings)) => {
                notices.extend(warnings);
                let (name, appearance) = self.codec.appearance(profile);
                (appearance, (valid && !name.trim().is_empty()).then_some(name))
            }
            Err(e) => { notices.push(e.to_string()); (Appearance::default(), None) }
        };
        let target = editable.then(|| theme_target(&config, dark, &appearance, files));
        let profile_fonts = source.ok().map(|profile| profile.path.with_file_name("fonts"));
        Some(self.describe(&appearance, preferred, profile_fonts.as_deref(), notices, (revision, target, profile_name)))
    }

    fn describe(
        &self, appearance: &Appearance, preferred: Variant, profile_fonts: Option<&Path>, mut notices: Vec<String>,
        (revision, target, profile_name): (String, Option<ThemeTarget>, Option<String>),
    ) -> ThemeSnapshot {
        let (catalog, warnings) = self.catalog();
        notices.extend(warnings);
        let (set, mut wire, errors) = wire::resolve(&catalog, appearance, preferred);
        let mut choices: Vec<_> = THEMES.iter().map(|&(id, name, _)| ThemeChoice { id: id.into(), name: name.into(), extends: None }).collect();
        choices.extend(catalog.user_themes().iter().map(|t| ThemeChoice { id: t.id.clone(), name: t.name.clone(), extends: t.extends.clone() }));
        let active = if choices.iter().any(|c| c.id == appearance.theme.as_str()) { appearance.theme.0.clone() } else { ThemeRef::SYSTEM.into() };
        notices.extend(errors.into_iter().map(|e| e.to_string()));
        let assets = assets::collect(&set, profile_fonts, &mut wire, &mut notices);
        notices.truncate(DIAGNOSTICS);
        for notice in &mut notices {
            if !notice.starts_with("Theme:") { notice.insert_str(0, "Theme: "); }
            notice.truncate(notice.floor_char_boundary(2048));
        }
        ThemeSnapshot {
            schema_version: SCHEMA_VERSION,
            revision, target, active, profile_name, variant: set.variant.as_str(), choices, values: wire.values,
            overrides: wire.overrides, sources: wire.sources, recipes: wire.recipes, notices, assets,
        }
    }

    fn open(&self, target: &ThemeTarget) -> Result<Opened<'a, C>> {
        let path = self.codec.config_path(self.data);
        let raw = optional_document(&path).context("Read appearance preferences")?;
        let config = self.codec.config(raw.as_deref()).context("Read appearance preferences")?;
        Errc::Conflict.reject_if(target.profile_slug != config.profile,
            "The active profile changed. Review the profile before editing its theme.")?;
        let preferred = preferred(&config, target.system_dark);
        let source = ProfileSource::read(self.data, self.codec, &config).context("Read active profile")?;
        let (name, before) = self.codec.appearance(source.profile()?.0);
        let files = theme_files(&self.data.join("themes"), Some(&source.path));
        Errc::Conflict.reject_if(theme_target(&config, target.system_dark, &before, files) != *target,
            "The theme changed. Review the current theme before trying again.")?;
        Ok(Opened { config_path: path, raw, config, preferred, source, name, before })
    }

    fn revise(&self, catalog: &ThemeCatalog, appearance: &mut Appearance, preferred: Variant, command: ThemeCommand) -> Result<()> {
        match command {
            ThemeCommand::Select { id } => {
                Errc::InvalidArgument.reject_if(!builtin(&id) && catalog.user_theme(&id).is_none(), "Unknown theme")?;
                appearance.theme = ThemeRef(id);
            }
            ThemeCommand::Override { key, value } => {
                if key.len() > 128 || !key.contains('.') || !key.split('.').all(|part| !part.is_empty()
                    && part.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))) {
                    return fail(Errc::InvalidArgument, "Invalid theme token name");
                }
                let value = value.as_deref().map(|input| checked_value(&key, input)).transpose()?;
                crate::set_override(&mut appearance.overrides, &key, value);
            }
            ThemeCommand::Plain { value } => {
                let base = if value { false } else {
                    let id = appearance.theme.as_str();
                    ThemeCatalog::resolve_theme(id, &catalog.theme_chain(id), preferred, |_, _, _| {}).0.window.plain
                };
                crate::set_override(&mut appearance.overrides, "window.plain", (value || base).then_some(Value::Boolean(value)));
            }
            ThemeCommand::Save { .. } | ThemeCommand::Export { .. } | ThemeCommand::Delete { .. } =>
                return fail(Errc::InvalidArgument, "Theme files can't be changed from a draft"),
        }
        Ok(())
    }

    fn draft(&self, opened: &Opened<'a, C>, system_dark: bool, commands: Vec<ThemeCommand>) -> Result<(Appearance, Variant)> {
        Errc::InvalidArgument.reject_if(commands.len() > MAX_DRAFT_EDITS, "Too many theme changes")?;
        let follows_system = opened.clears_color_scheme(&commands);
        let preferred = match follows_system {
            true if system_dark => Variant::Dark,
            true => Variant::Light,
            false => opened.preferred,
        };
        let (catalog, _) = self.catalog();
        let mut appearance = opened.before.clone();
        for command in commands { self.revise(&catalog, &mut appearance, preferred, command)?; }
        Ok((appearance, preferred))
    }

    pub fn preview(&self, target: &ThemeTarget, commands: Vec<ThemeCommand>) -> Result<ThemeSnapshot> {
        let opened = self.open(target)?;
        let (appearance, preferred) = self.draft(&opened, target.system_dark, commands)?;
        let mut hash = DefaultHasher::new();
        (&target.revision, preferred == Variant::Dark, appearance.theme.as_str(), appearance.overrides.to_string()).hash(&mut hash);
        let fonts = opened.source.path.with_file_name("fonts");
        Ok(self.describe(&appearance, preferred, Some(&fonts), Vec::new(), (format!("{:016x}", hash.finish()), None, Some(opened.name))))
    }

    pub fn save_with(&self, target: &ThemeTarget, commands: Vec<ThemeCommand>, save: impl FnOnce(Appearance) -> Result<()>) -> Result<()> {
        let opened = self.open(target)?;
        let clears = opened.clears_color_scheme(&commands);
        let appearance = self.draft(&opened, target.system_dark, commands)?.0;
        if clears { opened.clear_color_scheme()?; }
        save(appearance).inspect_err(|_| if clears { let _ = opened.restore_color_scheme(); })
    }

    pub fn edit(&self, target: &ThemeTarget, command: ThemeCommand) -> Result<()> {
        let opened = self.open(target)?;
        let preferred = opened.preferred;
        let dir = self.data.join("themes");
        let mut appearance = opened.before.clone();
        match command {
            ThemeCommand::Save { id, name, include_sizing, extend } => {
                validate_id(&id)?;
                let options = crate::SaveOptions { variant: preferred, include_sizing, extend };
                appearance = ThemeCatalog::scan(&dir).0.save_as_theme_named(&dir, &id, validate_name(&name)?, &appearance, options)
                    .context("Save theme")?;
            }
            ThemeCommand::Export { id, name } => {
                validate_id(&id)?;
                let set = ThemeCatalog::scan(&dir).0.resolve(&appearance, preferred).0;
                return crate::export_theme_named(&dir, &id, validate_name(&name)?, &set).context("Export theme");
            }
            ThemeCommand::Delete { id } => {
                validate_id(&id)?;
                crate::delete_theme(&dir, &id).context("Delete theme")?;
                if appearance.theme.as_str() == id { appearance.theme = ThemeRef::default(); }
            }
            command => {
                let clears = opened.clears_color_scheme(std::slice::from_ref(&command));
                self.revise(&self.catalog().0, &mut appearance, preferred, command)?;
                if clears { opened.clear_color_scheme()?; }
            }
        }
        if appearance != opened.before { opened.source.write(&appearance)?; }
        Ok(())
    }
}
