use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub use super::{inspect, search};
use super::{Root, operations, sandbox};
use crate::{UNAVAILABLE, valid_path, valid_search_query};

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub(super) enum Request {
    Inspect { root: PathBuf, segments: Vec<String>, read: bool },
    Search { root: PathBuf, query: String },
}

pub(super) fn ask<T: DeserializeOwned>(request: &Request) -> Option<String> {
    let helper = match env::var_os("OMGUI_FILES_HELPER").map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        Some(_) => return None,
        None => env::current_exe().ok()?.with_file_name("omgui-files"),
    };
    let input = serde_json::to_vec(request).ok()?;
    let mut child = Command::new(helper).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
    let written = child.stdin.take()?.write_all(&input);
    let output = child.wait_with_output().ok()?;
    written.ok()?;
    if !output.status.success() {
        return None;
    }
    let response = String::from_utf8(output.stdout).ok()?;
    serde_json::from_str::<T>(&response).ok()?;
    Some(response)
}

pub fn serve() -> io::Result<()> {
    let request: Request = serde_json::from_reader(io::stdin().lock())?;
    let path = match &request {
        Request::Inspect { root, segments, read } if valid_path(segments, *read) => root,
        Request::Search { root, query } if valid_search_query(query) => root,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let Ok(root) = Root::open(path) else {
        return io::stdout().write_all(UNAVAILABLE.as_bytes());
    };
    sandbox::confine(&root.canonical_path()?)?;
    let response = match request {
        Request::Inspect { segments, read, .. } => operations::inspect_root(&root, &segments, read),
        Request::Search { query, .. } => operations::search_root(&root, &query),
    };
    io::stdout().write_all(response.as_bytes())
}
