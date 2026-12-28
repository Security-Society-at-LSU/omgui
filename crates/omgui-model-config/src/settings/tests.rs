use super::*;

const CONFIG: &str = "# my omp settings\nmodelRoles:\n  default: anthropic/claude-x:high\n  smol: \"@default\"\nretry:\n  fallbackChains:\n    default:\n      - openai/gpt-y\nmodelProviderOrder:\n  - openai\nenabledModels:\n  - anthropic/*\n  - path: ~/work\n    models:\n      - openai/gpt-y\ndisabledProviders:\n  - ollama\n  - paths:\n      - ~/secret\n    providers:\n      - openai\ntheme:\n  dark: titanium\n";
const MODELS: &str = "providers:\n  gw:\n    baseUrl: https://gw.example.com/v1\n    api: openai-completions\n    apiKey: \"!op read op://dev/gw\"\n    headers:\n      X-Team: core\n    models:\n      - id: m1\n        name: Model One\n  anthropic:\n    modelOverrides:\n      claude-x:\n        name: Claude X (team)\n        contextWindow: 200000\n        cost:\n          input: 1\n";

fn load() -> (tempfile::TempDir, OmpConfig, ModelsYml, ModelSettings) {
    let dir = tempfile::tempdir().unwrap();
    let config = omgui_fs::testing::fixture_file(dir.path().join("config.yml"), CONFIG);
    let models = omgui_fs::testing::fixture_file(dir.path().join("models.yml"), MODELS);
    let config = OmpConfig::load(&config).unwrap();
    let models = ModelsYml::load(&models).unwrap();
    let s = read(&config, &models);
    (dir, config, models, s)
}

fn model(provider: &str, id: &str) -> RpcModel {
    serde_json::from_value(serde_json::json!({"id": id, "name": id, "provider": provider})).unwrap()
}

fn catalog() -> [RpcModel; 3] {
    [model("anthropic", "claude-x"), model("anthropic", "claude-z"), model("openai", "gpt-y")]
}

fn read(config: &OmpConfig, models: &ModelsYml) -> ModelSettings {
    settings(config, models, &catalog(), &HashMap::from([("anthropic".into(), "Anthropic".into())]))
}

fn field(key: &str, value: FieldValue) -> (String, FieldValue) { (key.into(), value) }

fn provider_input(provider: &CustomProvider) -> ProviderInput {
    let (auth, api_key_env) = match &provider.api_key {
        Some(ApiKeySetting::EnvVar(name)) => ("apiKey", name.clone()),
        Some(ApiKeySetting::Command | ApiKeySetting::Literal) => ("keep", String::new()),
        None => (provider.auth.as_str(), String::new()),
    };
    ProviderInput {
        id: provider.id.clone(), base_url: provider.base_url.clone(), api: provider.api.clone(), models: provider.models.clone(),
        auth: auth.into(), api_key_env,
    }
}

#[test]
fn global_model_edits_keep_scoped_aliases_in_canonical_order() {
    let (_dir, path) = omgui_fs::testing::temporary_path("config.yml");
    std::fs::write(&path, "enabledModels:\n  - b/*\n  - pathPrefixes: [~/shared]\n    pathPrefix: ~/project\n    patterns: [b/*]\n    items: a/*\n").unwrap();
    let mut config = OmpConfig::load(&path).unwrap();
    set_model(&mut config, &[model("a", "x"), model("b", "x")], "a/x", true).unwrap();
    let entry = &config.doc.get(&[ENABLED]).unwrap()[0];
    assert_eq!(entry["paths"], crate::yaml::ystrs(["~/project", "~/shared"]));
    assert_eq!(entry["models"], crate::yaml::ystrs(["a/*", "b/*"]));
}

#[test]
fn reads_every_section() {
    let (_dir, config, _, s) = load();
    let roles = config.model_roles().unwrap();
    assert_eq!(roles[0].candidates[0].to_string(), "anthropic/claude-x:high");
    assert_eq!(config.fallback_chain("default").unwrap().unwrap()[0].to_string(), "openai/gpt-y");
    assert_eq!(roles[1].candidates[0].to_string(), "@default");
    assert_eq!(s.models.iter().map(|t| t.enabled).collect::<Vec<_>>(), [true, true, false]);
    let providers: Vec<_> = s.providers.iter().map(|p| (p.id.as_str(), p.name.as_str(), p.enabled)).collect();
    assert_eq!(providers, [("openai", "", true), ("anthropic", "Anthropic", true), ("ollama", "", false)]);
    let fields = BTreeMap::from([field("name", FieldValue::Text("Claude X (team)".into())), field("contextWindow", FieldValue::Int(200_000))]);
    assert_eq!(s.overrides, [ModelOverride { selector: "anthropic/claude-x".into(), fields }]);
    let gw = CustomProvider { id: "gw".into(), base_url: "https://gw.example.com/v1".into(), api: "openai-completions".into(),
        api_key: Some(ApiKeySetting::Command), models: vec!["m1".into()], ..Default::default() };
    assert_eq!(s.custom_providers, [gw]);
}

