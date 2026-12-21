use std::path::Path;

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

macro_rules! query {
    ($root:ident, $op:ident($($arg:ident),+), $request:ident, $reply:ident) => {{
        #[cfg(any(target_os = "linux", windows))]
        let result = Root::open($root).ok().map(|root| operations::$op(&root, $($arg),+));
        #[cfg(target_os = "macos")]
        let result = helper::ask::<crate::$reply>(&helper::Request::$request {
            root: $root.to_owned(), $($arg: $arg.to_owned()),+
        });
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let result = None;
        result.unwrap_or_else(|| UNAVAILABLE.to_owned())
    }};
}

pub fn inspect(root: &Path, segments: &[String], read: bool) -> Option<String> {
    valid_path(segments, read).then(|| query!(root, inspect_root(segments, read), Inspect, ProjectFiles))
}

pub fn search(root: &Path, query: &str) -> Option<String> {
    valid_search_query(query).then(|| query!(root, search_root(query), Search, SearchResult))
}
