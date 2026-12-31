use super::*;

fn call() -> ReportedCall<'static> {
    let tokens = CallTokens { input: 10, output: 2, cache_read: 3, cache_write: 0 };
    ReportedCall { source: "agy", harness: None, id: "conversation:1".into(), provider: "google-antigravity", model: "gemini", ts: 1_700_000_000_000, tokens, session_id: None, parent: None }
}

fn lines(agent: &Path) -> Vec<Value> {
    std::fs::read_to_string(agent.join("tokenmunchers").join("external-usage.jsonl"))
        .unwrap_or_default().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn agent() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("tokenmunchers")).unwrap();
    dir
}

#[test]
fn a_missing_tokenmunchers_folder_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    append(dir.path(), &call()).unwrap();
    assert!(!dir.path().join("tokenmunchers").exists());
}

#[test]
fn a_call_without_tokens_writes_nothing() {
    let dir = agent();
    append(dir.path(), &ReportedCall { tokens: CallTokens::default(), ..call() }).unwrap();
    assert!(!dir.path().join("tokenmunchers").join("external-usage.jsonl").exists());
}

#[test]
fn a_file_claimed_between_open_and_write_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = omgui_fs::testing::fixture_dir(dir.path().join("tokenmunchers"));
    let live = plugin.join("external-usage.jsonl");
    let claimed = plugin.join("external-usage.draining");
    let mut renamed = false;
    append_with(dir.path(), &call(), || {
        if !renamed {
            renamed = true;
            std::fs::rename(&live, &claimed).unwrap();
        }
    })
    .unwrap();
    assert!(renamed);
    let line_count = |path: &Path| std::fs::read_to_string(path).unwrap().lines().count();
    assert_eq!(line_count(&live), 1, "the retry writes to the file now at the live path");
    assert_eq!(line_count(&claimed), 1, "the first write went to the claimed file and is still read");
}

#[test]
fn a_file_replaced_by_another_writer_still_receives_the_line() {
    let dir = agent();
    let plugin = dir.path().join("tokenmunchers");
    let live = plugin.join("external-usage.jsonl");
    let mut replaced = false;
    append_with(dir.path(), &call(), || {
        if !replaced {
            replaced = true;
            std::fs::rename(&live, plugin.join("external-usage.draining")).unwrap();
            std::fs::write(&live, "{\"id\":\"other\"}\n").unwrap();
        }
    })
    .unwrap();
    let ids: Vec<_> = lines(dir.path()).into_iter().map(|line| line["id"].clone()).collect();
    assert_eq!(ids, ["other", "conversation:1"]);
}

#[test]
fn lines_append_and_carry_the_optional_session() {
    let dir = agent();
    append(dir.path(), &call()).unwrap();
    let parent = UsageParent { session_id: "session".into(), session_file: Some(PathBuf::from("sessions/one.jsonl")) };
    append(dir.path(), &ReportedCall { session_id: Some("own"), parent: Some(&parent), ..call() }).unwrap();
    let lines = lines(dir.path());
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], json!({ "v": 1, "source": "agy", "id": "conversation:1", "provider": "google-antigravity", "model": "gemini", "ts": 1_700_000_000_000_i64, "input_tokens": 10, "output_tokens": 2, "cache_read_tokens": 3 }));
    assert_eq!(lines[1]["session_id"], "session");
    assert_eq!(lines[1]["session_file"], "sessions/one.jsonl");
}

#[test]
fn a_harness_call_is_namespaced_and_carries_only_metadata() {
    let dir = agent();
    let reporter = UsageReporter::at(dir.path().to_owned(), "codex", None);
    reporter.record("thread", "thread:turn:15", "openai", "gpt", CallTokens { input: 1, output: 2, cache_read: 3, cache_write: 4 });
    let mut lines = lines(dir.path());
    let ts = lines[0].as_object_mut().unwrap().remove("ts").unwrap();
    assert!(ts.as_i64().unwrap() > 0);
    assert_eq!(lines, [json!({
        "v": 1, "source": "omgui", "harness": "codex", "id": "codex:thread:turn:15", "session_id": "codex:thread", "provider": "openai", "model": "gpt",
        "input_tokens": 1, "output_tokens": 2, "cache_read_tokens": 3, "cache_write_tokens": 4,
    })]);
}

#[test]
fn reporting_needs_both_the_opt_in_and_an_installed_plugin() {
    let installed = agent();
    let missing = tempfile::tempdir().unwrap();
    let on = SessionConfig { report_usage: true, ..Default::default() };
    assert!(UsageReporter::detected(&SessionConfig::default(), "codex", installed.path().to_owned()).is_none());
    assert!(UsageReporter::detected(&on, "codex", missing.path().to_owned()).is_none());
    assert!(UsageReporter::detected(&on, "codex", installed.path().to_owned()).is_some());
}

#[test]
fn an_id_too_long_for_the_plugin_is_shortened_instead_of_dropped() {
    let dir = agent();
    UsageReporter::at(dir.path().to_owned(), "codex", None).record("s", &"x".repeat(200), "openai", "gpt", CallTokens { input: 1, ..Default::default() });
    assert_eq!(lines(dir.path())[0]["id"].as_str().unwrap().len(), 128);
}

#[test]
fn only_a_munch_capability_route_counts_as_proxied() {
    assert!(routed_through_munch("http://127.0.0.1:8787/_tm/0a1b/anthropic"));
    assert!(!routed_through_munch("http://127.0.0.1:8080/v1"));
}
