use crate::docs::{Format, Result, invalid, request};
use omgui_util_api::error::Error;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;
use quick_xml::{Reader, XmlVersion};
use std::borrow::Cow;
use std::io::{Cursor, Read};

const MAX_PART_BYTES: u64 = 512 << 20;

pub(crate) type XmlResult<T> = std::result::Result<T, String>;

pub(crate) struct Package<'b> {
    zip: zip::ZipArchive<Cursor<&'b [u8]>>,
    pub(super) format: Format,
}

impl<'b> Package<'b> {
    pub fn open(bytes: &'b [u8], format: Format) -> Result<Self> {
        if !matches!(format, Format::Xlsx | Format::Docx | Format::Pptx) {
            return Err(request(format!("{format} files have no source")));
        }
        let zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| invalid(format, e))?;
        Ok(Self { zip, format })
    }

    pub fn invalid(&self, message: impl std::fmt::Display) -> Error {
        invalid(self.format, message)
    }

    pub fn names(&self) -> impl Iterator<Item = Result<Cow<'_, str>>> {
        self.zip.file_names().map(move |name| name.map_err(|e| self.invalid(e)))
    }

    pub fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        let file = match self.zip.by_name(name) {
            Ok(file) => file,
            Err(zip::result::ZipError::FileNotFound) => return Ok(None),
            Err(e) => return Err(invalid(self.format, format!("{name}: {e}"))),
        };
        let mut out = Vec::new();
        let read = file.take(MAX_PART_BYTES + 1).read_to_end(&mut out);
        read.map_err(|e| self.invalid(format!("{name}: {e}")))?;
        if out.len() as u64 > MAX_PART_BYTES {
            return Err(self.invalid(format!("{name} is larger than {} MiB", MAX_PART_BYTES >> 20)));
        }
        Ok(Some(out))
    }

    pub fn parsed<T>(&mut self, name: &str, parse: impl FnOnce(&str) -> XmlResult<T>) -> Result<Option<T>> {
        let Some(bytes) = self.read(name)? else { return Ok(None) };
        let xml = String::from_utf8(bytes).map_err(|_| self.invalid(format!("{name} is not UTF-8 XML")))?;
        parse(&xml).map(Some).map_err(|m| self.invalid(format!("{name}: {m}")))
    }

    pub fn each_element(&mut self, name: &str, mut visit: impl FnMut(&BytesStart<'_>) -> XmlResult<()>) -> Result<()> {
        self.parsed(name, |xml| {
            let mut reader = xml_reader(xml);
            loop {
                match reader.read_event().map_err(|e| e.to_string())? {
                    Event::Start(e) | Event::Empty(e) => visit(&e)?,
                    Event::Eof => return Ok(()),
                    _ => {}
                }
            }
        }).map(drop)
    }

    pub fn targets(&mut self, part: &str, suffix: &str, mut accept: impl FnMut(String, String)) -> Result<()> {
        let path = resolve_target(part, &format!("_rels/{}.rels", part.rsplit('/').next().unwrap_or(part)));
        self.each_element(&path, |e| {
            if e.local_name().as_ref() != "Relationship" || attr(e, "TargetMode")?.is_some_and(|m| m == "External") {
                return Ok(());
            }
            let (Some(id), Some(kind), Some(target)) = (attr(e, "Id")?, attr(e, "Type")?, attr(e, "Target")?) else {
                return Err("Relationship lacks Id, Type or Target".into());
            };
            if kind.ends_with(suffix) {
                accept(id.into_owned(), resolve_target(part, &target));
            }
            Ok(())
        })
    }
}

pub(crate) fn resolve_target(source: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.to_owned();
    }
    let mut segments: Vec<&str> = source.rsplit_once('/').map(|(dir, _)| dir.split('/').collect()).unwrap_or_default();
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => drop(segments.pop()),
            s => segments.push(s),
        }
    }
    segments.join("/")
}

pub(crate) fn xml_reader(xml: &str) -> Reader<&[u8]> {
    Reader::from_str(xml.strip_prefix('\u{feff}').unwrap_or(xml))
}

pub(crate) fn find_attr<'e>(e: &'e BytesStart<'_>, matches: impl Fn(QName<'_>) -> bool) -> XmlResult<Option<Cow<'e, str>>> {
    for attr in e.attributes().with_checks(false) {
        let attr = attr.map_err(|err| err.to_string())?;
        if matches(attr.key) {
            return attr.normalized_value(XmlVersion::Implicit1_0).map(Some).map_err(|err| err.to_string());
        }
    }
    Ok(None)
}

pub(crate) fn attr<'e>(e: &'e BytesStart<'_>, local: &str) -> XmlResult<Option<Cow<'e, str>>> {
    find_attr(e, |key| key.local_name().as_ref() == local)
}

pub(super) fn letters(n: u32, upper: bool) -> String {
    let i = n.max(1) - 1;
    let first = if upper { b'A' } else { b'a' };
    std::iter::repeat_n(char::from(first + (i % 26) as u8), (i / 26 + 1) as usize).collect()
}

pub(super) fn roman(mut n: u32, upper: bool) -> String {
    const NUMERALS: [(u32, &str); 13] = [
        (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"),
        (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
    ];
    let mut out = String::new();
    for (value, numeral) in NUMERALS {
        while n >= value {
            out.push_str(numeral);
            n -= value;
        }
    }
    if !upper {
        out.make_ascii_lowercase();
    }
    out
}

#[cfg(test)]
pub(super) mod tests;
