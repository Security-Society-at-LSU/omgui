use crate::docs::ooxml::{Package, find_attr, xml_reader};
use crate::docs::{Format, json, request};
use omgui_util_api::error::{Errc, Error, Result};
use quick_xml::events::Event;
use std::fmt::Write;
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::Object;
use std::collections::HashMap;
use std::rc::Rc;
use serde_json::Value;

pub const MAX_TEXT: usize = 8 << 20;

const OBJECTS: &str = "objects";

#[derive(serde::Serialize)]
pub(super) struct Listed {
    name: String,
    language: &'static str,
    page: Option<usize>,
}

pub(super) fn pdf_parts(count: usize) -> Vec<Listed> {
    let entry = |name, page| Listed { name, language: "pdf", page };
    let pages = (0..count).map(|i| entry(format!("page {}", i + 1), Some(i)));
    pages.chain([entry(OBJECTS.into(), None)]).collect()
}

fn response(part: &str, language: &str, page: Option<usize>, text: String) -> Result<Value> {
    if text.len() > MAX_TEXT { return Err(too_big(part, text.len())); }
    let mut value = serde_json::json!({ "part": part, "language": language, "page": page });
    value["text"] = text.into();
    Ok(value)
}

fn no_page(page: usize) -> Error {
    request(format!("page {page} is out of range or has no source part"))
}

impl Package<'_> {
    pub(super) fn answer(mut self, part: Option<&str>, page: Option<usize>) -> Result<Value> {
        if let Some(part) = part {
            let text = self.text(part)?;
            return response(part, "xml", self.index(part), text);
        }
        let Some(page) = page else { return json(&self.list()?) };
        let (part, index) = self.location(page).ok_or_else(|| no_page(page))?;
        response(&part, "xml", Some(index), self.text(&part)?)
    }

    fn list(mut self) -> Result<Vec<Listed>> {
        let mut entries = Vec::new();
        for name in self.names() {
            let name = name?;
            if is_xml(&name) {
                entries.push(Listed { name: name.into_owned(), language: "xml", page: None });
            }
        }
        let pages: HashMap<_, _> = page_parts(&mut self)?.into_iter().enumerate().rev().map(|(i, name)| (name, i)).collect();
        for entry in &mut entries {
            entry.page = pages.get(entry.name.as_str()).copied();
        }
        entries.sort_by_cached_key(|e| {
            let group = match e.name.as_str() {
                _ if e.page.is_some() => 0,
                name if name.ends_with(".rels") => 4,
                name if name.contains("Layouts/") => 1,
                name if name.contains("Masters/") => 2,
                name if name.rsplit('/').next().is_some_and(|file| file.starts_with("theme")) => 3,
                _ => 5,
            };
            (group, e.page, natural(&e.name))
        });
        Ok(entries)
    }

    fn text(&mut self, part: &str) -> Result<String> {
        if !is_xml(part) {
            return Err(request(format!("{part} is a binary part, not XML")));
        }
        let data = self.read(part)?.ok_or_else(|| missing(self.format, part))?;
        if data.len() > MAX_TEXT { return Err(too_big(part, data.len())); }
        let xml = std::str::from_utf8(&data).map_err(|_| self.invalid(format!("{part} is not UTF-8 XML")))?;
        let text = pretty_xml(xml).map_err(|m| self.invalid(format!("{part}: {m}")))?;
        if text.len() > MAX_TEXT { return Err(too_big(part, text.len())); }
        Ok(text)
    }

    fn location(&mut self, page: usize) -> Option<(Rc<str>, usize)> {
        let pages = page_parts(self).ok()?;
        let part = pages.get(if self.format == Format::Docx { 0 } else { page })?;
        Some((part.clone(), pages.iter().position(|p| p == part)?))
    }

    fn index(&mut self, part: &str) -> Option<usize> {
        page_parts(self).ok()?.iter().position(|p| p.as_ref() == part)
    }
}

fn missing(format: Format, part: &str) -> Error {
    omgui_util_api::error::err(Errc::NotFound, format!("the {format} file has no part `{part}`"))
}

fn too_big(part: &str, len: usize) -> Error {
    let size = len as f64 / f64::from(1 << 20);
    request(format!("{part} is {size:.1} MiB of text, more than the {} MiB limit", MAX_TEXT >> 20))
}

fn is_xml(name: &str) -> bool {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    ["xml", "rels", "vml"].iter().any(|x| ext.eq_ignore_ascii_case(x))
}

