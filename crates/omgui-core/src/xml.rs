use omgui_core_api::{Dom, SCHEMA_VERSION, Value};
use base64::display::Base64Display;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::fmt::{self, Write};

pub fn to_string(dom: &Dom) -> String {
    let mut out = String::with_capacity(64 * dom.len() + 128);
    let _ = write(dom, &mut out);
    out
}

fn write(dom: &Dom, out: &mut impl Write) -> fmt::Result {
    out.write_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n")?;
    writeln!(out, "<!-- omgui session dom: schema {SCHEMA_VERSION}, seq {}, next nid {} -->", dom.seq(), dom.next_id())?;
    let mut stack: Vec<_> = dom.root().map(|node| (node, 0, false)).into_iter().collect();
    while let Some((node, indent, closing)) = stack.pop() {
        write!(out, "{:indent$}", "")?;
        if closing {
            writeln!(out, "</{}>", node.kind)?;
            continue;
        }
        write!(out, "<{} nid=\"{}\"", node.kind, node.id)?;
        for (name, value) in &node.attrs {
            out.write_char(' ')?;
            write_name(out, name)?;
            write_value(out, value, Context::Attribute)?;
            out.write_char('"')?;
        }
        if node.children.is_empty() && node.text.is_empty() {
            out.write_str("/>\n")?;
            continue;
        }
        out.write_char('>')?;
        escape(out, &node.text, Context::Text)?;
        if node.children.is_empty() {
            writeln!(out, "</{}>", node.kind)?;
        } else {
            out.write_char('\n')?;
            stack.push((node, indent, true));
            stack.extend(node.children.iter().rev().filter_map(|&id| dom.get(id)).map(|child| (child, indent + 2, false)));
        }
    }
    Ok(())
}

fn write_value(out: &mut impl Write, value: &Value, context: Context) -> fmt::Result {
    let nested = matches!(context, Context::List);
    let prefix = |suffix| if nested { "" } else { suffix };
    match value {
        Value::Bool(v) => write!(out, "{}{v}", prefix(".bool=\"")),
        Value::Int(v) => write!(out, "{}{v}", prefix(".int=\"")),
        Value::Float(v) => write!(out, "{}{v:?}", prefix(".float=\"")),
        Value::Bytes(v) if nested => write!(out, "bytes({})", Base64Display::new(v, &BASE64)),
        Value::Bytes(v) => write!(out, ".bytes=\"{}", Base64Display::new(v, &BASE64)),
        Value::Str(v) => {
            out.write_str(if nested { "'" } else { "=\"" })?;
            escape(out, v, context)?;
            out.write_str(if nested { "'" } else { "" })
        }
        Value::List(items) => {
            write!(out, "{}[", prefix(".list=\""))?;
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.write_str(", ")?;
                }
                write_value(out, item, Context::List)?;
            }
            out.write_char(']')
        }
    }
}

fn write_name(out: &mut impl Write, name: &str) -> fmt::Result {
    if name.is_empty() {
        return out.write_str("_x_");
    }
    let bytes = name.as_bytes();
    for (i, c) in name.char_indices() {
        let plain = c.is_ascii_alphabetic() || c == '_' || (i > 0 && (c.is_ascii_digit() || c == '-'));
        if !plain || (c == '_' && bytes.get(i + 1) == Some(&b'x')) {
            write!(out, "_x{:04X}_", u32::from(c))?;
        } else {
            out.write_char(c)?;
        }
    }
    Ok(())
}

enum Context { Text, Attribute, List }

fn escape(out: &mut impl Write, text: &str, context: Context) -> fmt::Result {
    let mut start = 0;
    for (i, b) in text.bytes().enumerate() {
        let named = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' if !matches!(context, Context::Text) => "&quot;",
            b'\\' if matches!(context, Context::List) => "\\\\",
            b'\'' if matches!(context, Context::List) => "\\'",
            b'\n' | b'\t' if matches!(context, Context::Text) => continue,
            0..=0x1F | 0x7F => "",
            _ => continue,
        };
        out.write_str(&text[start..i])?;
        match named {
            "" => write!(out, "&#x{b:02X};")?,
            named => out.write_str(named)?,
        }
        start = i + 1;
    }
    out.write_str(&text[start..])
}
