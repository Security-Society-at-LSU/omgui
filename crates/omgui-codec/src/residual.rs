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
    for length in lengths {
        if !pieces.is_empty() {
            text = text.strip_prefix(separator)?;
        }
        let length = usize::try_from(length.as_int()?).ok()?;
        let (piece, tail) = text.split_at_checked(length)?;
        pieces.push(piece);
        text = tail;
    }
    text.is_empty().then_some(pieces)
}
