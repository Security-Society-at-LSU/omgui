use std::borrow::Cow;
use std::fmt::Display;
use std::ops::Range;

use omgui_fs::Snapshot;
use omgui_util_api::error::{Context, Errc, Error, Result, fail};
use yaml_rust2::YamlLoader;
use yaml_rust2::yaml::Hash;

pub use yaml_rust2::Yaml;

fn unsupported(what: &str, reason: impl Display) -> Error {
    omgui_util_api::error::err(Errc::Unsupported, format!("cannot edit {what}: {reason}"))
}

#[derive(Debug, Clone)]
pub struct YamlDocument {
    text: String,
    root: Yaml,
    what: String,
}

#[derive(Debug, Clone)]
pub struct YamlFile<Edits> {
    pub(super) doc: YamlDocument,
    pub(super) snapshot: Snapshot,
    pub(super) touched: Edits,
}

impl<Edits: Default> YamlFile<Edits> {
    pub fn load(path: &std::path::Path) -> Result<Self> {
        Self::from_snapshot(Snapshot::load(path).with_context(|| path.display())?)
    }

    pub fn from_snapshot(snapshot: Snapshot) -> Result<Self> {
        let doc = YamlDocument::parse(snapshot.text()?, &snapshot.path().display().to_string())?;
        Ok(Self { doc, snapshot, touched: Edits::default() })
    }

    pub fn snapshot(&self) -> &Snapshot { &self.snapshot }
    pub fn text(&self) -> &str { self.doc.text() }

    pub fn save(&mut self) -> Result<()> {
        self.snapshot.save_checked(self.doc.text().as_bytes())?;
        self.touched = Edits::default();
        Ok(())
    }
}

impl YamlDocument {
    pub fn parse<'a>(text: impl Into<Cow<'a, str>>, what: &str) -> Result<Self> {
        let text = text.into();
        Ok(Self { root: load_root(&text, what)?, text: text.into_owned(), what: what.to_owned() })
    }

    pub fn text(&self) -> &str { &self.text }
    pub fn get(&self, path: &[&str]) -> Option<&Yaml> { get_path(&self.root, path) }

    pub(crate) fn entries(&self, path: &[&str]) -> impl Iterator<Item = (&str, &Yaml)> {
        self.get(path).into_iter().flat_map(entries)
    }

    pub(crate) fn strings(&self, path: &[&str]) -> Option<impl Iterator<Item = &str>> {
        let value @ (Yaml::Array(_) | Yaml::String(_)) = self.get(path)? else { return None };
        Some(items(value).iter().filter_map(Yaml::as_str))
    }

    pub fn set(&mut self, path: &[&str], value: Yaml) -> Result<()> {
        self.put(path, Some(value))
    }

    pub fn remove(&mut self, path: &[&str]) -> Result<bool> {
        self.update(path, None)
    }

    pub fn put(&mut self, path: &[&str], value: Option<Yaml>) -> Result<()> {
        self.update(path, value).map(drop)
    }

    pub(crate) fn update(&mut self, path: &[&str], value: Option<Yaml>) -> Result<bool> {
        if path.is_empty() { return Err(unsupported(&self.what, "empty key path")); }
        if self.get(path) == value.as_ref() { return Ok(value.is_some()); }
        let mut expected = self.root.clone();
        let setting = value.is_some();
        let depth = patch(&mut expected, path, 0, value, &self.what)?;
        let text = self.edit(&path[..depth], setting.then_some(&expected))?;
        match load_root(&text, &self.what) {
            Ok(parsed) if parsed == expected => {
                self.text = text;
                self.root = parsed;
                Ok(true)
            }
            _ => fail(Errc::Unsupported, format!("editing {} would change more than the edited key; nothing was written", self.what)),
        }
    }
}

