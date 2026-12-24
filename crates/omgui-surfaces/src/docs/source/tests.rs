use super::*;
use crate::docs::ooxml::tests::{rels, zip_parts};
use std::io::Write as _;

const R: &str = r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

fn names(parts: &[Listed]) -> Vec<&str> {
    parts.iter().map(|p| p.name.as_str()).collect()
}

#[test]
fn ooxml_parts_are_ordered_paged_and_pretty_printed() {
    let slide = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><a:t xml:space="preserve"> Q&amp;A  </a:t><a:t> </a:t><a:off x="1"  y="2"/><a:e></a:e></p:cSld></p:sld>"#;
    let pptx = zip_parts([
        ("[Content_Types].xml", b"<Types/>".to_vec()),
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "ppt/presentation.xml")])),
        ("ppt/presentation.xml", format!(r#"<p:presentation xmlns:p="urn:p" {R}><p:sldIdLst><p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst></p:presentation>"#).into_bytes()),
        ("ppt/_rels/presentation.xml.rels", rels(&[("rId2", "slide", "slides/slide2.xml"), ("rId3", "slide", "slides/slide10.xml"), ("rId4", "theme", "theme/theme1.xml")])),
        ("ppt/slides/slide2.xml", slide.to_vec()),
        ("ppt/slides/slide10.xml", slide.to_vec()),
        ("ppt/slideMasters/slideMaster1.xml", b"<m/>".to_vec()),
        ("ppt/slideLayouts/slideLayout10.xml", b"<l/>".to_vec()),
        ("ppt/slideLayouts/slideLayout2.xml", b"<l/>".to_vec()),
        ("ppt/theme/theme1.xml", b"<t/>".to_vec()),
        ("ppt/media/image1.png", b"\x89PNG".to_vec()),
    ]);
    let source = || Package::open(&pptx, Format::Pptx).unwrap();
    let listed = source().list().unwrap();
    assert_eq!(names(&listed), [
        "ppt/slides/slide10.xml", "ppt/slides/slide2.xml", "ppt/slideLayouts/slideLayout2.xml", "ppt/slideLayouts/slideLayout10.xml",
        "ppt/slideMasters/slideMaster1.xml", "ppt/theme/theme1.xml", "_rels/.rels", "ppt/_rels/presentation.xml.rels",
        "[Content_Types].xml", "ppt/presentation.xml",
    ]);
    assert!(listed.iter().all(|p| p.language == "xml"));
    let by_page = source().answer(None, Some(1)).unwrap();
    let by_part = source().answer(Some("ppt/slides/slide2.xml"), Some(0)).unwrap();
    assert_eq!(by_part, by_page);
    assert_eq!(by_part["page"], 1);
    for entry in &listed {
        assert_eq!(entry.page, source().index(&entry.name));
    }
    for page in 0..2 {
        let part = source().location(page).unwrap().0;
        assert_eq!(source().index(&part), Some(page));
    }
    assert_eq!(source().location(2), None);
    assert_eq!(source().index("ppt/theme/theme1.xml"), None);
    assert_eq!(source().text("ppt/slides/slide2.xml").unwrap(), concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
        "<p:sld xmlns:p=\"urn:p\" xmlns:a=\"urn:a\">\n",
        "  <p:cSld>\n",
        "    <a:t xml:space=\"preserve\"> Q&amp;A  </a:t>\n",
        "    <a:t> </a:t>\n",
        "    <a:off x=\"1\"  y=\"2\"/>\n",
        "    <a:e></a:e>\n",
        "  </p:cSld>\n",
        "</p:sld>\n",
    ));
    assert_eq!(source().text("ppt/media/image1.png").unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(source().text("ppt/slides/slide9.xml").unwrap_err().code, Errc::NotFound);

    let docx = zip_parts([
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "word/document.xml")])),
        ("word/styles.xml", b"<s/>".to_vec()),
        ("word/_rels/document.xml.rels", rels(&[])),
        ("word/document.xml", b"<w:document xmlns:w=\"urn:w\"/>".to_vec()),
        ("word/theme/theme1.xml", b"<t/>".to_vec()),
    ]);
    let docx = || Package::open(&docx, Format::Docx).unwrap();
    let listed = docx().list().unwrap();
    assert_eq!(names(&listed), ["word/document.xml", "word/theme/theme1.xml", "_rels/.rels", "word/_rels/document.xml.rels", "word/styles.xml"]);
    assert_eq!(docx().location(3), Some(("word/document.xml".into(), 0)));
    assert_eq!(docx().index("word/document.xml"), Some(0));

    let xlsx = zip_parts([
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "xl/workbook.xml")])),
        ("xl/workbook.xml", format!(r#"<workbook {R}><sheets><sheet name="B" sheetId="2" r:id="rId2"/><sheet name="C" sheetId="3" r:id="rId3"/><sheet name="A" sheetId="1" r:id="rId1"/></sheets></workbook>"#).into_bytes()),
        ("xl/_rels/workbook.xml.rels", rels(&[("rId1", "worksheet", "worksheets/sheet1.xml"), ("rId2", "worksheet", "worksheets/sheet2.xml"),
            ("rId2", "worksheet", "worksheets/sheet1.xml"), ("rId3", "chartsheet", "chartsheets/sheet1.xml"), ("rId3", "worksheet", "https://example.com/external")])),
        ("xl/worksheets/sheet1.xml", b"<worksheet/>".to_vec()),
        ("xl/worksheets/sheet2.xml", b"<worksheet/>".to_vec()),
        ("xl/chartsheets/sheet1.xml", b"<chartsheet/>".to_vec()),
        ("xl/styles.xml", b"<styleSheet/>".to_vec()),
    ]);
    let xlsx = || Package::open(&xlsx, Format::Xlsx).unwrap();
    let listed = xlsx().list().unwrap();
    assert_eq!(names(&listed)[..2], ["xl/worksheets/sheet2.xml", "xl/worksheets/sheet1.xml"]);
    assert_eq!(xlsx().location(1), Some(("xl/worksheets/sheet1.xml".into(), 1)));
    assert_eq!(xlsx().index("xl/worksheets/sheet2.xml"), Some(0));
    assert_eq!(xlsx().location(2), None);

    let huge = format!("<w:document xmlns:w=\"urn:w\"><w:t>{}</w:t></w:document>", "x".repeat(MAX_TEXT));
    assert_oversized_part(huge);
    assert!(Format::Png.is_image() && !Format::Pdf.is_image());
    assert_eq!(Package::open(b"", Format::Png).err().unwrap().code, Errc::InvalidArgument);
}