#[test]
fn saves_touch_only_changed_keys_and_read_back() {
    type Edit = fn(&mut OmpConfig, &mut ModelsYml, &mut ModelSettings);
    let (cfg, yml) = ((true, false), (false, true));
    let cases: [(Edit, (bool, bool), &[&str], &[&str]); 7] = [
        (|config, _, _| set_model(config, &catalog(), "anthropic/claude-x", true).unwrap(), (false, false), &[], &[]),
        (|config, _, s| {
            set_model(config, &catalog(), "openai/gpt-y", true).unwrap();
            s.models[2].enabled = true;
        }, cfg, &["enabledModels:\n  - path: ~/work\n"], &["anthropic/*"]),
        (|config, _, s| {
            set_model(config, &catalog(), "anthropic/claude-z", false).unwrap();
            s.models[1].enabled = false;
        }, cfg, &["enabledModels:\n  - anthropic/claude-x\n  - path: ~/work\n"], &["anthropic/*"]),
        (
            |config, _, s| {
                s.providers.swap(0, 1);
                config.set_provider_order(s.providers.iter().map(|p| &p.id)).unwrap();
                set_provider(config, &catalog(), "ollama", true).unwrap();
                set_provider(config, &catalog(), "openai", false).unwrap();
                s.providers[2].enabled = true;
                s.providers[1].enabled = false;
            },
            cfg,
            &["modelProviderOrder:\n  - anthropic\n  - openai\n  - ollama\n", "    providers:\n      - openai\n  - openai\n"],
            &["  - ollama\n  - path"],
        ),
        (|_, models, s| {
            remove_custom_provider(models, "gw").unwrap();
            s.custom_providers.clear();
        }, yml, &["providers:\n  anthropic:\n    modelOverrides:"], &["gw:"]),
        (
            |_, models, s| {
                s.overrides[0].fields = BTreeMap::from([field("contextWindow", FieldValue::Int(300_000)), field("maxTokens", FieldValue::Int(8_192))]);
                s.overrides.push(ModelOverride { selector: "openai/gpt-y".into(), fields: BTreeMap::from([field("reasoning", FieldValue::Bool(true))]) });
                for item in &s.overrides { set_override(models, item.clone()).unwrap(); }
            },
            yml,
            &["contextWindow: 300000\n", "maxTokens: 8192\n", "cost:", "  openai:\n    modelOverrides:\n      gpt-y:\n        reasoning: true\n"],
            &["Claude X (team)"],
        ),
        (
            |_, models, s| {
                s.custom_providers[0].base_url = "https://gw2.example.com/v1".into();
                s.custom_providers[0].models.push("m2".into());
                s.custom_providers.push(CustomProvider { id: "local".into(), base_url: "http://127.0.0.1:8080/v1".into(),
                    api_key: Some(ApiKeySetting::EnvVar("LOCAL_KEY".into())), models: vec!["qwen".into()], ..Default::default() });
                for item in &s.custom_providers { set_custom_provider(models, provider_input(item)).unwrap(); }
            },
            yml,
            &["baseUrl: https://gw2.example.com/v1\n", "apiKey: \"!op read op://dev/gw\"", "X-Team: core", "name: Model One\n      - id: m2\n", "  local:\n    baseUrl: http://127.0.0.1:8080/v1\n    apiKey: LOCAL_KEY\n"],
            &["auth:"],
        ),
    ];
    for (i, (edit, edited, present, absent)) in cases.into_iter().enumerate() {
        let (_dir, mut config, mut models, before) = load();
        let mut after = before;
        edit(&mut config, &mut models, &mut after);
        assert_eq!((config.is_edited(), models.text() != MODELS), edited, "case {i}");
        let text = format!("{}{}", config.text(), models.text());
        assert_eq!(text == format!("{CONFIG}{MODELS}"), edited == (false, false), "case {i}");
        present.iter().for_each(|p| assert!(text.contains(p), "case {i}: {p:?} in\n{text}"));
        absent.iter().for_each(|a| assert!(!text.contains(a), "case {i}: {a:?} in\n{text}"));
        assert!(config.text().starts_with(CONFIG.split_once("modelProviderOrder").unwrap().0));
        assert_eq!(read(&config, &models), after, "case {i}");
    }
}

