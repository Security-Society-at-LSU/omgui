use std::{fs, io, path::{Component, Path, PathBuf}};

pub use crate::platform::paths::*;

pub fn confine(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let escape = || io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is outside {}", rel.display(), root.display()));
    let root = canonicalize(root)?;
    if rel.components().any(|part| !matches!(part, Component::Normal(_) | Component::CurDir)) {
        return Err(escape());
    }
    let joined = root.join(rel.components().filter(|part| *part != Component::CurDir).collect::<PathBuf>());
    for existing in joined.ancestors() {
        match canonicalize(existing) {
            Ok(mut real) if real.starts_with(&root) => {
                real.extend(joined.strip_prefix(existing).map_err(|_| escape())?.components());
                return Ok(real);
            }
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            Err(_) if fs::symlink_metadata(existing).is_err() => continue,
            _ => return Err(escape()),
        }
    }
    Err(escape())
}

pub fn tool_home(var: &str, user_home: &Path, dir: &str) -> PathBuf {
    std::env::var_os(var).filter(|path| !path.is_empty()).map_or_else(|| user_home.join(dir), PathBuf::from)
}

pub fn home() -> Option<PathBuf> { std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or_else(std::env::home_dir) }


pub fn data_dir(app: &str) -> Option<PathBuf> {
    let local = || home().map(|home| home.join(".local").join("share"));
    Some(env_dir("XDG_DATA_HOME").or_else(local).or_else(|| env_dir("APPDATA"))?.join(app))
}

pub fn migrate_data_dir(base: &Path, old: &str, new: &str) -> std::io::Result<bool> {
    let (from, to) = (base.join(old), base.join(new));
    if to.exists() || !from.exists() {
        return Ok(false);
    }
    std::fs::rename(from, to).map(|()| true)
}

fn env_dir(key: &str) -> Option<PathBuf> { std::env::var_os(key).map(PathBuf::from).filter(|path| path.is_absolute()) }

#[cfg(test)]
mod tests;
