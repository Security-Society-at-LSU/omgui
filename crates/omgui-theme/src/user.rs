use super::tokens::{TokenSet, color_value, export_font, override_value, visit};
use super::{ColorRole, THEMES, TextRole, Variant, builtin_tokens};
use crate::Appearance;
use omgui_settings_api::theme::{ThemeRef, valid_slug};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use omgui_util_api::error::{Context, Errc, Result};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

const LOOK_KINDS: &[&str] = &["color", "radius", "alpha", "style", "chat"];

pub const SIZING_KINDS: &[&str] = &["font", "text", "space", "scale", "layout", "line"];

const FOLDER_FILE: &str = "theme.toml";
const FONT_EXTENSIONS: &[&str] = &["ttf", "otf", "ttc"];
const MAX_THEME_BYTES: u64 = 256 * 1024;
const MAX_ASSET_BYTES: u64 = 20 * 1024 * 1024;
const MAX_ASSETS: usize = 128;
pub const MAX_THEMES: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct UserTheme {
    pub id: String,
    pub name: String,
    pub base: Variant,
    pub table: toml::Table,
    pub fonts: Vec<PathBuf>,
    pub folder: Option<PathBuf>,
    pub extends: Option<String>,
}

#[derive(Debug, Default)]
pub struct ThemeCatalog {
    themes: Vec<UserTheme>,
}

impl ThemeCatalog {
    pub fn user_themes(&self) -> &[UserTheme] { &self.themes }

    fn user_theme(&self, id: &str) -> Option<&UserTheme> {
        self.themes.binary_search_by(|t| t.id.as_str().cmp(id)).ok().map(|i| &self.themes[i])
    }

    fn theme_layer(&self, id: &str) -> Option<&UserTheme> {
        static AURORA_GLASS: LazyLock<UserTheme> = LazyLock::new(|| {
            let mut table: toml::Table = toml::from_str(include_str!("aurora-glass.toml"))
                .expect("valid Aurora Glass theme TOML");
            let Some(toml::Value::String(name)) = table.remove("name") else { panic!("missing Aurora Glass theme name") };
            let base = table.remove("base").as_ref().and_then(toml::Value::as_str).and_then(Variant::parse)
                .expect("valid Aurora Glass base variant");
            UserTheme { id: ThemeRef::AURORA_GLASS.into(), name, base, table, fonts: Vec::new(), folder: None, extends: None }
        });
        if id == ThemeRef::AURORA_GLASS { Some(&AURORA_GLASS) } else { self.user_theme(id) }
    }

    fn lineage<'a>(&'a self, theme: Option<&'a UserTheme>) -> impl Iterator<Item = &'a UserTheme> {
        std::iter::successors(theme, move |t| self.user_theme(t.extends.as_deref()?))
    }

    pub fn theme_chain(&self, id: &str) -> Vec<&UserTheme> {
        let mut chain: Vec<_> = self.lineage(self.theme_layer(id)).collect();
        chain.reverse();
        chain
    }

    pub fn theme_children(&self, id: &str) -> Vec<String> {
        self.themes.iter()
            .filter(|t| self.lineage(Some(t)).any(|parent| parent.extends.as_deref() == Some(id)))
            .map(|t| t.id.clone())
            .collect()
    }

    pub fn theme_choices(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = THEMES.iter().map(|(id, name, _)| (id.to_string(), name.to_string())).collect();
        out.extend(self.themes.iter().map(|t| (t.id.clone(), t.name.clone())));
        out
    }

    pub fn theme_font_files(&self) -> Vec<PathBuf> {
        self.themes.iter().flat_map(|t| &t.fonts).cloned().collect()
    }

    pub fn theme_value(&self, id: &str, key: &str) -> Option<toml::Value> {
        override_value(&self.theme_layer(id)?.table, key).cloned()
    }
}

pub fn themes_stamp(dir: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(dir).ok()?;
    let mut stamp = meta.modified().ok()?;
    let mut bump = |path: &Path| {
        if let Ok(m) = fs::metadata(path).and_then(|m| m.modified()) {
            stamp = stamp.max(m);
        }
    };
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            bump(&path);
            if !path.is_dir() { continue }
            bump(&path.join(FOLDER_FILE));
            for sub in ["fonts", "images", "icons"] {
                let sub = path.join(sub);
                bump(&sub);
                if let Ok(files) = fs::read_dir(&sub) {
                    for file in files.filter_map(|e| e.ok()) {
                        bump(&file.path());
                    }
                }
            }
        }
    }
    Some(stamp)
}