pub(super) fn load_root(text: &str, what: &str) -> Result<Yaml> {
    let docs = YamlLoader::load_from_str(text).map_err(|e| omgui_util_api::error::err(Errc::Parse, format!("{what} does not parse: {e}")))?;
    let mut docs = docs.into_iter();
    match (docs.next(), docs.next()) {
        (None, _) | (Some(Yaml::Null), None) => Ok(Yaml::Hash(Hash::new())),
        (Some(_), Some(_)) => Err(unsupported(what, "it holds several YAML documents")),
        (Some(root @ Yaml::Hash(_)), None) => {
            if text.lines().find(|l| mapping_line(l)).is_some_and(|l| l.trim_start().starts_with('{')) {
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

fn patch(node: &mut Yaml, path: &[&str], depth: usize, value: Option<Yaml>, what: &str) -> Result<usize> {
    if node.is_null() { *node = Yaml::Hash(Hash::new()); }
    let map = node.as_mut_hash().ok_or_else(|| unsupported(what, format!("`{}` is not a mapping", path[..depth].join("."))))?;
    let key = ystr(path[depth]);
    let next = depth + 1;
    if next < path.len() && let Some(child) = map.get_mut(&key) {
        let target = patch(child, path, next, value, what)?;
        if !child.as_hash().is_some_and(Hash::is_empty) { return Ok(target); }
    } else if let Some(value) = value {
        let nested = path[next..].iter().rev().fold(value, |child, &name| ymap([(name, child)]));
        map.replace(key, nested);
        return Ok(path.len());
    }
    map.remove(&key);
    Ok(next)
}

fn is_content(line: &str) -> bool { !line.trim().is_empty() && !line.trim_start_matches(' ').starts_with('#') }
fn indent_of(line: &str) -> usize { line.len() - line.trim_start_matches(' ').len() }
fn is_doc_marker(line: &str) -> bool { matches!(line.trim_end(), "---" | "...") || line.starts_with("--- #") || line.starts_with("... #") }
fn is_seq_item(line: &str) -> bool { matches!(line.trim_start_matches(' ').trim_end(), "-") || line.trim_start_matches(' ').starts_with("- ") }

struct Entry<'a> {
    lines: Range<usize>,
    indent: usize,
    head: &'a str,
    inline: &'a str,
    comment: Option<&'a str>,
}

fn mapping_line(line: &str) -> bool { is_content(line) && !is_doc_marker(line) }

fn locate<'a>(lines: &[(usize, &'a str)], region: Range<usize>, key: &str, what: &str) -> Result<Entry<'a>> {
    let indent = lines[region.clone()].iter().find(|(_, line)| mapping_line(line)).map_or(0, |(_, line)| indent_of(line));
    let mut found = None;
    let mut insert = region.end;
    let mut i = region.start;
    while i < region.end {
        let line = lines[i].1;
        if !mapping_line(line) {
            i += 1;
            continue;
        }
        if indent_of(line) != indent || is_seq_item(line) {
            return Err(unsupported(what, format!("line {} is not a mapping key", i + 1)));
        }
        let (name, head_len) = parse_key(line, indent)
            .ok_or_else(|| unsupported(what, format!("line {} has a key form the editor does not handle", i + 1)))?;
        let tail = &line[head_len..];
        let scalar = tail.trim_start().starts_with(['|', '>']);
        insert = i + 1;
        for (j, &(_, text)) in lines.iter().enumerate().take(region.end).skip(insert) {
            if text.trim().is_empty() { continue; }
            let ind = indent_of(text);
            if (ind > indent && (scalar || is_content(text))) || (!scalar && ind == indent && is_seq_item(text)) {
                insert = j + 1;
            } else if is_content(text) {
                break;
            }
        }
        if name == key && found.is_none() {
            let (inline, comment) = split_comment(tail);
            found = Some(Entry { lines: i..insert, indent, head: &line[..head_len], inline, comment });
        }
        i = insert;
    }
    Ok(found.unwrap_or(Entry { lines: insert..insert, indent, head: "", inline: "", comment: None }))
}

