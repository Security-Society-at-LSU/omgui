use std::path::PathBuf;

use crate::{UNAVAILABLE, valid_path, valid_search_query};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(any(target_os = "linux", windows))]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod native;
#[cfg(any(target_os = "linux", windows))]
pub use native::Root;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::Root;

#[cfg(target_os = "macos")]
pub mod diff;
#[cfg(target_os = "macos")]
pub mod helper;
#[cfg(target_os = "macos")]
pub mod sandbox;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[path = "../operations.rs"]
mod operations;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use operations::MAX_SEARCH_RESULTS;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn require(valid: bool, error: std::io::ErrorKind) -> std::io::Result<()> {
    valid.then_some(()).ok_or_else(|| error.into())
}

pub fn inspect(root: PathBuf, segments: Vec<String>, read: bool) -> Option<String> {
    valid_path(&segments, read).then(|| cfg_select! {
        any(target_os = "linux", windows) => Root::open(&root).ok().map(|root| operations::inspect_root(&root, &segments, read)),
        target_os = "macos" => helper::ask::<crate::ProjectFiles>(&helper::Request::Inspect { root, segments, read }),
        _ => None,
    }.unwrap_or_else(|| UNAVAILABLE.to_owned()))
}

pub fn search(root: PathBuf, query: String) -> Option<String> {
    valid_search_query(&query).then(|| cfg_select! {
        any(target_os = "linux", windows) => Root::open(&root).ok().map(|root| operations::search_root(&root, &query)),
        target_os = "macos" => helper::ask::<crate::SearchResult>(&helper::Request::Search { root, query }),
        _ => None,
    }.unwrap_or_else(|| UNAVAILABLE.to_owned()))
}
