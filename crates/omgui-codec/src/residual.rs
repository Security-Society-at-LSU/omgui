use omgui_core_api::Value;
use serde_json::{Map, Value as Json};

pub fn take(obj: &mut Map<String, Json>, keep: &[&str]) -> Map<String, Json> {
    let gone: Vec<String> = obj.keys().filter(|k| !keep.contains(&k.as_str())).cloned().collect();
    gone.into_iter().filter_map(|k| obj.remove_entry(&k)).collect()
}

pub fn join_parts<'p>(parts: impl IntoIterator<Item = &'p str>, separator: &str) -> (String, Vec<Value>) {
    let parts: Vec<&str> = parts.into_iter().collect();
    let lengths = parts.iter().map(|p| Value::Int(p.len() as i64)).collect();
    (parts.join(separator), lengths)
}

pub fn split_parts<'t>(mut text: &'t str, separator: &str, lengths: &[Value]) -> Option<Vec<&'t str>> {
    let mut pieces = Vec::with_capacity(lengths.len());
    for (i, length) in lengths.iter().enumerate() {
        let rest = if i == 0 { text } else { text.strip_prefix(separator)? };
        let (piece, tail) = rest.split_at_checked(length.as_int()?.try_into().ok()?)?;
        pieces.push(piece);
        text = tail;
    }
    text.is_empty().then_some(pieces)
}