fn page_parts(package: &mut Package<'_>) -> Result<Vec<Rc<str>>> {
    let mut main = None;
    package.targets("", "/officeDocument", |_, target| { main.get_or_insert(target); })?;
    let Some(main) = main else { return Ok(Vec::new()) };
    let (list, kind) = match package.format {
        Format::Docx => return Ok(vec![main.into()]),
        Format::Pptx => ("sldId", "/slide"),
        _ => ("sheet", "/worksheet"),
    };
    let mut rels = HashMap::new();
    package.targets(&main, kind, |id, target| { rels.entry(id).or_insert_with(|| Rc::<str>::from(target)); })?;
    let mut pages = Vec::new();
    package.each_element(&main, |e| {
        if e.local_name().as_ref() == list
            && let Some(id) = find_attr(e, |k| k.as_ref().ends_with(":id"))?
            && let Some(target) = rels.get(id.as_ref())
        {
            pages.push(target.clone());
        }
        Ok(())
    })?;
    Ok(pages)
}

fn natural(name: &str) -> Vec<(String, u64)> {
    let mut key = Vec::new();
    let mut rest = name;
    while !rest.is_empty() {
        let text_end = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let digits_end = rest[text_end..].find(|c: char| !c.is_ascii_digit()).map_or(rest.len(), |i| text_end + i);
        key.push((rest[..text_end].to_owned(), rest[text_end..digits_end].parse().unwrap_or(0)));
        rest = &rest[digits_end..];
    }
    key
}

fn pretty_xml(xml: &str) -> std::result::Result<String, String> {
    let mut reader = xml_reader(xml);
    let mut writer = quick_xml::Writer::new(Vec::with_capacity(xml.len() + xml.len() / 4));
    let mut depth = 0usize;
    let (mut open, mut inline) = (false, false);
    let mut pending_space = String::new();
    let newline = |out: &mut Vec<u8>, depth: usize| {
        if !out.is_empty() {
            out.push(b'\n');
        }
        out.resize(out.len() + 2 * depth, b' ');
    };
    while writer.get_ref().len() <= MAX_TEXT {
        let event = reader.read_event().map_err(|e| e.to_string())?;
        let out = writer.get_mut();
        match &event {
            Event::Eof => {
                out.push(b'\n');
                break;
            }
            Event::Text(t) if t.trim().is_empty() && !inline => {
                pending_space.push_str(t);
                continue;
            }
            Event::Text(_) => {
                out.extend_from_slice(pending_space.as_bytes());
                inline = true;
            }
            Event::GeneralRef(_) | Event::CData(_) => inline = true,
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if open && !inline {
                    out.extend_from_slice(pending_space.as_bytes());
                } else if !inline {
                    newline(out, depth);
                }
                (open, inline) = (false, false);
            }
            Event::Start(_) | Event::Empty(_) => {
                newline(out, depth);
                (open, inline) = (matches!(event, Event::Start(_)), false);
                depth += usize::from(open);
            }
            _ => newline(out, depth),
        }
        pending_space.clear();
        writer.write_event(event).map_err(|e| e.to_string())?;
    }
    String::from_utf8(writer.into_inner()).map_err(|e| e.to_string())
}

pub(super) fn pdf_answer(pdf: &Pdf, part: Option<&str>, page: Option<usize>) -> Result<Value> {
    if part == Some(OBJECTS) {
        let mut out = String::new();
        for (n, object) in pdf.objects().into_iter().enumerate() {
            writeln!(out, "% object {}", n + 1).ok();
            match object {
                Object::Stream(s) => writeln!(out, "{}\nstream ({} bytes)\n", s.dict(), s.raw_data().len()),
                other => writeln!(out, "{other}\n"),
            }.ok();
            if out.len() > MAX_TEXT { break; }
        }
        return response(OBJECTS, "pdf", None, out);
    }
    let count = pdf.pages().len();
    let name;
    let (part, index) = match (part, page) {
        (Some(part), _) => {
            let number = part.strip_prefix("page ").and_then(|s| s.parse::<usize>().ok());
            let index = number.and_then(|n| n.checked_sub(1)).filter(|&i| i < count).ok_or_else(|| missing(Format::Pdf, part))?;
            (part, index)
        }
        (None, Some(i)) if i < count => {
            name = format!("page {}", i + 1);
            (name.as_str(), i)
        }
        (None, Some(i)) => return Err(no_page(i)),
        (None, None) => return json(&pdf_parts(count)),
    };
    let stream = pdf.pages()[index].page_stream().unwrap_or_default();
    if stream.len() > MAX_TEXT {
        let lengths = stream.utf8_chunks().map(|chunk| chunk.valid().len() + if chunk.invalid().is_empty() { 0 } else { 3 });
        let len = lengths.fold(0, usize::saturating_add);
        return Err(too_big(part, len));
    }
    response(part, "pdf", Some(index), String::from_utf8_lossy(stream).into_owned())
}

#[cfg(test)]
pub(crate) mod tests;
