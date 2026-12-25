use std::{env, io::{self, Write}, path::PathBuf, process::{Command, Stdio}};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub use super::{inspect, search};
use super::{Root, operations};
use crate::{HELPER_MISSING, UNAVAILABLE, valid_path, valid_search_query};

const HELPER: &str = "omgui-files";
const HELPER_ENV: &str = "OMGUI_FILES_HELPER";

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub(super) enum Request {
    Inspect { root: PathBuf, segments: Vec<String>, read: bool },
    Search { root: PathBuf, query: String },
}

pub(super) fn bundled_helper_missing() -> bool {
    omgui_exec::program::packaged_companion(HELPER).is_some_and(|path| !path.is_file())
}

pub(super) fn helper_path() -> io::Result<PathBuf> {
    if let Some(path) = omgui_exec::program::packaged_companion(HELPER) {
        return Ok(path);
    }
    match env::var_os(HELPER_ENV).map(PathBuf::from) {
        Some(path) if path.is_absolute() => Ok(path),
        Some(_) => Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{HELPER_ENV} must be absolute"))),
        None => Ok(env::current_exe()?.with_file_name(HELPER)),
    }
}

pub(super) fn ask<T: DeserializeOwned>(request: &Request) -> Option<String> {
    if bundled_helper_missing() {
        return Some(HELPER_MISSING.to_owned());
    }
    let input = serde_json::to_vec(request).ok()?;
    let mut child = Command::new(helper_path().ok()?).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
    let written = child.stdin.take()?.write_all(&input);
    let output = child.wait_with_output().ok()?;
    written.ok()?;
    output.status.success().then_some(())?;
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
    root.confine()?;
    let response = match request {
        Request::Inspect { segments, read, .. } => operations::inspect_root(&root, &segments, read),
        Request::Search { query, .. } => operations::search_root(&root, &query),
    };
    io::stdout().write_all(response.as_bytes())
}
