use super::*;
use omgui_util_api::error::Errc;
use serde_json::json;

#[tokio::test]
async fn source_queries_list_parts_and_answer_text_by_part_or_page() {
    let query: DataQuery = serde_json::from_value(json!({ "kind": "source", "page": 0 })).unwrap();
    assert_eq!(query, DataQuery::Source { part: None, page: Some(0) });
    let pdf = crate::docs::source::tests::tiny_pdf();
    let server = DocsServer::new(Fonts::none());
    let loaded = server.open_bytes("example.pdf", pdf).await.unwrap();
    let answer = |part, page| loaded.answer(DataQuery::Source { part, page });
    let listed = answer(None, None).unwrap();
    assert_eq!(listed, json!([{ "name": "page 1", "language": "pdf", "page": 0 }, { "name": "objects", "language": "pdf", "page": null }]));
    let by_page = answer(None, Some(0)).unwrap();
    assert_eq!((&by_page["part"], &by_page["language"], &by_page["page"]), (&json!("page 1"), &json!("pdf"), &json!(0)));
    assert!(by_page["text"].as_str().unwrap().contains("(Hello) Tj"));
    let objects = answer(Some("objects".into()), None).unwrap();
    assert_eq!(objects["page"], Value::Null);
    assert_eq!(answer(None, Some(4)).unwrap_err().code, Errc::InvalidArgument);
    let png = crate::docs::Rgba::new(1, 1).to_png().unwrap();
    let image = server.open_bytes("example.png", png).await.unwrap();
    assert_eq!(image.answer(DataQuery::Source { part: None, page: None }).unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(image.answer(query).unwrap_err().code, Errc::InvalidArgument);
}