#[test]
fn refused_values_name_their_location() {
    let (_dir, mut config, mut models, before) = load();
    set_model(&mut config, &catalog(), "anthropic/claude-z", false).unwrap();
    let rejected = set_model(&mut config, &catalog(), "anthropic/claude-x", false).unwrap_err();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].location, "Enabled models");
    assert!(rejected[0].message.contains("at least one model"));

    let mut bad = before.overrides[0].clone();
    bad.fields.insert("temperature".into(), FieldValue::Float(0.2));
    let rejected = set_override(&mut models, bad).unwrap_err();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].location, "Model overrides › anthropic/claude-x");

    let mut input = provider_input(&before.custom_providers[0]);
    input.auth = "apiKey".into();
    input.api_key_env = "sk-pasted-secret".into();
    let rejected = set_custom_provider(&mut models, input).unwrap_err();
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected[0].location, "Custom providers › gw");
    assert_eq!(models.text(), MODELS);
}

#[test]
fn custom_model_auth_transitions_preserve_model_metadata_and_refuse_missing_keys() {
    let (_dir, config, mut models, mut before) = load();
    for (auth, key) in [
        (AuthMode::None, None),
        (AuthMode::ApiKey, Some(ApiKeySetting::EnvVar("LOCAL_API_KEY".into()))),
        (AuthMode::OAuth, None),
    ] {
        let mut after = before.clone();
        after.custom_providers[0].auth = auth;
        after.custom_providers[0].api_key = key;
        set_custom_provider(&mut models, provider_input(&after.custom_providers[0])).unwrap();
        assert_eq!(read(&config, &models), after);
        assert!(models.text().contains("name: Model One"));
        assert!(!models.text().contains("!op"));
        before = after;
    }
    let mut missing = before.clone();
    missing.custom_providers[0].auth = AuthMode::ApiKey;
    let errors = set_custom_provider(&mut models, provider_input(&missing.custom_providers[0])).unwrap_err();
    assert!(errors[0].message.contains("environment variable"));
    assert_eq!(read(&config, &models), before);
}

#[test]
fn typed_edits_preserve_unselected_entries_and_detect_stale_targets() {
    let (_dir, mut config, mut models, before) = load();
    let available = catalog();
    assert_eq!(set_model(&mut config, &available, "missing/model", true).unwrap_err()[0].message, STALE);
    assert_eq!(set_provider(&mut config, &available, "absent", true).unwrap_err()[0].message, STALE);
    set_provider(&mut config, &available, "ollama", false).unwrap();
    assert!(!config.is_edited());
    assert_eq!(config.text(), CONFIG);
    let mut input = provider_input(&before.custom_providers[0]);
    assert_eq!(input.auth, "keep");
    input.id = "anthropic".into();
    assert_eq!(set_custom_provider(&mut models, input).unwrap_err()[0].message, STALE);
    assert!(!remove_custom_provider(&mut models, "anthropic").unwrap());
    assert!(!set_override(&mut models, before.overrides[0].clone()).unwrap());
    assert_eq!(models.text(), MODELS);
    assert!(set_override(&mut models, ModelOverride { selector: "anthropic/claude-x".into(), fields: BTreeMap::new() }).unwrap());
    assert!(models.text().contains("cost:\n          input: 1"));
    assert!(models.text().contains("!op read op://dev/gw"));
}

#[test]
fn disabling_a_bare_glob_match_preserves_other_patterns_and_unavailable_entries() {
    let (_dir, path) = omgui_fs::testing::temporary_path("config.yml");
    std::fs::write(&path, "enabledModels:\n  - claude-?\n  - local/*\n  - offline/other\n  - offline/other\n").unwrap();
    let mut config = OmpConfig::load(&path).unwrap();
    set_model(&mut config, &catalog(), "anthropic/claude-z", false).unwrap();
    assert_eq!(config.globals(ENABLED), ["local/*", "anthropic/claude-x", "offline/other"]);
    set_model(&mut config, &catalog(), "offline/other", false).unwrap();
    assert_eq!(config.globals(ENABLED), ["local/*", "anthropic/claude-x"]);
}

#[test]
fn globs_match_selectors_and_bare_ids() {
    for (pattern, matches) in [("anthropic/*", true), ("claude-?", true), ("claude-x", true), ("openai/*", false), ("anthropic/claude", false)] {
        assert_eq!(pattern_matches(pattern, "anthropic/claude-x", "claude-x"), matches, "{pattern}");
    }
}