fn valid_id(id: &str) -> bool { id.len() <= 128 && valid_slug(id) }

pub fn local_metadata(path: &Path) -> io::Result<fs::Metadata> {
    reject_links(fs::symlink_metadata(path)?)
}

use crate::platform::reject_links;

pub fn read_local(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let meta = local_metadata(path)?;
    if !meta.is_file() || meta.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("expected a regular file of at most {limit} bytes")));
    }
    let file = crate::platform::open_local(path)?;
    let opened = reject_links(file.metadata()?)?;
    if !opened.is_file() || opened.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "theme file is no longer safe to read"));
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("file exceeds {limit} bytes")));
    }
    Ok(bytes)
}

fn local_is_file(path: &Path) -> bool { local_metadata(path).is_ok_and(|m| m.is_file()) }
fn local_is_dir(path: &Path) -> bool { local_metadata(path).is_ok_and(|m| m.is_dir()) }

pub fn local_paths(dir: &Path, limit: usize) -> io::Result<Vec<PathBuf>> {
    match local_metadata(dir) {
        Ok(meta) if meta.is_dir() => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
        Ok(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "expected a theme folder")),
    }
    let mut paths = fs::read_dir(dir)?.take(limit + 1)
        .map(|entry| entry.map(|e| e.path())).collect::<io::Result<Vec<_>>>()?;
    if paths.len() > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("too many entries (limit {limit})")));
    }
    paths.sort_unstable();
    Ok(paths)
}

impl ThemeCatalog {
    pub fn scan(dir: &Path) -> (Self, Vec<String>) {
        let mut notices = Vec::new();
        let entries = match local_paths(dir, MAX_THEMES) {
            Ok(entries) => entries,
            Err(e) => return (Self::default(), vec![format!("can't scan themes in {}: {e}", dir.display())]),
        };
        let mut themes = Vec::new();
        let mut file_ids = HashSet::new();
        let mut folders = Vec::new();
        for path in &entries {
            let Ok(meta) = local_metadata(path) else { continue };
            if meta.is_file() && path.extension().is_some_and(|ext| ext == "toml") {
                let Some(id) = path.file_stem().and_then(|s| s.to_str()) else { continue };
                file_ids.insert(id);
                themes.extend(load_theme(id, path, None, &mut notices).map_err(|e| notices.push(e)));
            } else if meta.is_dir() && local_is_file(&path.join(FOLDER_FILE)) {
                folders.push(path);
            }
        }
        for folder in folders {
            let Some(id) = folder.file_name().and_then(|s| s.to_str()) else { continue };
            if file_ids.contains(id) {
                notices.push(format!("theme folder `{}` skipped: theme file `{id}.toml` already uses id `{id}`", folder.display()));
            } else {
                let theme = load_theme(id, &folder.join(FOLDER_FILE), Some(folder), &mut notices);
                themes.extend(theme.map_err(|e| notices.push(e)));
            }
        }
        themes.sort_by(|a, b| a.id.cmp(&b.id));
        let by_id: HashMap<_, _> = themes.iter().map(|t| (t.id.as_str(), t)).collect();
        let mut skipped = HashSet::new();
        for theme in &themes {
            if skipped.contains(&theme.id) || theme.extends.is_none() { continue; }
            let mut path = Vec::new();
            let mut current = theme;
            while let Some(parent) = current.extends.as_deref() {
                path.push(current.id.as_str());
                if let Some(start) = path.iter().position(|&id| id == parent) {
                    skipped.extend(path[start..].iter().map(|id| (*id).to_owned()));
                    path.push(parent);
                    notices.push(format!("theme cycle: {}", path[start..].join(" -> ")));
                    break;
                }
                let Some(next) = by_id.get(parent) else { break };
                current = next;
            }
        }

        let mut too_deep = Vec::new();
        let mut bases = Vec::new();
        'themes: for (i, theme) in themes.iter().enumerate() {
            if skipped.contains(&theme.id) || theme.extends.is_none() { continue; }
            let mut root = theme;
            let mut depth = 1;
            while let Some(parent) = root.extends.as_deref() {
                let Some(next) = by_id.get(parent).filter(|_| !skipped.contains(parent)) else {
                    notices.push(format!("theme `{}` skipped: extends `{parent}` not found", theme.id));
                    skipped.insert(theme.id.clone());
                    continue 'themes;
                };
                depth += 1;
                root = next;
            }
            if depth > 8 {
                too_deep.push(&theme.id);
            } else {
                bases.push((i, root.base));
            }
        }
        for id in too_deep {
            notices.push(format!("theme `{id}` skipped: extends chain deeper than 8"));
            skipped.insert(id.clone());
        }
        for (i, base) in bases { themes[i].base = base; }
        themes.retain(|t| !skipped.contains(&t.id));
        (Self { themes }, notices)
    }
}

