use crate::app::schema::Appearance;
use omgui_settings_api::theme::{valid_control_id, valid_slug};
use super::{Button, Stamp, TileDef, invalid};
use omgui_util_api::error::{Context, Errc, Result, fail};
use omgui_fs::write_atomic;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use toml::{Table, Value};

mod archive;
mod buttons;

pub const PROFILE_VERSION: u32 = 2;
mod tiles;

pub use tiles::{TileInstance, next_tile_tab, parse_tile_tab, tile_tab};

pub const PROFILE_FILE: &str = "profile.toml";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    #[default]
    Local,
    Imported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Topbar,
    Composer,
    Tile,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bar {
    pub id: String,
    pub place: Place,
    pub buttons: Vec<String>,
}

pub const PINNED_COMPOSER_BAR: &str = "pinned";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityBarPlacement {
    Auto,
    Left,
    Right,
    Top,
    Bottom,
    #[default]
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TilePresentation {
    #[default]
    Preset,
    Compact,
    Detailed,
}

impl TilePresentation {
    pub fn compact(self, chat_first: bool) -> bool {
        match self {
            Self::Preset => chat_first,
            Self::Compact => true,
            Self::Detailed => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default = "current_version")]
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat_first: bool,
    #[serde(default, skip_serializing_if = "super::schema::is_default")]
    pub transcript_style: TilePresentation,
    #[serde(default, skip_serializing_if = "super::schema::is_default")]
    pub composer_style: TilePresentation,
    #[serde(default, skip_serializing_if = "super::schema::is_default")]
    pub sidebar_style: TilePresentation,
    #[serde(default = "super::schema::yes")]
    pub show_usage_summary: bool,
    #[serde(default = "super::schema::yes")]
    pub show_single_tab: bool,
    #[serde(default)]
    pub activity_bar: ActivityBarPlacement,
    #[serde(default = "super::schema::yes")]
    pub activity_labels: bool,
    #[serde(default = "super::schema::yes")]
    pub compact_sessions: bool,
    #[serde(default = "Profile::default_activity_pins")]
    pub activity_pins: Vec<String>,
    #[serde(rename = "theme", default)]
    pub appearance: Appearance,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub bars: Vec<Bar>,
    #[serde(default)]
    pub buttons: Vec<Button>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiles: Vec<TileDef>,
}

impl Profile {
    pub const DEFAULT_ACTIVITY_PINS: [&str; 12] = [
        "action.panels", "chat", "files", "diff", "agents", "terminal",
        "action.pins", "action.spacer", "action.commands", "action.layout", "action.configs", "action.settings",
    ];

    pub fn default_activity_pins() -> Vec<String> {
        Self::DEFAULT_ACTIVITY_PINS.into_iter().map(str::to_owned).collect()
    }

    pub fn new(appearance: Appearance, chat_first: bool) -> Self {
        let mut profile = Self { appearance, chat_first, ..Self::default() };
        if chat_first { profile.layout = Layout::chat_first(); }
        profile
    }
}

impl Default for Profile {
    fn default() -> Self {
        Table::from_iter([("name".to_owned(), Value::String("Default".into()))])
            .try_into().expect("profile defaults deserialize")
    }
}

fn current_version() -> u32 { PROFILE_VERSION }

fn slug_from_name(name: &str) -> String {
    let slug: String = name.chars().filter_map(|c| match c {
        '-' | '_' | ' ' => Some('-'),
        c if c.is_ascii_alphanumeric() => Some(c.to_ascii_lowercase()),
        _ => None,
    }).take(ProfileStore::MAX_SLUG_LEN).collect();
    if valid_slug(&slug) { slug } else { "profile".to_owned() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileStamp {
    pub modified: SystemTime,
    pub len: u64,
    pub fingerprint: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ProfileStamps {
    pub profile: Option<ProfileStamp>,
    pub scripts: BTreeMap<PathBuf, Stamp>,
    pub fonts: BTreeMap<PathBuf, Stamp>,
}

#[derive(Clone, Debug)]
pub struct ProfileStore {
    root: PathBuf,
}

impl ProfileStore {
    pub const MAX_SLUG_LEN: usize = 128;

    pub fn new(root: PathBuf) -> Self { Self { root } }

    pub fn seed(&self, config: &super::Config) -> Profile {
        Profile::new(config.legacy_theme.clone().unwrap_or_default(), !self.root.exists())
    }

    pub fn dir(&self, slug: &str) -> PathBuf { self.root.join(slug) }

    pub fn path(&self, slug: &str) -> PathBuf { self.dir(slug).join(PROFILE_FILE) }

    pub fn valid_profile_slug(slug: &str) -> bool {
        slug.len() <= Self::MAX_SLUG_LEN && valid_slug(slug)
    }

    fn check_slug(slug: &str) -> Result<()> {
        Self::valid_profile_slug(slug).then_some(()).ok_or_else(|| invalid("slug", format!(
            "{slug:?} is not a valid profile slug ([a-z0-9-]+, at most {} characters, not a reserved Windows name)", Self::MAX_SLUG_LEN)))
    }

    fn entries(&self) -> impl Iterator<Item = (String, std::fs::DirEntry)> {
        std::fs::read_dir(&self.root).into_iter().flatten().flatten()
            .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry)))
    }

    fn slugs(&self) -> impl Iterator<Item = String> {
        self.entries().filter_map(|(slug, entry)| (Self::valid_profile_slug(&slug) && entry.path().is_dir()).then_some(slug))
    }

    pub fn list_with(&self, known: Option<(&str, &str)>) -> Vec<(String, String)> {
        self.list_with_warnings(known).0
    }

    pub fn list_with_warnings(&self, known: Option<(&str, &str)>) -> (Vec<(String, String)>, Vec<String>) {
        let (mut rows, mut warnings) = (Vec::new(), Vec::new());
        for (slug, entry) in self.entries().filter(|(slug, entry)| valid_slug(slug) && entry.path().is_dir()) {
            if slug.len() > Self::MAX_SLUG_LEN {
                warnings.push(format!(
                    "Profile folder name exceeds {} characters. Rename {} to an unused short name like work-1 and refresh profiles",
                    Self::MAX_SLUG_LEN, entry.path().display()
                ));
                continue;
            }
            let name = match known {
                Some((id, name)) if id == slug => name.to_owned(),
                _ => self.load(&slug).map_or_else(|_| slug.clone(), |profile| profile.name),
            };
            rows.push((slug, name));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        (rows, warnings)
    }

    pub fn load(&self, slug: &str) -> Result<Profile> {
        self.load_with_warnings(slug).map(|(profile, _)| profile)
    }

    pub fn load_with_warnings(&self, slug: &str) -> Result<(Profile, Vec<String>)> {
        Self::check_slug(slug)?;
        let path = self.path(slug);
        let Some(bytes) = omgui_fs::read_optional(&path).with_context(|| format!("can't read {}", path.display()))? else {
            return fail(Errc::NotFound, format!("no profile `{slug}`"));
        };
        Self::decode_with(&bytes, |file| buttons::local_source(&self.dir(slug), file))
    }

    pub fn decode(bytes: &[u8]) -> Result<(Profile, Vec<String>)> {
        Self::decode_with(bytes, |_| None)
    }

    fn decode_with(bytes: &[u8], mut source: impl FnMut(&Path) -> Option<String>) -> Result<(Profile, Vec<String>)> {
        let (mut doc, version) = super::document(bytes, "profile", PROFILE_VERSION)?;
        let mut warnings = Vec::new();
        let mut buttons = if version == Some(PROFILE_VERSION) {
            decode_controls::<Button>(&mut doc, "buttons", "Button", &mut warnings)?
        } else {
            decode_controls::<buttons::OldButton>(&mut doc, "buttons", "Button", &mut warnings)?
                .into_iter().filter_map(|old| match old.migrate(&mut source) {
                    Ok(button) => Some(button),
                    Err(reason) => { warnings.push(format!("Button skipped: {reason}")); None }
                }).collect()
        };
        super::button_validation::retain_buttons(&mut buttons, false, &mut warnings);
        let bars = decode_controls::<Bar>(&mut doc, "bars", "Bar", &mut warnings)?;
        let mut tiles = decode_controls::<TileDef>(&mut doc, "tiles", "Tile", &mut warnings)?;
        super::button_validation::retain_valid_tiles(&mut tiles, &mut warnings);
        let profile: Profile = serde_path_to_error::deserialize(doc).map_err(super::field_error)?;
        Ok((Profile { buttons, bars, tiles, ..profile }, warnings))
    }

    fn encode(profile: &Profile) -> Result<String> {
        let mut profile = std::borrow::Cow::Borrowed(profile);
        if profile.version != PROFILE_VERSION { profile.to_mut().version = PROFILE_VERSION; }
        toml::to_string(profile.as_ref()).map_err(|e| omgui_util_api::error::err(Errc::Internal, format!("can't serialize the profile: {e}")))
    }

    pub fn save(&self, slug: &str, profile: &Profile) -> Result<()> {
        Self::check_slug(slug)?;
        let path = self.path(slug);
        write_atomic(&path, Self::encode(profile)?.as_bytes(), None).with_context(|| format!("can't write {}", path.display()))
    }

    fn create_with(&self, name: &str, profile: &Profile, fill: impl FnOnce(&Path) -> Result<()>) -> Result<String> {
        let slug = self.free_slug(slug_from_name(name));
        let mut profile = profile.clone();
        profile.name = name.to_owned();
        profile.version = PROFILE_VERSION;
        self.stage(&slug, |staging| {
            fill(staging)?;
            write_atomic(&staging.join(PROFILE_FILE), Self::encode(&profile)?.as_bytes(), None)
                .with_context(|| staging.display())
        })?;
        Ok(slug)
    }

    fn stage(&self, slug: &str, populate: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        std::fs::create_dir_all(&self.root).with_context(|| self.root.display())?;
        let staging = tempfile::Builder::new().prefix(".staging-").tempdir_in(&self.root)
            .with_context(|| self.root.display())?;
        populate(staging.path())?;
        std::fs::rename(staging.path(), self.dir(slug))
            .with_context(|| format!("can't move {} into place", staging.path().display()))?;
        let _ = staging.keep();
        Ok(())
    }

    pub fn create(&self, name: &str, profile: &Profile) -> Result<String> {
        self.create_with(name, profile, |_| Ok(()))
    }

    pub fn create_from(&self, name: &str, profile: &Profile, source_slug: &str) -> Result<String> {
        Self::check_slug(source_slug)?;
        let source = self.dir(source_slug);
        self.create_with(name, profile, |staging| {
            copy_tree(&source.join("scripts"), &staging.join("scripts"))?;
            copy_tree(&source.join("fonts"), &staging.join("fonts"))
        })
    }

    pub fn rename(&self, slug: &str, name: &str) -> Result<()> {
        Self::check_slug(slug)?;
        if name.trim().is_empty() {
            return Err(invalid("name", "must not be empty"));
        }
        let mut profile = self.load(slug)?;
        profile.name = name.to_owned();
        self.save(slug, &profile)
    }

    pub fn delete(&self, slug: &str, active_slug: &str) -> Result<()> {
        Self::check_slug(slug)?;
        if slug == active_slug {
            return fail(Errc::Busy, format!("profile `{slug}` is active and can't be deleted"));
        }
        Errc::Rejected.reject_if(self.slugs().nth(1).is_none(), "refusing to delete the last profile")?;
        let dir = self.dir(slug);
        std::fs::remove_dir_all(&dir).with_context(|| dir.display())
    }

    pub fn stamps(&self, slug: &str) -> ProfileStamps {
        let mut stamps = ProfileStamps::default();
        if Self::valid_profile_slug(slug) {
            stamps.profile = self.profile_stamp(slug);
            scan_dir(&self.dir(slug).join("scripts"), &mut stamps.scripts, true);
            scan_dir(&self.dir(slug).join("fonts"), &mut stamps.fonts, false);
        }
        stamps
    }

    pub fn profile_stamp(&self, slug: &str) -> Option<ProfileStamp> {
        if !Self::valid_profile_slug(slug) {
            return None;
        }
        let path = self.path(slug);
        let meta = std::fs::metadata(&path).ok()?;
        let bytes = std::fs::read(&path).ok()?;
        Some(ProfileStamp { modified: meta.modified().ok()?, len: meta.len(), fingerprint: fingerprint(&bytes) })
    }

    pub fn recover(&self, slug: &str, profile: &Profile) -> Result<PathBuf> {
        Self::check_slug(slug)?;
        let bytes = Self::encode(profile)?;
        let dir = self.root.join(".recovery");
        std::fs::create_dir_all(&dir).with_context(|| dir.display())?;
        for _ in 0..100 {
            let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
            let path = dir.join(format!("{slug}.{stamp}.toml"));
            if path.exists() {
                continue;
            }
            write_atomic(&path, bytes.as_bytes(), None).with_context(|| format!("can't write {}", path.display()))?;
            return Ok(path);
        }
        fail(Errc::Io, format!("can't find a free recovery file name in {}", dir.display()))
    }

    pub fn export(&self, slug: &str, dest: &Path) -> Result<Vec<String>> {
        let profile = self.load(slug)?;
        self.export_snapshot(slug, &profile, dest)
    }

    pub fn export_snapshot(&self, slug: &str, profile: &Profile, dest: &Path) -> Result<Vec<String>> {
        Self::check_slug(slug)?;
        archive::export(self, slug, profile, dest)
    }

    pub fn import(&self, src: &Path) -> Result<(String, Vec<String>)> {
        archive::import(self, src)
    }

    fn themes_dir(&self) -> PathBuf { self.root.parent().unwrap_or(Path::new("")).join("themes") }

    fn free_slug(&self, base: String) -> String {
        let taken: HashSet<_> = self.entries().map(|(slug, _)| slug.to_ascii_lowercase()).collect();
        available_name(base, Self::MAX_SLUG_LEN, |slug| {
            !matches!(slug, "new" | "import" | "export" | "preview-chat-first") && Self::valid_profile_slug(slug) && !taken.contains(slug)
        })
    }
}

fn available_name(base: String, max_len: usize, free: impl Fn(&str) -> bool) -> String {
    if free(&base) { return base; }
    (2u32..).map(|n| {
        let suffix = format!("-{n}");
        format!("{}{suffix}", &base[..base.len().min(max_len - suffix.len())])
    }).find(|candidate| free(candidate)).expect("free name")
}

fn decode_controls<T: serde::de::DeserializeOwned>(
    doc: &mut Table,
    key: &str,
    label: &str,
    warnings: &mut Vec<String>,
) -> Result<Vec<T>> {
    let entries = match doc.remove(key) {
        None => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(value) => return Err(invalid(key, format!("must be an array, found {value}"))),
    };
    let mut kept = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        let id = entry.get("id").and_then(Value::as_str).map(str::to_owned);
        match serde_path_to_error::deserialize::<_, T>(entry) {
            Ok(control) => kept.push(control),
            Err(error) => {
                let path = error.path().to_string();
                let id = id.map_or_else(String::new, |id| format!(" `{id}`"));
                let prefix = if path == "." { String::new() } else { format!("{path}: ") };
                warnings.push(format!("{label} #{index}{id} skipped: {prefix}{}", error.inner().message()));
            }
        }
    }
    Ok(kept)
}

fn walk_files(root: &Path, mut visit: impl FnMut(&Path, std::fs::DirEntry)) {
    if !std::fs::symlink_metadata(root).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else { continue };
        for entry in read.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                visit(path.strip_prefix(root).unwrap(), entry);
            }
        }
    }
}

