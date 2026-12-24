use std::path::Path;

pub fn clip(s: &str, max: usize) -> &str { &s[..s.floor_char_boundary(max)] }

pub fn first_line(s: &str, max: usize) -> String {
    ellipsize(s.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default(), max)
}

pub fn ellipsize(s: &str, max: usize) -> String {
    s.char_indices().nth(max).map_or_else(|| s.to_owned(), |(cut, _)| format!("{}…", s[..cut].trim_end()))
}

pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let (mut p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut i, mut retry) = (0, None);
    while let Some(byte) = t.get(i) {
        match (p, retry) {
            ([c, tail @ ..], _) if *c == b'?' || c == byte => (p, i) = (tail, i + 1),
            ([b'*', tail @ ..], _) => (p, retry) = (tail, Some((tail, i))),
            (_, Some((tail, end))) => (p, i, retry) = (tail, end + 1, Some((tail, end + 1))),
            _ => return false,
        }
    }
    p.iter().all(|&c| c == b'*')
}

pub fn is_http_url(s: &str) -> bool {
    let rest = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.is_empty() && !rest.contains(char::is_whitespace))
}

pub fn mime_of(p: &Path) -> Option<&'static str> {
    Some(match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
