use std::fmt::Display;
use std::ops::Range;
use std::path::Path;

use omgui_util_api::error::{Context, Errc, Error, Result, fail};
use omgui_fs::Snapshot;
use yaml_rust2::YamlLoader;
use yaml_rust2::yaml::Hash;

pub use yaml_rust2::Yaml;

fn unsupported(what: &str, reason: impl Display) -> Error {
    omgui_util_api::error::err(Errc::Unsupported, format!("cannot edit {what}: {reason}"))
}

pub(crate) fn load_doc(path: &Path) -> Result<(Snapshot, YamlDocument)> {
    let snapshot = Snapshot::load(path).with_context(|| path.display())?;
    let doc = YamlDocument::parse(snapshot.text()?, &path.display().to_string())?;
    Ok((snapshot, doc))
}

#[derive(Debug, Clone)]
pub struct YamlDocument {
    text: String,
    root: Yaml,
    what: String,
}

impl YamlDocument {
    pub fn parse(text: &str, what: &str) -> Result<Self> {
        Ok(Self { root: load_root(text, what)?, text: text.to_owned(), what: what.to_owned() })
    }

    pub fn text(&self) -> &str { &self.text }
    pub fn get(&self, path: &[&str]) -> Option<&Yaml> { get_path(&self.root, path) }

    pub fn set(&mut self, path: &[&str], value: Yaml) -> Result<()> {
        if path.is_empty() {
            return Err(unsupported(&self.what, "empty key path"));
        }
        let mut expected = self.root.clone();
        model_set(&mut expected, path, value, &self.what)?;
        if expected == self.root {
            return Ok(());
        }
        let text = self.edit(path, Some(&expected))?;
        self.commit(text, expected)
    }

    pub fn remove(&mut self, path: &[&str]) -> Result<bool> {
        if path.is_empty() { return Err(unsupported(&self.what, "empty key path")); }
        if get_path(&self.root, path).is_none() { return Ok(false); }
        let mut expected = self.root.clone();
        let depth = model_remove(&mut expected, path);
        let text = self.edit(&path[..depth], None)?;
        self.commit(text, expected)?;
        Ok(true)
    }

    pub fn put(&mut self, path: &[&str], value: Option<Yaml>) -> Result<()> {
        match value { Some(value) => self.set(path, value), None => self.remove(path).map(drop) }
    }

    fn commit(&mut self, text: String, expected: Yaml) -> Result<()> {
        match load_root(&text, &self.what) {
            Ok(parsed) if parsed == expected => {
                self.text = text;
                self.root = parsed;
                Ok(())
            }
            _ => fail(Errc::Unsupported, format!("editing {} would change more than the edited key; nothing was written", self.what)),
        }
    }
}

fn load_root(text: &str, what: &str) -> Result<Yaml> {
    let docs = YamlLoader::load_from_str(text).map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("{what} does not parse: {e}")))?;
    let mut docs = docs.into_iter();
    match (docs.next(), docs.next()) {
        (None, _) | (Some(Yaml::Null), None) => Ok(Yaml::Hash(Hash::new())),
        (Some(_), Some(_)) => Err(unsupported(what, "it holds several YAML documents")),
        (Some(root @ Yaml::Hash(_)), None) => {
            if text.lines().find(|l| is_content(l) && !is_doc_marker(l)).is_some_and(|l| l.trim_start().starts_with('{')) {
                return Err(unsupported(what, "its root is a flow mapping"));
            }
            Ok(root)
        }
        (Some(_), None) => Err(unsupported(what, "its root is not a mapping")),
    }
}

fn get_path<'a>(root: &'a Yaml, path: &[&str]) -> Option<&'a Yaml> {
    path.iter().try_fold(root, |node, key| node.as_hash()?.get(&ystr(*key)))
}

fn model_set(root: &mut Yaml, path: &[&str], value: Yaml, what: &str) -> Result<()> {
    let mut node = root;
    for (depth, key) in path.iter().enumerate() {
        if node.is_null() {
            *node = Yaml::Hash(Hash::new());
        }
        let Yaml::Hash(map) = node else {
            return Err(unsupported(what, format!("`{}` is not a mapping", path[..depth].join("."))));
        };
        let k = ystr(*key);
        if depth + 1 == path.len() {
            map.replace(k, value);
            return Ok(());
        }
        if !map.contains_key(&k) {
            map.replace(k.clone(), Yaml::Hash(Hash::new()));
        }
        node = map.get_mut(&k).expect("parent key was just ensured");
    }
    Ok(())
}