fn load_theme(id: &str, path: &Path, folder: Option<&Path>, notices: &mut Vec<String>) -> Result<UserTheme, String> {
    let shown = folder.unwrap_or(path).display();
    let fonts = folder.and_then(|dir| asset_paths(&dir.join("fonts"), FONT_EXTENSIONS)
        .map_err(|e| notices.push(format!("can't scan fonts in {shown}: {e}"))).ok()).unwrap_or_default();
    if !valid_id(id) {
        return Err(format!("theme file `{shown}` skipped: id must be lowercase ASCII letters, digits or `-`"));
    }
    if THEMES.iter().any(|(builtin, ..)| *builtin == id) {
        return Err(format!("theme file `{shown}` skipped: id `{id}` clashes with a built-in theme"));
    }
    let text = read_local(path, MAX_THEME_BYTES)
        .and_then(|bytes| String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)))
        .map_err(|e| format!("theme file `{}` unreadable: {e}", path.display()))?;
    let mut table: toml::Table = toml::from_str(&text)
        .map_err(|e| format!("theme file `{}` has invalid TOML: {e}", path.display()))?;
    let skipped = |why: &str| format!("theme `{id}` skipped: {why}");
    let (base, extends) = match (table.remove("base"), table.remove("extends")) {
        (Some(_), Some(_)) => return Err(skipped("set `base` or `extends`, not both")),
        (None, Some(toml::Value::String(parent))) => {
            if THEMES.iter().any(|(builtin, ..)| *builtin == parent) {
                return Err(skipped(&format!("`extends` cannot name built-in theme `{parent}`")));
            }
            (Variant::Dark, Some(parent))
        }
        (None, Some(_)) => return Err(skipped("`extends` must name another user theme")),
        (base, None) => base.as_ref().and_then(toml::Value::as_str).and_then(Variant::parse)
            .map(|base| (base, None))
            .ok_or_else(|| skipped("`base` must be \"dark\" or \"light\", or set `extends`"))?,
    };
    let folder = folder.map(|dir| std::path::absolute(dir).unwrap_or_else(|_| dir.to_owned()));
    let name = match table.remove("name") {
        Some(toml::Value::String(name)) if !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control) => name,
        Some(_) => { notices.push(format!("theme `{id}` has an invalid display name; using its id")); id.to_owned() }
        None => id.to_owned(),
    };
    Ok(UserTheme { id: id.to_owned(), name, base, table, fonts, folder, extends })
}

pub fn asset_paths(dir: &Path, extensions: &[&str]) -> io::Result<Vec<PathBuf>> {
    Ok(local_paths(dir, MAX_ASSETS)?.into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|ext| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e))))
        .filter(|p| local_is_file(p))
        .map(|p| std::path::absolute(&p).unwrap_or(p))
        .collect())
}