fn assert_oversized_part(xml: String) {
    let docx = zip_parts([("word/document.xml", xml.into_bytes())]);
    let error = Package::open(&docx, Format::Docx).unwrap().text("word/document.xml").unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(error.message.contains("8 MiB"), "{error}", error = error.message);
}

#[test]
fn pretty_printing_deep_nesting_is_bounded() {
    let mixed = "<a>\n  <b>é&amp;<![CDATA[<>]]></b>\n  <!--comment-->\n  <?go?>\n</a>\n";
    assert_eq!(pretty_xml(mixed).unwrap(), mixed);
    let n = 200_000;
    let xml = format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
    let out = pretty_xml(&xml).unwrap();
    assert!(out.len() <= MAX_TEXT + 2 * n + 8, "{}", out.len());
    assert_oversized_part(xml);
}

pub(crate) fn tiny_pdf() -> Vec<u8> {
    let mut deflate = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    deflate.write_all(b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET").unwrap();
    let packed = deflate.finish().unwrap();
    let mut flated = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", packed.len()).into_bytes();
    flated.extend_from_slice(&packed);
    flated.extend_from_slice(b"\nendstream");
    crate::docs::pdf::tests::pdf_objects(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".as_slice(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents [4 0 R 5 0 R] >>",
        &flated,
        b"<< /Length 8 >>\nstream\n0 0 m S\nendstream",
    ])
}

#[test]
fn pdf_parts_decode_page_streams_and_list_objects() {
    let bytes = tiny_pdf();
    let pdf = Pdf::new(bytes).unwrap();
    let answer = |part, page| pdf_answer(&pdf, part, page);
    let listed = pdf_parts(pdf.pages().len());
    assert_eq!(names(&listed), ["page 1", "objects"]);
    assert!(listed.iter().all(|p| p.language == "pdf"));
    let first = answer(Some("page 1"), None).unwrap();
    let page = first["text"].as_str().unwrap();
    assert!(page.starts_with("BT /F1 12 Tf 72 700 Td (Hello) Tj ET"), "{page}");
    assert!(page.contains("0 0 m S"), "{page}");
    let objects = answer(Some("objects"), None).unwrap();
    let objects = objects["text"].as_str().unwrap();
    assert!(objects.contains("/Catalog") && objects.contains("/FlateDecode") && objects.contains("stream ("), "{objects}");
    assert!(!objects.contains("Hello"));
    assert_eq!(answer(None, Some(0)).unwrap(), first);
    assert_eq!(first["part"], "page 1");
    assert_eq!(first["page"], 0);
    assert_eq!(answer(None, Some(1)).unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(answer(Some("page 2"), None).unwrap_err().code, Errc::NotFound);
}