// The path is present. Prune only the mappings emptied by removing it.
fn model_remove(node: &mut Yaml, path: &[&str]) -> usize {
    let map = node.as_mut_hash().expect("existing key path");
    let key = ystr(path[0]);
    if path.len() > 1 {
        let child = map.get_mut(&key).expect("existing parent");
        let depth = model_remove(child, &path[1..]);
        if !child.as_hash().is_some_and(Hash::is_empty) {
            return 1 + depth;
        }
    }
    map.remove(&key);
    1
}

fn is_content(line: &str) -> bool { !line.trim().is_empty() && !line.trim_start_matches(' ').starts_with('#') }
fn indent_of(line: &str) -> usize { line.len() - line.trim_start_matches(' ').len() }
fn is_doc_marker(line: &str) -> bool { matches!(line.trim_end(), "---" | "...") || line.starts_with("--- #") || line.starts_with("... #") }
fn is_seq_item(line: &str) -> bool { matches!(line.trim_start_matches(' ').trim_end(), "-") || line.trim_start_matches(' ').starts_with("- ") }

struct Line<'a> {
    start: usize,
    text: &'a str,
}

// A missing key is an empty range at its insertion point. Keep slices into the
// original text so unrelated values, comments and key spelling stay untouched.
struct Entry<'a> {
    lines: Range<usize>,
    indent: usize,
    head: &'a str,
    inline: &'a str,
    comment: Option<&'a str>,
}

fn mapping_line(line: &str) -> bool { is_content(line) && !is_doc_marker(line) }

fn locate<'a>(lines: &[Line<'a>], region: Range<usize>, key: &str, what: &str) -> Result<Entry<'a>> {
    let indent = lines[region.clone()].iter().find(|l| mapping_line(l.text)).map_or(0, |l| indent_of(l.text));
    let mut found = None;
    let mut insert = region.end;
    let mut i = region.start;
    while i < region.end {
        let line = lines[i].text;
        if !mapping_line(line) {
            i += 1;
            continue;
        }
        if indent_of(line) != indent || is_seq_item(line) {
            return Err(unsupported(what, format!("line {} is not a mapping key", i + 1)));
        }
        let (name, head_len) = parse_key(line, indent)
            .ok_or_else(|| unsupported(what, format!("line {} has a key form the editor does not handle", i + 1)))?;
        let (inline, comment) = split_comment(&line[head_len..]);
        let scalar = inline.starts_with(['|', '>']);
        insert = i + 1;
        for (j, next) in lines.iter().enumerate().take(region.end).skip(insert) {
            let text = next.text;
            if text.trim().is_empty() { continue; }
            let ind = indent_of(text);
            if (ind > indent && (scalar || is_content(text))) || (!scalar && ind == indent && is_seq_item(text)) {
                insert = j + 1;
            } else if is_content(text) {
                break;
            }
        }
        if name == key && found.is_none() {
            found = Some(Entry { lines: i..insert, indent, head: &line[..head_len], inline, comment });
        }
        i = insert;
    }
    Ok(found.unwrap_or(Entry { lines: insert..insert, indent, head: "", inline: "", comment: None }))
}