fn write_theme(dir: &Path, id: &str, name: &str, set: &TokenSet, mut table: toml::Table, icon_dir: Option<&Path>, standalone: bool) -> Result<()> {
    let fonts = if standalone { &set.fonts[..] } else { &[] };
    let images = set.ground.as_ref().filter(|_| standalone).and_then(|g| g.image.as_ref()).map_or(&[][..], std::slice::from_ref);
    let icons = icon_dir.filter(|_| standalone).map(|dir| asset_paths(dir, &["svg"])).transpose()?.unwrap_or_default();
    if !valid_id(id) || THEMES.iter().any(|(builtin, ..)| *builtin == id) {
        return Err(omgui_util_api::error::err(Errc::InvalidArgument, format!("bad user theme id `{id}`")));
    }
    if taken(dir, id) { return Err(omgui_util_api::error::err(Errc::InvalidArgument, format!("theme `{id}` already exists"))); }
    table.insert("name".into(), toml::Value::String(name.to_owned()));
    if !table.contains_key("extends") {
        table.insert("base".into(), toml::Value::String(set.variant.as_str().to_owned()));
    }
    let text = toml::to_string(&table).map_err(|e| omgui_util_api::error::err(Errc::Parse, e.to_string()))?;
    if text.len() as u64 > MAX_THEME_BYTES { return Err(omgui_util_api::error::err(Errc::InvalidArgument, "saved theme is too large")); }
    fs::create_dir_all(dir)?;
    if !local_is_dir(dir) { return Err(omgui_util_api::error::err(Errc::InvalidArgument, "unsafe themes directory")); }
    let custom = override_value(&table, "icon.set").and_then(toml::Value::as_str) == Some("custom");
    if fonts.is_empty() && images.is_empty() && icons.is_empty() && !custom {
        let path = dir.join(format!("{id}.toml"));
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(text.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&path).map_err(|e| e.error).context(path.display())?;
    } else {
        let folder = dir.join(id);
        fs::create_dir(&folder)?;
        let publish = || -> Result<()> {
            for (sub, files) in [("fonts", fonts), ("images", images), ("icons", icons.as_slice())] {
                if files.is_empty() { continue }
                let sub_dir = folder.join(sub);
                fs::create_dir(&sub_dir)?;
                let mut used = HashSet::new();
                let mut total = 0;
                for (i, src) in files.iter().enumerate() {
                    let Some(file) = src.file_name() else { continue };
                    let mut dest = sub_dir.join(file);
                    if sub == "fonts" && !used.insert(file.to_string_lossy().to_ascii_lowercase()) {
                        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("ttf");
                        dest = sub_dir.join(format!(".font-{i}.{ext}"));
                    }
                    let bytes = read_local(src, MAX_ASSET_BYTES).context(src.display())?;
                    total += bytes.len() as u64;
                    if total > 32 * 1024 * 1024 { return Err(omgui_util_api::error::err(Errc::InvalidArgument, format!("theme {sub} exceed 32 MiB"))); }
                    let mut out = fs::OpenOptions::new().create_new(true).write(true).open(dest)?;
                    out.write_all(&bytes)?;
                }
            }
            omgui_fs::write_atomic(&folder.join(FOLDER_FILE), text.as_bytes(), None).context(folder.display())?;
            Ok(())
        };
        if let Err(e) = publish() {
            let _ = fs::remove_dir_all(&folder);
            return Err(e);
        }
    }
    Ok(())
}

pub struct SaveOptions {
    pub variant: Variant,
    pub include_sizing: bool,
    pub extend: bool,
}

impl ThemeCatalog {
    pub fn save_as_theme(&self, dir: &Path, name: &str, current: &Appearance, variant: Variant, include_sizing: bool, extend: bool) -> Result<(String, Appearance)> {
        let id = slug_free(dir, slugify(name));
        let options = SaveOptions { variant, include_sizing, extend };
        self.save_as_theme_named(dir, &id, name, current, options).map(|appearance| (id, appearance))
    }

