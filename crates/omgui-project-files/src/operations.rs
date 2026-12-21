use super::Root;
use crate::{Entry, EntryKind, MAX_PATH_BYTES, MAX_SCANNED, ProjectFiles, SearchLimit, SearchResult, read_text, to_json};
use std::collections::{BinaryHeap, VecDeque};

const MAX_SEARCH_SCANNED: usize = 8192;
const MAX_SEARCH_DIRECTORIES: usize = 256;
const MAX_SEARCH_DEPTH: usize = 16;
pub const MAX_SEARCH_RESULTS: usize = 64;

pub(super) fn inspect_root(root: &Root, segments: &[String], read: bool) -> String {
    let result = if read {
        root.file(segments).and_then(read_text)
    } else {
        let mut remaining = MAX_SCANNED;
        root.list(segments, &mut remaining).map(ProjectFiles::Directory)
    };
    to_json(&result.unwrap_or(if segments.is_empty() { ProjectFiles::Unavailable } else { ProjectFiles::Inaccessible }))
}

fn rank(path: &str, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let path = path.to_lowercase();
    let name = path.rsplit('/').next()?;
    if name == query || path == query {
        Some(0)
    } else if name.starts_with(query) || path.starts_with(query) {
        Some(1)
    } else {
        path.contains(query).then_some(2)
    }
}

fn skip_directory(name: &str, path: &str, scope: Option<&str>) -> bool {
    matches!(name, ".git" | ".hg" | ".svn" | "node_modules" | ".venv" | "__pycache__")
        || path == "target"
        || scope.is_some_and(|folder| folder.split('/').zip(path.to_lowercase().split('/')).any(|(a, b)| a != b))
}

pub(super) fn search_root(root: &Root, query: &str) -> String {
    let query = query.to_lowercase();
    let scope = query.rsplit_once('/').map(|(folder, _)| folder);
    let mut pending = VecDeque::<Vec<String>>::from([Vec::new()]);
    let mut directories_left = MAX_SEARCH_DIRECTORIES - 1;
    let mut remaining = MAX_SEARCH_SCANNED;
    let mut matches = BinaryHeap::new();
    let mut traversal_limited = false;
    let mut results_limited = false;

    while let Some(segments) = pending.pop_front() {
        if remaining == 0 {
            traversal_limited = true;
            break;
        }
        let listing = match root.list(&segments, &mut remaining) {
            Ok(listing) => listing,
            Err(_) if segments.is_empty() => return to_json(&SearchResult::Unavailable),
            Err(_) => {
                traversal_limited = true;
                continue;
            }
        };
        traversal_limited |= listing.truncated;
        let mut prefix = segments.join("/");
        if !prefix.is_empty() {
            prefix.push('/');
        }
        for Entry { name, kind } in listing.entries {
            let path = format!("{prefix}{name}");
            if kind == EntryKind::Directory && skip_directory(&name, &path, scope) {
                continue;
            }
            if path.len() >= MAX_PATH_BYTES {
                traversal_limited = true;
            } else if kind == EntryKind::Directory {
                if directories_left == 0 || segments.len() == MAX_SEARCH_DEPTH {
                    traversal_limited = true;
                    continue;
                }
                directories_left -= 1;
                let mut child = segments.clone();
                child.push(name);
                pending.push_back(child);
            } else if let Some(rank) = rank(&path, &query) {
                matches.push((rank, path));
                if matches.len() > MAX_SEARCH_RESULTS {
                    results_limited = true;
                    matches.pop();
                }
            }
        }
    }

    let paths = matches.into_sorted_vec().into_iter().map(|(_, path)| path).collect();
    to_json(&if traversal_limited {
        SearchResult::Partial { paths, limit: SearchLimit::Traversal }
    } else if results_limited {
        SearchResult::Partial { paths, limit: SearchLimit::Results }
    } else {
        SearchResult::Complete { paths }
    })
}
