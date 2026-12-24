use super::*;

#[test]
fn selectors_and_model_refs_round_trip() {
    for text in ["@slow", "@slow:high", "provider/model:high", "provider/vendor/model", "model:custom"] {
        assert_eq!(Selector::parse(text).unwrap().to_string(), text);
    }
    for bad in ["", "a/b c", "@", "@a b", "a,b"] {
        assert!(Selector::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(split_model("openrouter/vendor/model"), Some(("openrouter", "vendor/model")));
    assert!(["model", "/model", "provider/"].iter().all(|s| split_model(s).is_none()));
}

#[test]
fn role_and_model_targets_keep_distinct_meanings_when_effort_changes() {
    let mut role = Selector::parse(" @slow:low ").unwrap();
    assert_eq!((role.role_name(), role.model_name(), role.thinking()), (Some("slow"), None, Some("low")));
    role.thinking = Some("invalid".into());
    assert!(role.validate().is_err());
    role.thinking = None;
    assert_eq!(role.to_string(), "@slow");
    let model = Selector::parse("vendor/model:custom").unwrap();
    assert_eq!((model.role_name(), model.model_name(), model.thinking()), (None, Some("vendor/model:custom"), None));
    assert!(Selector::parse_launch(" @slow:low ").is_err());
}
