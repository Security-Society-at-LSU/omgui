use crate::docs::ooxml::{Package, find_attr, xml_reader};
use crate::docs::{Format, invalid, json, request};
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

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Part {
    pub name: String,
    pub language: &'static str,
}

pub fn has_source(format: Format) -> bool {
    !format.is_image()
}

pub fn parts(format: Format, bytes: &[u8]) -> Result<Vec<Part>> {
    let entries = Source::open(format, bytes)?.list()?;
    Ok(entries.into_iter().map(|entry| entry.part).collect())
}

#[derive(serde::Serialize)]
pub(super) struct Listed {
    #[serde(flatten)]
    part: Part,
    page: Option<usize>,
}

pub fn part_text(format: Format, bytes: &[u8], part: &str) -> Result<String> {
    if matches!(format.spec().sniff, super::Sniff::ZipPart(_)) && !is_xml(part) {
        return Err(binary(part));
    }
    Source::open(format, bytes)?.text(part)
}

pub fn part_for_page(format: Format, bytes: &[u8], page: usize) -> Option<String> {
    Source::open(format, bytes).ok()?.location(page).map(|(part, _)| part)
}

pub fn page_for_part(format: Format, bytes: &[u8], part: &str) -> Option<usize> {
    Source::open(format, bytes).ok()?.index(part)
}

pub(super) enum Source<'a> {
    Pdf(Pdf),
    Office(Package<'a>),
}

pub(super) fn pdf_parts(count: usize) -> Vec<Listed> {
    let entry = |name, page| Listed { part: Part { name, language: "pdf" }, page };
    let pages = (0..count).map(|i| entry(format!("page {}", i + 1), Some(i)));
    pages.chain([entry(OBJECTS.into(), None)]).collect()
}

impl<'a> Source<'a> {
    pub(super) fn open(format: Format, bytes: &'a [u8]) -> Result<Self> {
        match format {
            Format::Pdf => Pdf::new(bytes.to_vec()).map(Self::Pdf).map_err(|_| invalid(format, "not a readable PDF document")),
            Format::Docx | Format::Xlsx | Format::Pptx => Package::open(bytes, format).map(Self::Office),
            _ => Err(request(format!("{format} files have no source"))),
        }
    }

    pub(super) fn answer(mut self, part: Option<&str>, page: Option<usize>) -> Result<Value> {
        let (part, page) = match (part, page) {
            (Some(part), _) => (part.to_owned(), None),
            (None, Some(page)) => self.location(page)
                .map(|(part, index)| (part, Some(index)))
                .ok_or_else(|| request(format!("page {page} is out of range or has no source part")))?,
            (None, None) => return json(&self.list()?),
        };
        let text = self.text(&part)?;
        let page = page.or_else(|| self.index(&part));
        let language = if matches!(self, Self::Pdf(_)) { "pdf" } else { "xml" };
        Ok(serde_json::json!({ "part": part, "language": language, "page": page, "text": text }))
    }

    fn list(self) -> Result<Vec<Listed>> {
        match self {
            Self::Pdf(pdf) => Ok(pdf_parts(pdf.pages().len())),
            Self::Office(mut package) => {
                let mut entries = Vec::new();
                for name in package.names() {
                    let name = name?;
                    if is_xml(&name) {
                        entries.push(Listed { part: Part { name: name.into_owned(), language: "xml" }, page: None });
                    }
                }
                let pages: HashMap<_, _> = page_parts(&mut package)?.into_iter().enumerate().rev().map(|(i, name)| (name, i)).collect();
                for entry in &mut entries {
                    entry.page = pages.get(entry.part.name.as_str()).copied();
                }
                entries.sort_by_cached_key(|e| (rank(&e.part.name, e.page), e.page, natural(&e.part.name)));
                Ok(entries)
            }
        }
    }

    fn text(&mut self, part: &str) -> Result<String> {
        let text = match self {
            Self::Pdf(pdf) => pdf_text(pdf, part)?,
            Self::Office(package) => {
                if !is_xml(part) {
                    return Err(binary(part));
                }
                let data = package.read(part)?.ok_or_else(|| missing(package.format, part))?;
                if data.len() > MAX_TEXT {
                    return Err(too_big(part, data.len()));
                }
                let xml = std::str::from_utf8(&data).map_err(|_| package.invalid(format!("{part} is not UTF-8 XML")))?;
                pretty_xml(xml).map_err(|m| package.invalid(format!("{part}: {m}")))?
            }
        };
        if text.len() > MAX_TEXT { return Err(too_big(part, text.len())); }
        Ok(text)
    }

    fn location(&mut self, page: usize) -> Option<(String, usize)> {
        match self {
            Self::Pdf(pdf) => (page < pdf.pages().len()).then(|| (format!("page {}", page + 1), page)),
            Self::Office(package) => {
                let pages = page_parts(package).ok()?;
                let part = pages.get(if package.format == Format::Docx { 0 } else { page })?;
                Some((part.to_string(), pages.iter().position(|p| p == part)?))
            }
        }
    }

    fn index(&mut self, part: &str) -> Option<usize> {
        match self {
            Self::Pdf(pdf) => pdf_index(part).filter(|&i| i < pdf.pages().len()),
            Self::Office(package) => page_parts(package).ok()?.iter().position(|p| p.as_ref() == part),
        }
    }
}

fn missing(format: Format, part: &str) -> Error {
    omgui_util_api::error::err(Errc::NotFound, format!("the {format} file has no part `{part}`"))
}

fn too_big(part: &str, len: usize) -> Error {
    let size = len as f64 / f64::from(1 << 20);
    request(format!("{part} is {size:.1} MiB of text, more than the {} MiB limit", MAX_TEXT >> 20))
}

fn binary(part: &str) -> Error {
    request(format!("{part} is a binary part, not XML"))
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

fn rank(name: &str, page: Option<usize>) -> u8 {
    let file = name.rsplit('/').next().unwrap_or(name);
    if page.is_some() {
        0
    } else if name.ends_with(".rels") {
        4
    } else if name.contains("Layouts/") {
        1
    } else if name.contains("Masters/") {
        2
    } else if file.starts_with("theme") {
        3
    } else {
        5
    }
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

fn pdf_index(part: &str) -> Option<usize> {
    part.strip_prefix("page ")?.parse::<usize>().ok()?.checked_sub(1)
}

fn pdf_text(pdf: &Pdf, part: &str) -> Result<String> {
    if part == OBJECTS {
        let mut out = String::new();
        for (n, object) in pdf.objects().into_iter().enumerate() {
            match object {
                Object::Stream(stream) => {
                    writeln!(out, "% object {}\n{}\nstream ({} bytes)\n", n + 1, stream.dict(), stream.raw_data().len()).ok();
                }
                other => {
                    writeln!(out, "% object {}\n{other}\n", n + 1).ok();
                }
            }
            if out.len() > MAX_TEXT {
                break;
            }
        }
        return Ok(out);
    }
    let index = pdf_index(part).filter(|&i| i < pdf.pages().len()).ok_or_else(|| missing(Format::Pdf, part))?;
    let stream = pdf.pages()[index].page_stream().unwrap_or_default();
    if stream.len() > MAX_TEXT {
        let lengths = stream.utf8_chunks().map(|chunk| chunk.valid().len() + if chunk.invalid().is_empty() { 0 } else { 3 });
        let len = lengths.fold(0, usize::saturating_add);
        return Err(too_big(part, len));
    }
    Ok(String::from_utf8_lossy(stream).into_owned())
}

#[cfg(test)]
pub(crate) mod tests;
