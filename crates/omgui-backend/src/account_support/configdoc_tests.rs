use super::*;

#[test]
fn edits_keep_order_and_comments_and_refuse_non_container_parents() {
    let mut json = JsonDoc::parse(r#"{"z":1,"nested":{"b":2,"a":"old"},"a":3}"#, "settings").unwrap();
    json.set("settings", &["nested", "a"], Some("new")).unwrap();
    json.set("settings", &["nested", "b"], None).unwrap();
    json.set("settings", &["nested", "c"], Some("last")).unwrap();
    assert_eq!(json.render(), "{\n  \"z\": 1,\n  \"nested\": {\n    \"a\": \"new\",\n    \"c\": \"last\"\n  },\n  \"a\": 3\n}\n");
    assert_eq!(json.set("settings", &["z", "child"], Some("x")).unwrap_err().code, Errc::Unsupported);
    let mut toml = TomlDoc::parse("# header\n[model]\nname = 'old' # note\n", "config").unwrap();
    toml.set("config", &["model", "name"], Some("new")).unwrap();
    assert_eq!((toml.string(&["model", "name"]), toml.render().as_str()), (Some("new"), "# header\n[model]\nname = \"new\" # note\n"));
}

#[test]
fn removing_an_absent_key_leaves_parent_containers_untouched() {
    fn check(mut doc: impl ConfigDoc, label: &str) {
        let original = doc.render();
        for parent in ["missing", "scalar"] {
            doc.set(label, &[parent, "name"], None).unwrap();
            doc.set(label, &[parent, "nested", "name"], None).unwrap();
            assert_eq!(doc.render(), original);
        }
        doc.set(label, &["nested", "name"], Some("value")).unwrap();
        assert_eq!(doc.string(&["nested", "name"]), Some("value"));
        doc.set(label, &["nested", "name"], None).unwrap();
        assert_eq!(doc.string(&["nested", "name"]), None);
    }
    check(JsonDoc::parse(r#"{"scalar":true}"#, "settings").unwrap(), "settings");
    check(TomlDoc::parse("scalar = true\n", "config").unwrap(), "config");
}

#[test]
fn an_explicit_model_reset_preserves_unrecognized_effort() {
    let fields = ModelFields { effort_key: "effortLevel", efforts: &["high"], default_model: Some("default") };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let raw = r#"{"model":"default","effortLevel":"future"}"#;
    std::fs::write(&path, raw).unwrap();
    fields.write::<JsonDoc>(&path, &ModelSettings::default()).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
    fields.write::<JsonDoc>(&path, &ModelSettings { model: Some("default".into()), effort: None }).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "{\n  \"effortLevel\": \"future\"\n}\n");
}
