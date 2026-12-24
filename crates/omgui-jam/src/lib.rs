pub mod settings;
pub mod extension;
mod platform;
pub mod board;
pub mod folder;
pub mod graph;
pub mod run;

#[cfg(test)]
mod tests;

pub const USER: &str = "user";
pub const MAIN: &str = "#main";

use std::{collections::HashMap, path::PathBuf, sync::{Arc, Mutex, Weak}};
use omgui_util_api::{LockExt, error::{Context, Result}};

fn open_store<T>(stores: &Mutex<HashMap<PathBuf, Weak<T>>>, dir: PathBuf, create: impl FnOnce(PathBuf) -> T) -> Result<Arc<T>> {
    let dir = std::path::absolute(&dir).with_context(|| dir.display())?;
    let mut parent = dir.as_path();
    let dir = loop {
        match parent.canonicalize() {
            Ok(mut path) => {
                if !path.is_dir() { return Err(std::io::Error::from(std::io::ErrorKind::NotADirectory)).with_context(|| path.display()); }
                if parent != dir { path.push(dir.strip_prefix(parent).unwrap()); }
                break path;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                parent = parent.parent().ok_or(error).with_context(|| dir.display())?;
            }
            Err(error) => return Err(error).with_context(|| dir.display()),
        }
    };
    let mut stores = stores.locked();
    if let Some(inner) = stores.get(&dir).and_then(Weak::upgrade) { return Ok(inner); }
    stores.retain(|_, inner| inner.strong_count() != 0);
    let inner = Arc::new(create(dir.clone()));
    stores.insert(dir, Arc::downgrade(&inner));
    Ok(inner)
}
