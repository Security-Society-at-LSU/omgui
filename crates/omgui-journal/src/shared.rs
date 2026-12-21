use omgui_core_api::{ElementKind, attr};

pub const FILE_PART_PLACEHOLDER: &str = r#"{"type":"file"}"#;

pub fn is_opencode_record(kind: ElementKind, attrs: &omgui_core_api::Attrs) -> bool {
    kind == ElementKind::Ext && attrs.get(attr::HARNESS).and_then(|v| v.as_str()) == Some("opencode")
        && matches!(attrs.get(attr::TYPE).and_then(|v| v.as_str()), Some("part" | "message"))
}

pub fn shared_text<'a>(kind: ElementKind, attrs: &omgui_core_api::Attrs, text: &'a str) -> &'a str {
    if !is_opencode_record(kind, attrs) { return text }
    if text == "{}" || attrs.get(attr::TYPE).and_then(|v| v.as_str()) == Some("message") { return "{}" }
    #[derive(serde::Deserialize)]
    struct Part<'a> { #[serde(rename = "type")] kind: &'a str }
    match serde_json::from_str::<Part>(text).map(|part| part.kind) {
        Ok("file") | Err(_) => FILE_PART_PLACEHOLDER,
        Ok("step-start") => r#"{"type":"step-start"}"#,
        Ok("step-finish") => r#"{"type":"step-finish"}"#,
        Ok("patch") => r#"{"type":"patch"}"#,
        Ok("snapshot") => r#"{"type":"snapshot"}"#,
        Ok(_) => "{}",
    }
}
