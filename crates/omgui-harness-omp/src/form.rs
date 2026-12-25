use omgui_util_api::error::{Errc, Result};
use quick_xml::Reader;
use quick_xml::escape::{resolve_html5_entity, unescape_with};
use quick_xml::events::{BytesStart, Event};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const SKIP_INPUT: &[&str] = &["button", "submit", "reset", "image", "file", "hidden"];
const TEXT_TAGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6", "legend", "p", "li", "pre", "label", "textarea", "option"];

#[derive(Clone, Debug, Default)]
pub struct ParsedForm {
    pub title: Option<String>,
    pub body: String,
    pub schema: String,
    choices: Vec<Choice>,
}

#[derive(Clone, Debug, Default)]
struct Choice { name: String, label: String, multi: bool, select: bool, required: bool, total: usize, has_other: bool, has_placeholder: bool, opts: Vec<(String, String, bool)> }

impl Choice {
    fn is_array(&self) -> bool { self.multi && self.total > 1 }
    fn is_other(&self) -> bool { !self.select && self.total >= 2 && !self.has_other }
}

#[derive(Clone)]
enum Target { Prop(String), Select(usize), Opt(usize, Option<usize>) }

pub fn parse(html: &str) -> ParsedForm {
    let mut reader = Reader::from_str(html);
    reader.config_mut().check_end_names = false;
    let (mut title, mut body, mut legend, mut caption) = (None::<String>, Vec::<String>::new(), String::new(), String::new());
    let (mut props, mut required, mut choices) = (Map::new(), Vec::<Value>::new(), Vec::<Choice>::new());
    let (mut groups, mut for_labels, mut by_id) = (HashMap::<String, usize>::new(), HashMap::<String, String>::new(), HashMap::<String, Target>::new());
    let (mut text, mut stack) = (String::new(), Vec::<(String, usize)>::new());
    let (mut label_for, mut label_target, mut in_select, mut in_textarea) = (None::<String>, None::<Target>, None::<usize>, None::<String>);
    let mut opt_meta: Option<(Option<String>, bool, bool)> = None;

    let decode = |s: &str, out: &mut String| out.push_str(&unescape_with(s, resolve_html5_entity).unwrap_or(std::borrow::Cow::Borrowed(s)));
    let flush_opt = |in_select: Option<usize>, opt_meta: &mut Option<(Option<String>, bool, bool)>, stack: &mut Vec<(String, usize)>, text: &mut String, choices: &mut [Choice]| {
        if let (Some(ci), Some((val, sel, dis))) = (in_select, opt_meta.take())
            && let Some(p) = stack.iter().rposition(|(t, _)| t == "option")
        {
            let (_, s) = stack.remove(p);
            let lbl = collapse(&text.split_off(s));
            push_opt(&mut choices[ci], val.unwrap_or_else(|| lbl.clone()), lbl, sel, dis);
        }
    };

    loop {
        let event = reader.read_event();
        let empty = matches!(event, Ok(Event::Empty(_)));
        match event {
            Ok(Event::Start(e) | Event::Empty(e)) => {
                let tag = e.name().as_ref().to_ascii_lowercase();
                let tag = tag.as_str();
                if empty && !matches!(tag, "input" | "option") { continue; }
                if matches!(tag, "option" | "optgroup") {
                    flush_opt(in_select, &mut opt_meta, &mut stack, &mut text, &mut choices);
                }
                if !empty && TEXT_TAGS.contains(&tag) { stack.push((tag.to_owned(), text.len())); }
                let a = attrs(&e);
                match tag {
                    "label" => {
                        label_for = a.get("for").cloned();
                        label_target = None;
                    }
                    "option" => if let Some(ci) = in_select {
                        let value = a.get("value").cloned();
                        let selected = a.contains_key("selected");
                        let disabled = a.contains_key("disabled");
                        if empty {
                            let value = value.unwrap_or_default();
                            push_opt(&mut choices[ci], value.clone(), value, selected, disabled);
                        } else {
                            opt_meta = Some((value, selected, disabled));
                        }
                    },
                    "input" | "select" | "textarea" => {
                        let ty = if tag == "input" {
                            a.get("type").map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "text".into())
                        } else {
                            tag.to_owned()
                        };
                        if SKIP_INPUT.contains(&ty.as_str()) { continue; }
                        let Some(name) = non_empty(a.get("name")) else { continue };
                        let id = a.get("id");
                        let label = id.and_then(|id| for_labels.get(id)).cloned();
                        let caption = std::mem::take(&mut caption);
                        let required_field = a.contains_key("required");
                        let select = tag == "select";
                        let target = if select || matches!(ty.as_str(), "checkbox" | "radio") {
                            let ci = *groups.entry(name.clone()).or_insert_with(|| {
                                let fallback = if caption.is_empty() { legend.clone() } else { caption };
                                let label = if select { label.clone().unwrap_or(fallback) } else { fallback };
                                props.insert(name.clone(), Value::Null);
                                choices.push(Choice { name, label, select, ..Choice::default() });
                                choices.len() - 1
                            });
                            let choice = &mut choices[ci];
                            choice.required |= required_field;
                            choice.multi |= if select { a.contains_key("multiple") } else { ty == "checkbox" };
                            if select {
                                in_select = Some(ci);
                                Target::Select(ci)
                            } else {
                                let value = a.get("value").cloned().unwrap_or_else(|| "on".into());
                                let index = push_opt(choice, value, label.unwrap_or_default(), a.contains_key("checked"), a.contains_key("disabled"));
                                Target::Opt(ci, index)
                            }
                        } else {
                            let label = label.unwrap_or_else(|| if caption.is_empty() { name.clone() } else { caption });
                            if required_field { required.push(Value::String(name.clone())); }
                            if tag == "textarea" { in_textarea = Some(name.clone()); }
                            props.insert(name.clone(), text_prop(&ty, &label, &a));
                            Target::Prop(name)
                        };
                        if let Some(id) = id { by_id.insert(id.clone(), target.clone()); }
                        label_target = Some(target);
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) if !stack.is_empty() => decode(e.as_ref(), &mut text),
            Ok(Event::GeneralRef(e)) if !stack.is_empty() => decode(&format!("&{};", e.as_ref()), &mut text),
            Ok(Event::End(e)) => {
                let tag = e.name().as_ref().to_ascii_lowercase();
                if tag == "fieldset" { legend.clear(); caption.clear(); }
                if matches!(tag.as_str(), "option" | "optgroup" | "select") { flush_opt(in_select, &mut opt_meta, &mut stack, &mut text, &mut choices); }
                if tag == "select" { in_select = None; }
                let raw = stack.iter().rposition(|(t, _)| t == &tag).map(|p| { let (_, s) = stack.remove(p); text.split_off(s) });
                if let Some(raw) = raw {
                    match tag.as_str() {
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "legend" => {
                            let t = collapse(&raw);
                            if !t.is_empty() {
                                if title.is_none() { title = Some(t.clone()); }
                                body.push(t.clone());
                                if tag == "legend" { legend = t; }
                                caption.clear();
                            }
                        }
                        "p" => { let t = collapse(&raw); if !t.is_empty() { body.push(t.clone()); caption = t; } }
                        "li" => { let t = collapse(&raw); if !t.is_empty() { body.push(format!("- {t}")); caption.clear(); } }
                        "pre" => { let t = raw.trim(); if !t.is_empty() { body.push(t.to_owned()); caption.clear(); } }
                        "textarea" => if let Some(name) = in_textarea.take() && !raw.is_empty() && let Some(Value::Object(p)) = props.get_mut(&name) { p.insert("default".into(), json!(raw)); },
                        "label" => {
                            let t = collapse(&raw);
                            let target = match label_for.take() {
                                Some(id) => by_id.get(&id).cloned().or_else(|| { if !t.is_empty() { for_labels.insert(id, t.clone()); } None }),
                                None => label_target.take(),
                            };
                            if !t.is_empty() && let Some(target) = target { apply_label(target, t, &mut props, &mut choices); }
                            label_target = None;
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }

    let mut properties = Map::new();
    for (k, v) in props {
        if !v.is_null() { properties.insert(k, v); continue; }
        let Some(&ci) = groups.get(&k) else { continue };
        let c = &mut choices[ci];
        if !c.multi && c.select && !c.has_placeholder && !c.opts.iter().any(|o| o.2) && let Some(first) = c.opts.first_mut() { first.2 = true; }
        if c.required && !c.is_other() { required.push(Value::String(c.name.clone())); }
        let label = if !c.label.is_empty() { c.label.clone() } else if c.total == 1 { c.opts.first().filter(|o| !o.1.is_empty()).map_or(c.name.clone(), |o| o.1.clone()) } else { c.name.clone() };
        let entries: Vec<Value> = c.opts.iter().map(|(v, l, _)| json!({"const": v, "title": if l.is_empty() { v } else { l }})).collect();
        let checked: Vec<Value> = c.opts.iter().filter(|o| o.2).map(|o| Value::String(o.0.clone())).collect();
        let ty = if c.is_array() { "array" } else if c.multi { "boolean" } else { "string" };
        let mut prop = Map::from_iter([("type".into(), Value::from(ty)), ("title".into(), Value::String(label.clone()))]);
        if c.is_array() {
            prop.insert("items".into(), json!({"anyOf": entries}));
            if !checked.is_empty() { prop.insert("default".into(), Value::Array(checked)); }
        } else if c.multi {
            prop.insert("default".into(), Value::Bool(!checked.is_empty()));
        } else {
            prop.insert("oneOf".into(), Value::Array(entries));
            if let Some(first) = checked.into_iter().next() { prop.insert("default".into(), first); }
        }
        properties.insert(c.name.clone(), Value::Object(prop));
        if c.is_other() { properties.insert(format!("{}__other", c.name), json!({"type": "string", "title": format!("{label} (other)")})); }
    }
    let mut root = Map::new();
    root.insert("type".into(), json!("object"));
    root.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() { root.insert("required".into(), Value::Array(required)); }
    ParsedForm { title, body: body.join("\n\n"), schema: Value::Object(root).to_string(), choices }
}

impl ParsedForm {
    pub fn reply(&self, values: &[String]) -> Result<Option<Map<String, Value>>> {
        let Some(raw) = values.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else { return Ok(None) };
        let mut data = match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) => map,
            _ => return Err(omgui_util_api::error::err(Errc::InvalidArgument, "form answer must be a JSON object")),
        };
        for c in &self.choices {
            if c.multi && !c.is_array() && let Some(Value::Bool(on)) = data.get(&c.name).cloned() {
                if on { data.insert(c.name.clone(), Value::String(c.opts.first().map_or("on", |o| o.0.as_str()).to_owned())); } else { data.remove(&c.name); }
            }
            if c.is_other() && let Some(Value::String(text)) = data.remove(&format!("{}__other", c.name)) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if c.is_array() {
                        if let Value::Array(list) = data.entry(c.name.clone()).or_insert_with(|| Value::Array(Vec::new())) { list.push(Value::String(trimmed.to_owned())); }
                    } else {
                        data.insert(c.name.clone(), Value::String(trimmed.to_owned()));
                    }
                }
            }
        }
        Ok(Some(data))
    }
}

fn push_opt(c: &mut Choice, value: String, label: String, checked: bool, disabled: bool) -> Option<usize> {
    let placeholder = c.select && !c.multi && c.required && c.total == 0 && value.is_empty();
    c.total += 1;
    if placeholder {
        c.has_placeholder = true;
        return None;
    }
    c.has_other |= starts_with_other(&label);
    if disabled { return None; }
    c.opts.push((value, label, checked));
    Some(c.opts.len() - 1)
}

fn apply_label(target: Target, t: String, props: &mut Map<String, Value>, choices: &mut [Choice]) {
    match target {
        Target::Prop(name) => if let Some(Value::Object(p)) = props.get_mut(&name) && p.get("title") == Some(&json!(name)) { p.insert("title".into(), json!(t)); },
        Target::Select(ci) => if choices[ci].label.is_empty() { choices[ci].label = t; },
        Target::Opt(ci, Some(oi)) => if choices[ci].opts[oi].1.is_empty() { choices[ci].has_other |= starts_with_other(&t); choices[ci].opts[oi].1 = t; },
        Target::Opt(ci, None) => choices[ci].has_other |= starts_with_other(&t),
    }
}

fn text_prop(ty: &str, label: &str, a: &HashMap<String, String>) -> Value {
    let numeric = ty == "number" || ty == "range";
    let mut prop = Map::new();
    prop.insert("type".into(), json!(if numeric { "number" } else { "string" }));
    prop.insert("title".into(), json!(label));
    if let Some(ph) = non_empty(a.get("placeholder")) { prop.insert("description".into(), json!(ph)); }
    if let Some(val) = a.get("value").filter(|v| !v.is_empty()) {
        let def = if numeric { val.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or_else(|| json!(val)) } else { json!(val) };
        prop.insert("default".into(), def);
    }
    Value::Object(prop)
}

fn attrs(e: &BytesStart<'_>) -> HashMap<String, String> {
    e.html_attributes().flatten().map(|a| {
        let k = a.key.as_ref().to_ascii_lowercase();
        let v = unescape_with(a.value.as_ref(), resolve_html5_entity).map(std::borrow::Cow::into_owned).unwrap_or_else(|_| a.value.into_owned());
        (k, v)
    }).collect()
}

fn non_empty(v: Option<&String>) -> Option<String> { v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) }
fn collapse(s: &str) -> String { s.split_whitespace().collect::<Vec<_>>().join(" ") }
fn starts_with_other(s: &str) -> bool {
    let t = s.trim_start();
    t.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("other")) && !t.as_bytes().get(5).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

#[cfg(test)]
#[path = "form_tests.rs"]
mod tests;