impl YamlDocument {
    fn edit(&self, path: &[&str], expected: Option<&Yaml>) -> Result<String> {
        let text = &self.text;
        let lines: Vec<_> = super::lines_with_offsets(text).collect();
        let at = |index: usize| lines.get(index).map_or(text.len(), |line| line.0);
        let mut region = 0..lines.len();
        for (depth, &key) in path.iter().enumerate() {
            let entry = locate(&lines, region, key, &self.what)?;
            let insert = entry.lines.is_empty();
            if depth + 1 < path.len() && !insert && entry.inline.is_empty() {
                let children = entry.lines.start + 1..entry.lines.end;
                if let Some((_, first)) = lines[children.clone()].iter().find(|(_, line)| is_content(line))
                    && !is_seq_item(first) && indent_of(first) > entry.indent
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
            let mut indents = lines.iter().filter(|(_, line)| mapping_line(line)).map(|(_, line)| indent_of(line));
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
            render_value(&mut out, value, entry.comment, entry.indent, unit, newline, false);
            if insert || text[..end].ends_with('\n') { out.push_str(newline); }
            out.push_str(&text[end..]);
            return Ok(out);
        }
        Err(unsupported(&self.what, "empty key path"))
    }
}

fn parse_key(line: &str, indent: usize) -> Option<(Cow<'_, str>, usize)> {
    let rest = &line[indent..];
    let (key, consumed) = match rest.as_bytes().first()? {
        b'"' => {
            let mut strings = serde_json::Deserializer::from_str(rest).into_iter::<String>();
            (strings.next()?.ok()?.into(), strings.byte_offset())
        }
        b'\'' => {
            let mut end = 1;
            loop {
                end += rest[end..].find('\'')?;
                if !rest[end + 1..].starts_with('\'') { break; }
                end += 2;
            }
            (rest[1..end].replace("''", "'").into(), end + 1)
        }
        b'?' | b'[' | b'{' | b'&' | b'*' | b'!' | b'|' | b'>' | b'%' | b'@' | b'`' => return None,
        b'-' if rest == "-" || rest.starts_with("- ") => return None,
        _ => {
            let (end, _) = rest.match_indices(':').find(|&(i, _)| matches!(rest.as_bytes().get(i + 1), None | Some(b' ' | b'\t')))?;
            let key = rest[..end].trim_end();
            if key.is_empty() || key.contains(" #") { return None; }
            (key.into(), key.len())
        }
    };
    let after = &rest[consumed..];
    let colon = after.find(|c: char| c != ' ')?;
    let tail = after[colon..].strip_prefix(':')?;
    (tail.is_empty() || tail.starts_with([' ', '\t'])).then_some((key, indent + consumed + colon + 1))
}

fn split_comment(rest: &str) -> (&str, Option<&str>) {
    let mut chars = rest.char_indices();
    let mut quote = None;
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (Some('"'), '\\') => { chars.next(); }
            (Some(q), _) if q == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '#') if i == 0 || rest[..i].ends_with([' ', '\t']) => return (rest[..i].trim(), Some(rest[i..].trim_end())),
            _ => {}
        }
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

fn render_value(out: &mut String, value: &Yaml, comment: Option<&str>, indent: usize, unit: usize, newline: &str, after_dash: bool) {
    let inline = render_inline(value);
    for part in inline.as_deref().into_iter().chain(comment) {
        out.push(' ');
        out.push_str(part);
    }
    if inline.is_some() { return; }
    if after_dash { out.push(' '); }
    let indent = indent + if after_dash { 2 } else { unit };
    let pad = format!("{newline}{}", " ".repeat(indent));
    let pairs = value.as_hash().into_iter().flatten().map(|(k, v)| (Some(k), v));
    let items = value.as_vec().into_iter().flatten().map(|v| (None, v));
    for (i, (key, child)) in pairs.chain(items).enumerate() {
        if i > 0 || !after_dash { out.push_str(&pad); }
        if let Some(key) = key {
            out.push_str(&render_key(key));
            out.push(':');
        } else {
            out.push('-');
        }
        render_value(out, child, None, indent, unit, newline, key.is_none());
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
    matches!(Yaml::from_str(s), Yaml::String(_))
}

pub(crate) fn entries(value: &Yaml) -> impl Iterator<Item = (&str, &Yaml)> {
    value.as_hash().into_iter().flatten().filter_map(|(key, value)| Some((key.as_str()?, value)))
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
        Yaml::Real(r) => r.parse::<f64>().map_or(J::Null, J::from),
        Yaml::Boolean(b) => J::Bool(*b),
        Yaml::Array(a) => J::Array(a.iter().map(to_json).collect()),
        Yaml::Hash(h) => J::Object(h.iter().map(|(k, v)| (k.as_str().map_or_else(|| render_key(k), str::to_owned), to_json(v))).collect()),
        Yaml::Null | Yaml::BadValue | Yaml::Alias(_) => J::Null,
    }
}

#[cfg(test)]
mod tests;
