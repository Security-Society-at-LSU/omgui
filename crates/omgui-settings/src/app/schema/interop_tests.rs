use super::*;

#[test]
fn interop_controls_injection_and_targeting_independently() {
    let defaults = Config::default().interop;
    assert!(defaults.inject("omp") && defaults.target("omp"));
    assert!(!defaults.inject("antigravity") && !defaults.target("antigravity"), "Antigravity is opt-in");
    let config: Config = toml::from_str("[interop.harness.omp]\ninject = false\n[interop.harness.antigravity]\ntarget = true").unwrap();
    assert!(!config.interop.inject("omp") && config.interop.target("omp"));
    assert!(!config.interop.inject("antigravity") && config.interop.target("antigravity"), "an opt-in field stays off unless set");
    let disabled = InteropSettings { enabled: false, ..config.interop.clone() };
    assert!(!disabled.inject("codex") && !disabled.target("antigravity") && disabled.allows("antigravity", false));
}

#[test]
fn interop_choices_store_only_departures_from_each_harness_default() {
    let mut interop = InteropSettings::default();
    interop.allow("antigravity", false, true);
    interop.allow("omp", true, false);
    assert!(interop.target("antigravity") && !interop.inject("omp"));
    let saved = toml::to_string(&Config { interop: interop.clone(), ..Config::default() }).unwrap();
    let reloaded: Config = toml::from_str(&saved).unwrap();
    assert_eq!(reloaded.interop, interop, "{saved}");
    interop.allow("antigravity", false, false);
    interop.allow("omp", true, true);
    assert!(interop.is_default(), "returning to the defaults leaves no overrides: {interop:?}");
}

#[test]
fn claude_and_codex_can_inject_but_require_separate_target_and_caller_opt_ins() {
    let mut config = Config::default();
    for harness in ["claude-code", "codex"] {
        let policy = &mut config.interop;
        assert!(policy.inject(harness));
        assert!(!policy.target(harness));
        assert!(!policy.follows_caller_mode(harness));
        policy.follow_caller_mode(harness, true);
        assert!(!policy.target(harness));
        policy.allow(harness, false, true);
    }
    let saved = toml::to_string(&config).unwrap();
    let mut reloaded: Config = toml::from_str(&saved).unwrap();
    for harness in ["claude-code", "codex"] {
        assert!(reloaded.interop.target(harness) && reloaded.interop.follows_caller_mode(harness));
        reloaded.interop.follow_caller_mode(harness, false);
        reloaded.interop.allow(harness, false, false);
    }
    assert!(reloaded.interop.is_default());
}

#[test]
fn unverified_opt_in_defaults_off_round_trips_and_omits_false() {
    let defaults = Config::default().interop;
    assert!(!defaults.allow_unverified_levels("codex"));
    assert!(!defaults.allow_unverified_levels("antigravity"));
    let saved = toml::to_string(&Config::default()).unwrap();
    assert!(!saved.contains("allow_unverified_levels"), "{saved}");
    let config: Config = toml::from_str("[interop.harness.codex]\nallow_unverified_levels = true\n").unwrap();
    assert!(config.interop.allow_unverified_levels("codex"));
    assert!(!config.interop.allow_unverified_levels("antigravity"));
    let round_trip: Config = toml::from_str(&toml::to_string(&config).unwrap()).unwrap();
    assert!(round_trip.interop.allow_unverified_levels("codex"));
    let mut mutated = config.interop.clone();
    mutated.allow_unverified("codex", false);
    assert!(mutated.is_default(), "disabling removes the override");
    let disabled = InteropSettings { enabled: false, ..config.interop.clone() };
    assert!(disabled.allow_unverified_levels("codex"), "the setting is readable independently of the master switch");
}

#[test]
fn opencode_and_acp_are_opt_in_by_default() {
    let defaults = Config::default().interop;
    for harness in ["opencode", "acp", "antigravity"] {
        assert!(!defaults.inject(harness), "{harness} injection");
        assert!(!defaults.target(harness), "{harness} target");
    }
}