const MAX_SCRIPT_STAMP_BYTES: u64 = 1024 * 1024;

fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |hash, &b| (hash ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

fn read_bounded(path: &Path, bytes: &mut Vec<u8>, size: u64, limit: u64) -> std::io::Result<bool> {
    if size > limit { return Ok(false); }
    bytes.clear();
    bytes.reserve(size as usize);
    let count = File::open(path)?.take(limit + 1).read_to_end(bytes)?;
    Ok(count as u64 <= limit)
}

fn scan_dir(dir: &Path, out: &mut BTreeMap<PathBuf, Stamp>, fingerprint_scripts: bool) {
    let mut bytes = Vec::new();
    walk_files(dir, |rel, entry| {
        let Ok(meta) = entry.metadata() else { return };
        let Ok(modified) = meta.modified() else { return };
        let stamp = if fingerprint_scripts && read_bounded(&entry.path(), &mut bytes, meta.len(), MAX_SCRIPT_STAMP_BYTES).unwrap_or(false) {
            fingerprint(&bytes)
        } else {
            meta.len()
        };
        out.insert(rel.to_path_buf(), (modified, stamp));
    });
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    let Some(meta) = omgui_fs::optional(src.symlink_metadata()).with_context(|| src.display())? else { return Ok(()) };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(dst).with_context(|| dst.display())?;
    for entry in std::fs::read_dir(src).with_context(|| src.display())? {
        let entry = entry.with_context(|| src.display())?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).with_context(|| path.display())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let to = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_tree(&path, &to)?;
        } else {
            std::fs::copy(&path, &to).with_context(|| format!("can't copy {} to {}", path.display(), to.display()))?;
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Tile {
    Split {
        split: Axis,
        ratio: f32,
        a: Box<Self>,
        b: Box<Self>,
    },
    Stack {
        tabs: Vec<String>,
        #[serde(default)]
        active: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    Row,
    Column,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HiddenStack {
    pub tabs: Vec<String>,
    pub active: usize,
    pub beside: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside_end: Option<String>,
    pub axis: Axis,
    pub after: bool,
    pub ratio: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowTab {
    pub tab: String,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub main: Tile,
    #[serde(default)]
    pub hidden: Vec<HiddenStack>,
    #[serde(default)]
    pub windows: Vec<WindowTab>,
}

impl Layout {
    pub const CHAT_FIRST_NAV_RATIO: f32 = 272.0 / 1280.0;
    pub const CHAT_FIRST_INSPECTOR_RATIO: f32 = 736.0 / 1008.0;

    pub fn chat_first() -> Self {
        Self {
            main: Tile::row(Self::CHAT_FIRST_NAV_RATIO, Tile::stack(&["sidebar"]), Tile::stack(&["chat"])),
            hidden: vec![HiddenStack {
                tabs: vec!["btw".to_owned()],
                active: 0,
                beside: "chat".to_owned(),
                beside_end: None,
                axis: Axis::Row,
                after: true,
                ratio: Self::CHAT_FIRST_INSPECTOR_RATIO,
            }],
            windows: Vec::new(),
        }
    }
}

impl Tile {
    fn stack(tabs: &[&str]) -> Self {
        Self::Stack { tabs: tabs.iter().copied().map(str::to_owned).collect(), active: 0 }
    }

    fn row(ratio: f32, a: Self, b: Self) -> Self {
        Self::Split { split: Axis::Row, ratio, a: Box::new(a), b: Box::new(b) }
    }
}

impl Default for Layout {
    fn default() -> Self {
        let inspector = Tile::stack(&["diff", "files", "terminal", "tools"]);
        Self {
            main: Tile::row(0.19, Tile::stack(&["sidebar"]), Tile::row(0.70, Tile::stack(&["chat"]), inspector)),
            hidden: Vec::new(),
            windows: Vec::new(),
        }
    }
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod tile_tests;
