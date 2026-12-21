use std::path::Path;

use crate::{UNAVAILABLE, valid_path, valid_search_query};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
pub use linux::Root;
#[cfg(windows)]
pub use windows::Root;
#[cfg(target_os = "macos")]
use macos::Root;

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

pub fn inspect(root: &Path, segments: &[String], read: bool) -> Option<String> {
    valid_path(segments, read).then(|| {
        #[cfg(any(target_os = "linux", windows))]
        let result = Root::open(root).ok().map(|root| operations::inspect_root(&root, segments, read));
        #[cfg(target_os = "macos")]
        let result = helper::ask::<crate::ProjectFiles>(&helper::Request::Inspect {
            root: root.to_owned(), segments: segments.to_vec(), read,
        });
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let result = None;
        result.unwrap_or_else(|| UNAVAILABLE.to_owned())
    })
}

pub fn search(root: &Path, query: &str) -> Option<String> {
    valid_search_query(query).then(|| {
        #[cfg(any(target_os = "linux", windows))]
        let result = Root::open(root).ok().map(|root| operations::search_root(&root, query));
        #[cfg(target_os = "macos")]
        let result = helper::ask::<crate::SearchResult>(&helper::Request::Search {
            root: root.to_owned(), query: query.to_owned(),
        });
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let result = None;
        result.unwrap_or_else(|| UNAVAILABLE.to_owned())
    })
}
