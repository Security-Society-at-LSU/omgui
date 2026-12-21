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
    let environment = |name: &str| KeySource::Environment(name.into());
    for (provider, expected) in [("gw", KeySource::ConfigEntry), ("px", KeySource::SecretCommand), ("openai", environment("OPENAI_API_KEY")), ("groq", KeySource::NotConfigured)] {
        assert_eq!(credential_source(&models, provider, builtin_environment_names(provider), &env), expected, "{provider}");
    }
    assert_eq!(credential_source(&models, "ev", &[], &env), KeySource::ConfigEnvironment("GW_KEY".into()));
}