impl YamlDocument {
    fn edit(&self, path: &[&str], expected: Option<&Yaml>) -> Result<String> {
        let text = &self.text;
        let mut offset = 0;
        let lines: Vec<_> = text.split_inclusive('\n').map(|raw| {
            let start = offset;
            offset += raw.len();
            let text = raw.strip_suffix("\r\n").or_else(|| raw.strip_suffix('\n')).unwrap_or(raw);
            Line { start, text }
        }).collect();
        let at = |index: usize| lines.get(index).map_or(text.len(), |l| l.start);
        let mut region = 0..lines.len();
        for (depth, &key) in path.iter().enumerate() {
            let entry = locate(&lines, region, key, &self.what)?;
            let insert = entry.lines.is_empty();
            if depth + 1 < path.len() && !insert && entry.inline.is_empty() {
                let children = entry.lines.start + 1..entry.lines.end;
                if let Some(first) = lines[children.clone()].iter().find(|l| is_content(l.text))
                    && !is_seq_item(first.text) && indent_of(first.text) > entry.indent
                {
                    region = children;
                    continue;
                }
            }
            let start = at(entry.lines.start);
            let end = at(entry.lines.end);
            let prefix = &path[..=depth];
            let Some(root) = expected else {
                if insert { return Err(unsupported(&self.what, format!("`{}` not found in the text", prefix.join(".")))); }
                if depth + 1 != path.len() { return Err(unsupported(&self.what, format!("`{}` is not a block mapping", prefix.join(".")))); }
                return Ok(format!("{}{}", &text[..start], &text[end..]));
            };
            if depth + 1 < path.len() && !entry.inline.is_empty() {
                return Err(unsupported(&self.what, format!(
                    "`{}` is written inline (flow style); editing it would reformat its line, so edit it by hand", prefix.join(".")
                )));
            }
            let value = get_path(root, prefix).ok_or_else(|| unsupported(&self.what, "edited key missing from the result"))?;
            let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let mut indents = lines.iter().filter(|l| mapping_line(l.text)).map(|l| indent_of(l.text));
            let mut prev = indents.next().unwrap_or(0);
            let unit = indents.find_map(|indent| {
                let old = std::mem::replace(&mut prev, indent);
                (indent > old).then(|| indent - old)
            }).unwrap_or(2);
            let mut out = String::with_capacity(text.len() + 64);
            out.push_str(&text[..start]);
            if insert {
                if start > 0 && !out.ends_with('\n') { out.push_str(newline); }
                out.push_str(&" ".repeat(entry.indent));
                out.push_str(&render_string(key));
                out.push(':');
            } else {
                out.push_str(entry.head);
            }
            render_value(&mut out, value, entry.comment, entry.indent, unit, newline);
            if insert || text[..end].ends_with('\n') { out.push_str(newline); }
            out.push_str(&text[end..]);
            return Ok(out);
        }
        Err(unsupported(&self.what, "empty key path"))
    }
}

fn parse_key(line: &str, indent: usize) -> Option<(String, usize)> {
    let rest = &line[indent..];
    let (key, consumed) = match rest.as_bytes().first()? {
        b'"' => {
            let mut strings = serde_json::Deserializer::from_str(rest).into_iter::<String>();
            (strings.next()?.ok()?, strings.byte_offset())
        }
        b'\'' => {
            let mut end = 1;
            loop {
                end += rest[end..].find('\'')?;
                if !rest[end + 1..].starts_with('\'') { break; }
                end += 2;
            }
            (rest[1..end].replace("''", "'"), end + 1)
        }
        b'?' | b'[' | b'{' | b'&' | b'*' | b'!' | b'|' | b'>' | b'%' | b'@' | b'`' => return None,
        b'-' if rest == "-" || rest.starts_with("- ") => return None,
        _ => plain_key(rest)?,
    };
    let after = &rest[consumed..];
    let colon = after.find(|c: char| c != ' ')?;
    let tail = after[colon..].strip_prefix(':')?;
    (tail.is_empty() || tail.starts_with([' ', '\t'])).then_some((key, indent + consumed + colon + 1))
}

fn plain_key(rest: &str) -> Option<(String, usize)> {
    let (end, _) = rest.match_indices(':').find(|&(i, _)| matches!(rest.as_bytes().get(i + 1), None | Some(b' ' | b'\t')))?;
    let key = rest[..end].trim_end();
    (!key.is_empty() && !key.contains(" #")).then(|| (key.to_owned(), key.len()))
}

fn split_comment(rest: &str) -> (&str, Option<&str>) {
    let bytes = rest.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(b'"') if b == b'\\' => i += 1,
            Some(q) if b == q => {
                if q == b'\'' && bytes.get(i + 1) == Some(&b'\'') {
                    i += 1;
                } else {
                    quote = None;
                }
            }
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'#' && (i == 0 || matches!(bytes[i - 1], b' ' | b'\t')) => return (rest[..i].trim(), Some(rest[i..].trim_end())),
            None => {}
        }
        i += 1;
    }
    (rest.trim(), None)
}

