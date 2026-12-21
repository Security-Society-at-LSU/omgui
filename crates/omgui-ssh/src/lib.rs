use omgui_util_api::text::wildcard_match;
use std::path::{Path, PathBuf};

pub fn aliases(config: &Path) -> Vec<String> {
    let mut out = Vec::new();
    scan(config, config.parent().unwrap_or(Path::new(".")), 0, &mut out);
    out
}

fn scan(file: &Path, base: &Path, depth: usize, out: &mut Vec<String>) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    let separator = |c: char| c.is_whitespace() || c == '=';
    for (key, rest) in text.lines().filter_map(|line| line.trim_start().split_once(separator)) {
        let words = rest.trim_start_matches(separator).split_whitespace().map(|w| w.trim_matches('"'));
        if key.eq_ignore_ascii_case("host") {
            for word in words.filter(|w| !w.starts_with('!') && !w.contains(['*', '?'])).map(str::to_ascii_lowercase) {
                if !out.contains(&word) { out.push(word); }
            }
        } else if depth < 16 && key.eq_ignore_ascii_case("include") {
            for file in words.flat_map(|word| includes(base, word)) {
                scan(&file, base, depth + 1, out);
            }
        }
    }
}

fn includes(base: &Path, word: &str) -> Vec<PathBuf> {
    let pattern = word.strip_prefix("~/").map_or_else(|| base.join(word), |p| omgui_exec::paths::home().unwrap_or_default().join(p));
    let mut paths = vec![PathBuf::new()];
    for part in pattern.iter().map(|s| s.to_string_lossy()) {
        if !part.contains(['*', '?']) {
            for path in &mut paths { path.push(&*part); }
            continue;
        }
        for dir in std::mem::take(&mut paths) {
            let Ok(entries) = dir.read_dir() else { continue };
            let names = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned());
            let mut matches: Vec<_> = names.filter(|n| !n.starts_with('.') && wildcard_match(&part, n)).collect();
            matches.sort();
            paths.extend(matches.into_iter().map(|n| dir.join(n)));
        }
    }
    paths.retain(|p| p.is_file());
    paths
}

#[cfg(test)]
mod tests;