    pub fn save_as_theme_named(&self, dir: &Path, id: &str, name: &str, current: &Appearance, options: SaveOptions) -> Result<Appearance> {
        let SaveOptions { variant, include_sizing, extend } = options;
        let moved = |k: &str| {
            let kind = k.split('.').next().unwrap_or("");
            LOOK_KINDS.contains(&kind) || (include_sizing && SIZING_KINDS.contains(&kind))
        };
        let chain = self.theme_chain(current.theme.as_str());
        let extend = extend && self.user_theme(current.theme.as_str()).is_some();
        if extend && chain.len() >= 8 { return Err(omgui_util_api::error::err(Errc::InvalidArgument, "extends chain would be deeper than 8")); }
        let (mut set, _) = Self::resolve_theme(current.theme.as_str(), &chain, variant, |_, _, _| {});
        let icon_dir = set.icon.dir.clone();
        let parent_styles = extend.then(|| set.styles.clone());
        let mut table = toml::Table::new();
        let mut save_fonts = |set: &TokenSet| {
            for &role in TextRole::ALL {
                table.insert(format!("font.{role}"), export_font(set.font(role)));
            }
        };
        if !extend && !include_sizing && !chain.is_empty() { save_fonts(&set); }
        let _ = set.apply_table(&current.overrides);
        if !extend && include_sizing { save_fonts(&set); }
        if extend {
            table.insert("extends".into(), toml::Value::String(current.theme.as_str().to_owned()));
        } else if !chain.is_empty() {
            for theme in chain {
                visit("", &theme.table, &mut |key, value| {
                    if key.starts_with("font.") { return; }
                    let key = if key.starts_with("ground.") {
                        let canonical = format!("window.{key}");
                        if override_value(&theme.table, &canonical).is_some() { return; }
                        canonical
                    } else { key };
                    copy_key(&mut table, &set, key, value);
                });
            }
            if let Some(image) = set.ground.as_ref().and_then(|g| g.image.as_ref()).and_then(|p| p.file_name()) {
                table.insert("window.ground.image".into(), toml::Value::String(format!("images/{}", image.to_string_lossy())));
            }
            if set.icon.dir.is_some() {
                table.insert("icon.set".into(), toml::Value::String("custom".into()));
            }
        }
        visit("", &current.overrides, &mut |key, value| {
            if !moved(&key) || (!extend && key.starts_with("font.")) { return; }
            copy_key(&mut table, &set, key, value);
        });
        let builtin = builtin_tokens(set.variant);
        let styles = set.export_styles(Some(parent_styles.as_ref().unwrap_or(&builtin.styles)));
        if !styles.is_empty() { table.insert("style".into(), toml::Value::Table(styles)); }
        write_theme(dir, id, name, &set, table, icon_dir.as_deref(), !extend)?;
        let overrides = current.overrides.iter().filter(|(k, _)| !moved(k))
            .map(|(k, value)| (k.clone(), value.clone())).collect();
        Ok(Appearance { theme: ThemeRef(id.to_owned()), overrides })
    }
}

pub fn export_theme(dir: &Path, name: &str, set: &TokenSet) -> Result<String> {
    let id = slug_free(dir, slugify(name));
    export_theme_named(dir, &id, name, set).map(|()| id)
}

pub fn export_theme_named(dir: &Path, id: &str, name: &str, set: &TokenSet) -> Result<()> {
    write_theme(dir, id, name, set, set.export_table(), set.icon.dir.as_deref(), true)
}

fn copy_key(table: &mut toml::Table, set: &TokenSet, key: String, value: &toml::Value) {
    if key.starts_with("style.") { return }
    let key = key.strip_prefix("line.height.").map(|role| format!("line.{role}")).unwrap_or(key);
    let role = key.strip_prefix("color.").and_then(ColorRole::parse);
    let value = role.filter(|r| set.is_explicit(*r)).map_or_else(|| value.clone(), |r| color_value(set.color(r)));
    table.insert(key, value);
}

pub fn delete_theme(dir: &Path, id: &str) -> Result<()> {
    if !valid_id(id) || THEMES.iter().any(|(builtin, ..)| *builtin == id) {
        return Err(omgui_util_api::error::err(Errc::InvalidArgument, format!("bad theme id `{id}`")));
    }
    let file = dir.join(format!("{id}.toml"));
    let folder = dir.join(id);
    if !local_is_dir(dir) { return Ok(()); }
    let result = if local_is_file(&file) {
        fs::remove_file(&file)
    } else if local_is_dir(&folder) && local_is_file(&folder.join(FOLDER_FILE)) {
        fs::remove_dir_all(&folder)
    } else {
        Ok(())
    };
    match result {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut dashed = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            dashed = false;
        } else if !dashed {
            slug.push('-');
            dashed = true;
        }
        if slug.len() >= 100 { break; }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() { "theme".to_owned() }
    else if valid_id(slug) { slug.to_owned() }
    else { format!("{slug}-theme") }
}

fn taken(dir: &Path, id: &str) -> bool {
    THEMES.iter().any(|(builtin, ..)| *builtin == id)
        || [dir.join(format!("{id}.toml")), dir.join(id)].iter().any(|p| fs::symlink_metadata(p).is_ok())
}

fn slug_free(dir: &Path, slug: String) -> String {
    if !taken(dir, &slug) { return slug }
    for n in 2.. {
        let candidate = format!("{slug}-{n}");
        if !taken(dir, &candidate) { return candidate }
    }
    unreachable!()
}