fn render_inline(value: &Yaml) -> Option<String> {
    Some(match value {
        Yaml::String(s) => render_string(s),
        Yaml::Integer(n) => n.to_string(),
        Yaml::Real(r) => r.clone(),
        Yaml::Boolean(b) => b.to_string(),
        Yaml::Null | Yaml::BadValue | Yaml::Alias(_) => "null".into(),
        Yaml::Array(a) if a.is_empty() => "[]".into(),
        Yaml::Hash(h) if h.is_empty() => "{}".into(),
        Yaml::Array(_) | Yaml::Hash(_) => return None,
    })
}

fn render_key(key: &Yaml) -> String { render_inline(key).unwrap_or_else(|| "null".into()) }

fn render_value(out: &mut String, value: &Yaml, comment: Option<&str>, indent: usize, unit: usize, newline: &str) {
    let inline = render_inline(value);
    for part in inline.as_deref().into_iter().chain(comment) {
        out.push(' ');
        out.push_str(part);
    }
    if inline.is_none() {
        render_block(out, value, indent + unit, unit, newline, false);
    }
}

fn render_block(out: &mut String, value: &Yaml, indent: usize, unit: usize, newline: &str, after_dash: bool) {
    let pad = format!("{newline}{}", " ".repeat(indent));
    match value {
        Yaml::Hash(map) => {
            for (i, (key, value)) in map.iter().enumerate() {
                if i > 0 || !after_dash { out.push_str(&pad); }
                out.push_str(&render_key(key));
                out.push(':');
                render_value(out, value, None, indent, unit, newline);
            }
        }
        Yaml::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 || !after_dash { out.push_str(&pad); }
                out.push_str("- ");
                if let Some(s) = render_inline(item) {
                    out.push_str(&s);
                } else {
                    render_block(out, item, indent + 2, unit, newline, true);
                }
            }
        }
        _ => unreachable!("only nonempty collections use block style"),
    }
}

fn render_string(s: &str) -> String {
    if plain_safe(s) { s.to_owned() } else { serde_json::to_string(s).expect("JSON string") }
}

fn plain_safe(s: &str) -> bool {
    let Some(first) = s.chars().next() else { return false };
    let allowed = |c: char| c.is_ascii_alphanumeric() || "_-./@+$~:() *,".contains(c);
    if !(first.is_ascii_alphanumeric() || "_./$~".contains(first))
        || s.ends_with([':', ' '])
        || s.contains(": ")
        || s.contains(" #")
        || s.contains("  ")
        || !s.chars().all(allowed)
        || matches!(s.to_ascii_lowercase().as_str(), "y" | "n" | "yes" | "no" | "on" | "off" | "true" | "false" | "null" | "~")
    {
        return false;
    }
    matches!(
        YamlLoader::load_from_str(&format!("k: {s}\n")).ok().and_then(|d| d.into_iter().next()),
        Some(Yaml::Hash(h)) if h.get(&ystr("k")) == Some(&ystr(s))
    )
}

pub(crate) fn items(value: &Yaml) -> &[Yaml] {
    value.as_vec().map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
}

pub fn ystr(s: impl Into<String>) -> Yaml { Yaml::String(s.into()) }
pub fn ystrs<S: Into<String>>(items: impl IntoIterator<Item = S>) -> Yaml { Yaml::Array(items.into_iter().map(ystr).collect()) }

pub fn ymap<K: Into<String>>(pairs: impl IntoIterator<Item = (K, Yaml)>) -> Yaml {
    let mut map = Hash::new();
    for (k, v) in pairs {
        map.replace(ystr(k), v);
    }
    Yaml::Hash(map)
}

pub fn to_json(value: &Yaml) -> serde_json::Value {
    use serde_json::Value as J;
    match value {
        Yaml::String(s) => J::String(s.clone()),
        Yaml::Integer(n) => J::from(*n),
        Yaml::Real(r) => r.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or(J::Null, J::Number),
        Yaml::Boolean(b) => J::Bool(*b),
        Yaml::Array(a) => J::Array(a.iter().map(to_json).collect()),
        Yaml::Hash(h) => J::Object(h.iter().map(|(k, v)| (k.as_str().map_or_else(|| render_key(k), str::to_owned), to_json(v))).collect()),
        Yaml::Null | Yaml::BadValue | Yaml::Alias(_) => J::Null,
    }
}

#[cfg(test)]
mod tests;
