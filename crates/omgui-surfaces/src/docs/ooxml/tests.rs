use std::io::{Cursor, Write};

pub(in crate::docs) type ZipPart = (&'static str, Vec<u8>);

pub(in crate::docs) fn zip_parts(parts: impl IntoIterator<Item = ZipPart>) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub(crate) fn rels(entries: &[(&str, &str, &str)]) -> Vec<u8> {
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let body: String = entries
        .iter()
        .map(|(id, kind, target)| {
            let mode = if target.starts_with("http") { r#" TargetMode="External""# } else { "" };
            let kind = if kind.starts_with("http") { (*kind).to_owned() } else { format!("{rel}/{kind}") };
            format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"{mode}/>"#)
        })
        .collect();
    format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#).into_bytes()
}

#[test]
fn office_numbering_repeats_letters_and_uses_subtractive_roman_numerals() {
    assert_eq!(super::letters(27, true), "AA");
    assert_eq!(super::letters(28, false), "bb");
    assert_eq!(super::roman(49, false), "xlix");
}
