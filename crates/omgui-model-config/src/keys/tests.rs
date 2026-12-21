use super::*;

#[test]
fn key_sources_never_carry_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.yml");
    std::fs::write(&path, "providers:\n  gw:\n    apiKey: sk-supersecret\n  px:\n    apiKey: '!op read x'\n  ev:\n    apiKey: GW_KEY\n  only-url:\n    baseUrl: https://local.test\n  mistral:\n    discovery: {type: remote}\n  google:\n    apiKey: 12\n").unwrap();
    let models = ModelsYml::load(&path).unwrap();
    let rows: Vec<_> = candidates(&models).collect();
    assert_eq!(&rows[..4], &[("gw", false), ("px", false), ("ev", false), ("only-url", false)]);
    assert!(rows.contains(&("anthropic", true)));
    assert!(!rows.iter().any(|&(id, _)| id == "mistral" || id == "google"));
    let env = |name: &str| name == "OPENAI_API_KEY";
    for (provider, via) in [
        ("gw", "models.yml"), ("px", "a secret command (models.yml)"), ("ev", "GW_KEY (models.yml)"), ("openai", "OPENAI_API_KEY"),
    ] {
        let (source, hint) = credential_hint(&models, provider, provider == "openai", env).unwrap();
        assert_eq!(source.as_deref(), Some(via), "{provider}");
        assert!(!hint.contains("sk-supersecret") && !hint.contains("!op read x"));
    }
    assert!(credential_hint(&models, "groq", true, env).is_none());
    assert_eq!(credential_hint(&models, "groq", false, env).unwrap().0, None);
}
