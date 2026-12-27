use super::*;
use serde_json::json;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agy-1.5.25-cache.db");
const FIXTURE_161: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agy-1.6.1-cache.db");
const FIXTURE_164: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agy-1.6.4-cache.db");
const FAILED_STEP: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agy-1.6.4-failed-step.db");
const CONVERSATION: &str = "54f831b2-c638-4fd8-9257-fcbd71252257";

#[test]
fn varints_are_little_endian_and_bounded() {
    let mut bytes = &[0xac, 0x02][..];
    assert_eq!(varint(&mut bytes), Ok(300));
    assert!(bytes.is_empty());
    assert_eq!(varint(&mut &[0x80][..]), Err(()));
    assert_eq!(varint(&mut &[0xff; 10][..]), Err(()));
    let overflow = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02, 0x80, 0x00, 0x01];
    assert_eq!(varint(&mut &overflow[..10]), Err(()));
    let mut bytes = &overflow[..];
    assert_eq!(varint(&mut bytes), Err(()));
    assert_eq!(bytes, &[0x80, 0x00, 0x01]);
    assert_eq!(varint(&mut bytes), Ok(0));
    assert_eq!(bytes, &[0x01]);
    assert_eq!(varint(&mut &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01][..]), Ok(u64::MAX));
}

#[test]
fn only_varint_and_length_delimited_fields_are_understood() {
    let mut bytes = &[0x08, 0x01, 0x12, 0x01, 0x00][..];
    assert!(matches!(field(&mut bytes), Ok((1, Value::Varint(1)))));
    assert!(matches!(field(&mut bytes), Ok((2, Value::Bytes([0])))));
    assert!(bytes.is_empty());
    assert!(field(&mut &[0x0d, 0, 0, 0, 0][..]).is_err());
    assert!(field(&mut &[0x09, 0, 0, 0, 0, 0, 0, 0, 0][..]).is_err());
    assert!(field(&mut &[0x0b][..]).is_err());
    assert!(field(&mut &[0x00][..]).is_err());
}

#[test]
fn an_oversized_length_is_rejected_not_allocated() {
    assert!(field(&mut &[0x4a, 0x7f, 0x08, 0x01][..]).is_err());
    assert!(field(&mut &[0x4a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01][..]).is_err());
}

#[test]
fn a_truncated_usage_message_is_rejected() {
    assert_eq!(parse_usage(&[0x4a, 0x02, 0x08]), Err(()));
    assert_eq!(parse_usage(&[0x48, 0x01]), Err(()));
    assert_eq!(parse_usage(&[0x4a, 0x02, 0x10, 0x01, 0x80]), Err(()));
    assert_eq!(parse_usage(&[0x4a, 0x03, 0x10, 0x01, 0x80]), Err(()));
}

#[test]
fn a_known_counter_with_the_wrong_wire_type_is_unreadable() {
    assert_eq!(parse_usage(&[0x4a, 0x03, 0x12, 0x01, 0x00]), Err(()));
    assert_eq!(parse_usage(&[0x4a, 0x03, 0x3a, 0x01, 0x00]), Ok(Some(Tokens::default())));
}

#[test]
fn steps_without_field_nine_are_not_model_calls() {
    assert_eq!(parse_usage(&[0x18, 0x04]), Ok(None));
    assert_eq!(parse_usage(&[0x4a, 0x00]), Ok(Some(Tokens::default())));
}

#[test]
fn the_fixture_reports_exactly_its_two_model_calls() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(format!("{CONVERSATION}.db"));
    std::fs::copy(FIXTURE, &db).unwrap();
    let found = steps(&db, -1).unwrap();
    let connection = rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let present: i64 = connection.query_row("SELECT count(metadata) FROM steps", [], |row| row.get(0)).unwrap();
    assert_eq!(usize::try_from(present).unwrap(), found.len());
    let read: Vec<_> = found.iter().map(|step| (step.idx, step.status, step.usage.unwrap())).collect();
    assert_eq!(
        read,
        [
            (0, 3, None),
            (1, 3, Some(Tokens { input: 10653, output: 58, cache_read: 0, thinking: 56 })),
            (2, 3, None),
            (3, 3, Some(Tokens { input: 2977, output: 28, cache_read: 8604, thinking: 26 })),
        ]
    );
    assert_eq!(steps(&db, 1).unwrap().iter().map(|step| step.idx).collect::<Vec<_>>(), [2, 3]);
}

pub(crate) fn recorder(dir: &Path, parent: Option<UsageParent>, version: &str) -> Recorder {
    let conversations = omgui_fs::testing::fixture_tree(dir.join("conversations"));
    std::fs::create_dir_all(dir.join("agent").join("tokenmunchers")).unwrap();
    let mut recorder = Recorder::at(conversations, dir.join("usage-cursor.json"), Some(dir.join("agent")), parent);
    recorder.set_version(Some(version));
    recorder
}

pub(crate) fn create_steps(dir: &Path, id: &str, rows: &str) -> PathBuf {
    let db = dir.join("conversations").join(format!("{id}.db"));
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB)", []).unwrap();
    connection.execute(&format!("INSERT INTO steps VALUES {rows}"), []).unwrap();
    db
}

fn reported(dir: &Path, parent: Option<UsageParent>) -> Recorder {
    let recorder = recorder(dir, parent, "1.5.25");
    std::fs::copy(FIXTURE, recorder.conversations.join(format!("{CONVERSATION}.db"))).unwrap();
    recorder
}

fn usage_fixture() -> (tempfile::TempDir, Recorder) {
    let dir = tempfile::tempdir().unwrap();
    let recorder = reported(dir.path(), None);
    (dir, recorder)
}

fn report(recorder: &mut Recorder, model: Option<&str>) -> Vec<serde_json::Value> {
    recorder.turn_end(Some(CONVERSATION), model);
    recorder.flush();
    lines(recorder.agent_dir.as_ref().unwrap())
}

pub(crate) fn lines(agent: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(agent.join("tokenmunchers").join("external-usage.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_delegated_session_reads_its_private_app_data() {
    let private = PathBuf::from("private");
    let parent = UsageParent { session_id: "omp-session".into(), session_file: None };
    let config = SessionConfig {
        delegated_access: Some(omgui_base_api::delegation::AccessLevel::Ask),
        private_dir: Some(private.clone()),
        usage_parent: Some(parent.clone()),
        ..SessionConfig::default()
    };
    let recorder = Recorder::for_config(&config).unwrap();
    assert_eq!(recorder.conversations, private.join("gemini").join("omgui-delegated").join("conversations"));
    assert_eq!(recorder.cursor, private.join("usage-cursor.json"));
    assert_eq!(recorder.parent, Some(parent));
}

#[test]
fn a_turn_reports_each_new_model_call_once() {
    let (_dir, mut recorder) = usage_fixture();
    let written = report(&mut recorder, Some("gemini-3.1-pro"));
    assert_calls(&written, &[(1, 10653, 58, 0), (3, 2977, 28, 8604)]);
    assert_eq!(written[0]["v"], 1);
    assert_eq!(written[0]["source"], "agy");
    assert_eq!(written[0]["provider"], "google-antigravity");
    assert_eq!(written[0]["model"], "gemini-3.1-pro");
    assert!(written[0]["ts"].as_i64().is_some_and(|ts| ts > 1_500_000_000_000), "{written:?}");
    assert!(written.iter().all(|line| line.get("session_id").is_none() && line.get("session_file").is_none()), "a non-delegated session has no parent");

    assert_eq!(report(&mut recorder, Some("gemini-3.1-pro")).len(), 2, "a second turn must not report the same steps again");
}

#[test]
fn a_restarted_app_does_not_report_earlier_calls_again() {
    let (dir, mut first) = usage_fixture();
    assert_eq!(report(&mut first, Some("gemini-3.1-pro")).len(), 2);
    let cursor: HashMap<String, i64> = serde_json::from_slice(&std::fs::read(dir.path().join("usage-cursor.json")).unwrap()).unwrap();
    assert_eq!(cursor.get(CONVERSATION).copied(), Some(3));
    drop(first);

    let mut restarted = reported(dir.path(), None);
    assert_eq!(report(&mut restarted, Some("gemini-3.1-pro")).len(), 2, "the persisted cursor keeps earlier calls from being reported again");
}

#[test]
fn an_unfinished_row_is_reported_once_it_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = recorder(dir.path(), None, "1.5.25");
    let db = create_steps(dir.path(), CONVERSATION, "(1, 3, x'4a080805100718034801'), (2, 1, x'4a080805100718034801')");
    assert_eq!(report(&mut recorder, None).len(), 1, "an unfinished step must not be reported");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute("UPDATE steps SET status = 3 WHERE idx = 2", []).unwrap();
    drop(connection);
    let written = report(&mut recorder, None);
    assert_eq!(written.iter().map(|line| line["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), [format!("{CONVERSATION}:1"), format!("{CONVERSATION}:2")]);
}

#[test]
fn calls_after_a_failed_step_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = recorder(dir.path(), None, "1.5.25");
    let db = recorder.conversations.join(format!("{CONVERSATION}.db"));
    std::fs::copy(FAILED_STEP, &db).unwrap();
    assert_eq!(steps(&db, -1).unwrap().iter().map(|step| step.status).collect::<Vec<_>>(), [3, 3, 7, 7, 3, 3, 3, 3]);
    let calls = [(1, 9572, 1417, 0), (4, 3569, 288, 7515), (7, 2111, 445, 9304)];
    assert_calls(&report(&mut recorder, None), &calls);
    assert_calls(&report(&mut recorder, None), &calls);
}

#[test]
fn failed_and_cancelled_calls_report_their_tokens_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = recorder(dir.path(), None, "1.5.25");
    create_steps(dir.path(), CONVERSATION,
        "(1, 7, x'4a080805100718034801'), (2, 6, x'4a080805100718034801'), (3, 8, x'4a080805100718034801'), (4, 3, x'4a080805100718034801')");
    let calls = [(1, 7, 3, 0), (2, 7, 3, 0)];
    assert_calls(&report(&mut recorder, None), &calls);
    assert_calls(&report(&mut recorder, None), &calls);
}

#[test]
fn a_delegated_session_attributes_its_usage_to_the_parent() {
    let dir = tempfile::tempdir().unwrap();
    let parent = UsageParent { session_id: "omp-session".into(), session_file: Some(PathBuf::from("sessions/omp.jsonl")) };
    let mut recorder = reported(dir.path(), Some(parent));
    let written = report(&mut recorder, None);
    assert_eq!(written.len(), 2);
    assert_eq!(written[0]["model"], "antigravity");
    assert_eq!(written[0]["session_id"], "omp-session");
    assert_eq!(written[0]["session_file"], "sessions/omp.jsonl");
}

#[test]
fn an_unverified_version_reports_nothing() {
    let (_dir, mut recorder) = usage_fixture();
    for version in [None, Some("1.6.0"), Some("1.6.0-rc.1"), Some("1.6.0+build.7"), Some("agy_acp_server_1.6.1+build"), Some("2.0.0"),
                    Some("1.5.24"), Some("1.5.25-beta"), Some("1.5.25+build."), Some("1.5.025"), Some("unknown1.5.25"),
                    Some("not a version"), Some("")] {
        recorder.set_version(version);
        assert!(report(&mut recorder, None).is_empty(), "{version:?} must report nothing");
    }
}

#[test]
fn every_verified_patch_reads_the_fixture_identically() {
    for version in ["1.5.25", "1.5.26", "1.5.30", "1.5.99"] {
        let (_dir, mut recorder) = usage_fixture();
        recorder.set_version(Some(version));
        let calls = report(&mut recorder, Some("gemini-3.1-pro"));
        assert_calls(&calls, &[(1, 10653, 58, 0), (3, 2977, 28, 8604)]);
    }
}

fn assert_calls(written: &[serde_json::Value], expected: &[(usize, u64, u64, u64)]) {
    assert_eq!(written.len(), expected.len());
    for (line, &(idx, input, output, cache_read)) in written.iter().zip(expected) {
        assert_eq!(line["id"], format!("{CONVERSATION}:{idx}"));
        assert_eq!(line["input_tokens"], input);
        assert_eq!(line["output_tokens"], output);
        assert_eq!(line["cache_read_tokens"], cache_read);
    }
}

fn candidate_161(version: &'static str) -> omgui_harness_runtime::qualification::CandidateGuard {
    use omgui_harness_runtime::qualification;
    qualification::install_candidate(qualification::Profile {
        harness: "antigravity", agent: None, os: qualification::Os::current(),
        versions: qualification::Versions::Exact(version.into()),
        target: qualification::ALL, caller: true, auto_approval: true, usage: true, evidence: "#893 (test)",
    })
}

const CALLS_161: &[(usize, u64, u64, u64)] = &[
    (1, 11620, 629, 0),
    (3, 2998, 331, 9283),
    (6, 2460, 106, 10232),
    (8, 2186, 100, 10643),
    (10, 2172, 58, 10780),
    (12, 2156, 88, 10903),
    (14, 2173, 512, 11010),
];
const CALLS_164: &[(usize, u64, u64, u64)] = &[(1, 11756, 1040, 0), (8, 3573, 76, 9402), (10, 2184, 379, 10926)];

#[test]
fn the_1_6_fixtures_report_their_model_calls_under_a_candidate_profile() {
    let dir = tempfile::tempdir().unwrap();
    let run = |version: &str| recorder(dir.path(), None, version);
    let mut unqualified = run("1.6.2");
    std::fs::copy(FIXTURE_161, unqualified.conversations.join(format!("{CONVERSATION}.db"))).unwrap();
    assert!(report(&mut unqualified, Some("gemini-helium-high")).is_empty(), "an unqualified version reports nothing");
    drop(unqualified);

    for (version, fixture, expected) in [("1.6.1", FIXTURE_161, CALLS_161), ("1.6.4", FIXTURE_164, CALLS_164)] {
        let dir = tempfile::tempdir().unwrap();
        let _guard = candidate_161(version);
        let mut qualified = recorder(dir.path(), None, version);
        std::fs::copy(fixture, qualified.conversations.join(format!("{CONVERSATION}.db"))).unwrap();
        let written = report(&mut qualified, Some("gemini-helium-high"));
        assert_calls(&written, expected);
        assert_eq!(report(&mut qualified, Some("gemini-helium-high")).len(), expected.len(), "{version}: a second turn must not report the same steps again");
    }
}

#[test]
fn live_usage_parses_the_1_6_1_response_shape() {
    let fixture = r#"{"conversation_id":"","status":"SUCCESS","response":"Gemini Models\tWeekly Limit Remaining\t55%\t2026-12-22T13:56:07Z\nGemini Models\tFive Hour Limit Remaining\t100%\t2026-12-19T09:13:46Z\n","duration_seconds":0,"num_turns":0,"usage":{"input_tokens":0,"output_tokens":0,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":0},"command":{"name":"usage","data":{"description":"Within each group, models share a weekly limit and a 5-hour limit.","groups":[{"name":"Gemini Models","description":"Models within this group: Gemini Helium, Gemini Hydrogen","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","description":"...","window":"weekly","remaining_fraction":0.5468730330467224,"reset_time":"2026-12-22T13:56:07Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","description":"...","window":"5h","remaining_fraction":1,"reset_time":"2026-12-19T09:13:46Z"}]}]}}}"#;
    assert_gemini(fixture, [(0.5468730330467224, 1_797_947_767_000), (1.0, 1_797_671_626_000)]);
}

fn assert_gemini(fixture: &str, expected: [(f64, i64); 2]) {
    let parsed = parse_live(fixture).unwrap();
    assert_eq!(parsed.len(), 2);
    for ((limit, window), (remaining, resets_at)) in parsed.iter().zip(["7d", "5h"]).zip(expected) {
        assert_eq!(limit.label, format!("Gemini Models: {window}"));
        assert_eq!(limit.window, window);
        let fraction = (1.0 - remaining) as f32;
        if fraction == 0.0 {
            assert_eq!(limit.fraction, fraction);
        } else {
            assert!((limit.fraction - fraction).abs() < 1e-6);
        }
        assert_eq!(limit.resets_at, Some(resets_at));
    }
}

#[test]
fn a_database_that_isnt_agy_format_reports_nothing() {
    let (dir, mut recorder) = usage_fixture();
    let db = omgui_fs::testing::fixture_file(recorder.conversations.join(format!("{CONVERSATION}.db")), "not a database");
    assert!(report(&mut recorder, None).is_empty());

    std::fs::remove_file(&db).unwrap();
    create_steps(dir.path(), CONVERSATION, "(0, 3, x'4a01'), (1, 3, NULL)");
    assert!(report(&mut recorder, None).is_empty());

    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute("UPDATE steps SET metadata = x'4a021005' WHERE idx = 0", []).unwrap();
    connection.execute("INSERT INTO steps VALUES (2, 3, x'4a01'), (3, 3, x'4a021006')", []).unwrap();
    assert_eq!(report(&mut recorder, None).len(), 1, "a malformed step blocks later calls");
    connection.execute("UPDATE steps SET metadata = NULL WHERE idx = 2", []).unwrap();
    let written = report(&mut recorder, None);
    assert_eq!(written.iter().map(|call| call["input_tokens"].as_u64().unwrap()).collect::<Vec<_>>(), [5, 6]);
}

#[test]
fn a_missing_tokenmunchers_folder_writes_nothing() {
    let (dir, mut recorder) = usage_fixture();
    std::fs::remove_dir(dir.path().join("agent").join("tokenmunchers")).unwrap();
    assert!(report(&mut recorder, None).is_empty());
    assert!(!dir.path().join("agent").join("tokenmunchers").exists());
    assert!(recorder.worker.get().is_none(), "no worker is started when there is nowhere to report to");
}

#[test]
fn a_missing_conversation_database_is_skipped() {
    let (dir, mut recorder) = usage_fixture();
    std::fs::remove_file(dir.path().join("conversations").join(format!("{CONVERSATION}.db"))).unwrap();
    assert!(report(&mut recorder, None).is_empty());
    recorder.turn_end(None, None);
    recorder.flush();
    assert!(lines(&dir.path().join("agent")).is_empty());
}

fn live_payload(groups: serde_json::Value) -> String {
    json!({"status": "SUCCESS", "command": {"name": "usage", "data": {"groups": groups}}}).to_string()
}

#[test]
fn live_usage_parses_supplied_fixture_and_clamping() {
    let fixture = r#"{"status":"SUCCESS","response":"tsv text","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","description":"Models within this group: Gemini 4 Hydrogen","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","description":"...","window":"weekly","remaining_fraction":0.7143301367759705,"reset_time":"2026-12-15T13:56:07Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","description":"...","window":"5h","remaining_fraction":0.9484438896179199,"reset_time":"2026-12-11T05:45:25Z"}]}]}}}"#;

    assert_gemini(fixture, [(0.7143301367759705, 1_797_342_967_000), (0.9484438896179199, 1_796_967_925_000)]);

    let clamped = live_payload(json!([
        {
            "buckets": [
                {"window": "5h", "remaining_fraction": -0.25, "reset_time": "not-rfc3339"},
                {"window": "weekly", "remaining_fraction": 1.5}
            ]
        },
        {
            "name": "alice@example.org",
            "buckets": [
                {"window": "5h", "remaining_fraction": 0.0, "reset_time": "2026-01-02T05:04:05+02:00"}
            ]
        }
    ]));
    assert_eq!(
        parse_live(&clamped).unwrap(),
        vec![
            QuotaLimit { label: "5h".into(), window: "5h", fraction: 1.0, resets_at: None },
            QuotaLimit { label: "7d".into(), window: "7d", fraction: 0.0, resets_at: None },
            QuotaLimit { label: "5h".into(), window: "5h", fraction: 1.0, resets_at: Some(1_767_323_045_000) },
        ]
    );
}

#[test]
fn live_usage_rejects_malformed_and_unknown_inputs() {
    let malformed = [
        "",
        "   ",
        "not json",
        "null",
        "[]",
        "{}",
        r#"{"reports":[{"provider":"anthropic","limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0.5}}]}]}"#,
        r#"{"groups":[{"buckets":[{"window":"5h","remaining_fraction":0.5}]}]}"#,
        r#"{"status":"ERROR","command":{"name":"usage","data":{"groups":[{"buckets":[{"window":"5h","remaining_fraction":0.5}]}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"plugin","data":{"groups":[{"buckets":[{"window":"5h","remaining_fraction":0.5}]}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":"bad"}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":"bad"}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"window":"monthly","remaining_fraction":0.5},{"window":"1d","remaining_fraction":0.2}]}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"window":"5h","remainingFraction":0.5,"resetTime":"2026-12-11T05:45:25Z"}]}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"window":"5h"},{"window":"5h","remaining_fraction":"0.5"},{"window":"5h","remaining_fraction":null},{"window":"weekly","remaining_fraction":true}]}]}}}"#,
    ];
    for input in malformed {
        assert!(parse_live(input).is_none_or(|limits| limits.is_empty()), "expected no limits for {input}");
    }
}

#[tokio::test]
async fn live_usage_async_reader_runs_agy_usage_json_with_bounded_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let payload = live_payload(json!([{
        "name": "Gemini Models",
        "buckets": [{"window": "5h", "remaining_fraction": 0.4, "reset_time": "2026-01-02T03:04:05Z"}]
    }]));
    let program = |name: &str, script: &str| omgui_backend::account_support::fake_program(dir.path(), name, script);
    let ok_agy = program(
        "agy-ok",
        &format!(
            "[ \"$AGY_CLI_DISABLE_AUTO_UPDATE\" = true ] || exit 5\n\
             [ \"$1\" = usage ] && [ \"$2\" = --json ] && [ \"$#\" -eq 2 ] || exit 6\n\
             printf '%s\\n' '{payload}'"
        ),
    );
    let parsed = fetch_live(&ok_agy).await.unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].window, "5h");
    assert!((parsed[0].fraction - 0.6).abs() < 1e-6);
    assert_eq!(parsed[0].resets_at, Some(1_767_323_045_000));

    for payload in ["not-json", r#"{"command":{"data":{"groups":[{"buckets":"invalid"}]}}}"#] {
        let malformed = program("agy-bad-json", &format!("printf '%s\\n' '{payload}'"));
        assert!(matches!(fetch_live(&malformed).await, Err(LiveUsageError::Read(_))));
    }
    let empty = program("agy-empty", r#"printf '%s\n' '{"command":{"data":{"groups":[]}}}'"#);
    assert!(fetch_live(&empty).await.unwrap().is_empty());

    let failing = program("agy-fail", "echo private-account >&2; exit 2");
    let error = fetch_live(&failing).await.unwrap_err();
    assert!(matches!(error, LiveUsageError::Read(_)));
    assert!(!error.to_string().contains("private-account"));

    let slow = program("agy-slow", "sleep 2");
    assert!(matches!(fetch_live_with_timeout(&slow, Duration::from_millis(50)).await, Err(LiveUsageError::Timeout)));
}

fn unfinished(dir: &Path) -> PathBuf {
    let db = dir.join("conversations").join(format!("{CONVERSATION}.db"));
    std::fs::remove_file(&db).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB)").unwrap();
    connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (1, 3, x'4a080805100718034801')", []).unwrap();
    connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (2, 1, x'4a080805100718034801')", []).unwrap();
    db
}

fn finish(db: &Path) {
    rusqlite::Connection::open(db).unwrap().execute("UPDATE steps SET status = 3 WHERE idx = 2", []).unwrap();
}

fn wait_for_lines(dir: &Path, count: usize) -> Vec<serde_json::Value> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let written = lines(&dir.join("agent"));
        if written.len() >= count || std::time::Instant::now() > deadline {
            return written;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_step_that_finishes_after_the_turn_ends_is_reported_by_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    recorder.manual_retries = true;
    let db = unfinished(dir.path());
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    let agent = dir.path().join("agent");
    let first = lines(&agent);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["id"], format!("{CONVERSATION}:1"));

    // Drive retries on either side of the SQLite commit, not on a wall-clock deadline.
    let retry = || {
        recorder.worker.get().unwrap().as_ref().unwrap().send(Job::Retry).unwrap();
        recorder.flush();
        lines(&agent)
    };
    assert_eq!(retry(), first, "the unfinished step must stay pending");
    finish(&db);
    let written = retry();
    assert_eq!(written.iter().map(|line| line["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), [format!("{CONVERSATION}:1"), format!("{CONVERSATION}:2")]);
    assert_eq!(retry(), written, "a retry never reports a step twice");
}

#[test]
fn closing_the_session_reports_steps_that_finished_after_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    let db = unfinished(dir.path());
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    assert_eq!(lines(&dir.path().join("agent")).len(), 1);
    finish(&db);
    drop(recorder);
    assert_eq!(wait_for_lines(dir.path(), 2).len(), 2);
}

fn timestamp_metadata(seconds: u64) -> Vec<u8> {
    let mut seconds_varint = Vec::new();
    let mut value = seconds;
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            seconds_varint.push(byte);
            break;
        }
        seconds_varint.push(byte | 0x80);
    }
    let mut timestamp = vec![0x08];
    timestamp.extend(seconds_varint);
    timestamp.extend([0x10, 0x80, 0x84, 0xaf, 0x5f]);
    let mut metadata = vec![0x42, timestamp.len() as u8];
    metadata.extend(timestamp);
    metadata.extend([0x4a, 0x08, 0x08, 0x05, 0x10, 0x07, 0x18, 0x03, 0x48, 0x01]);
    metadata
}

#[test]
fn a_step_reports_its_own_completion_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    let db = dir.path().join("conversations").join(format!("{CONVERSATION}.db"));
    std::fs::remove_file(&db).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB)").unwrap();
    connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (1, 3, ?1)", [timestamp_metadata(1_797_866_492)]).unwrap();
    drop(connection);
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    let written = lines(&dir.path().join("agent"));
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["ts"], 1_797_866_492_200_i64);
    assert_eq!(written[0]["input_tokens"], 7);
}

fn delegated_run(root: &Path, id: &str) -> PathBuf {
    let private = root.join("delegated-harness").join(id);
    let conversations = private.join("gemini").join(super::super::SETTINGS_FOLDER).join("conversations");
    std::fs::create_dir_all(&conversations).unwrap();
    let db = rusqlite::Connection::open(conversations.join(format!("{CONVERSATION}.db"))).unwrap();
    db.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB);
        INSERT INTO steps VALUES (1, 3, x'4a080805100718034801'), (3, 3, x'4a080805100718034801');").unwrap();
    private
}

#[test]
fn startup_reports_unreported_delegated_steps_once() {
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent");
    std::fs::create_dir_all(agent.join("tokenmunchers")).unwrap();
    let private = delegated_run(dir.path(), "omgui-child");
    let parent = UsageParent { session_id: "omp-parent".into(), session_file: Some(PathBuf::from("sessions/parent.jsonl")) };
    let conversations = private.join("gemini").join(super::super::SETTINGS_FOLDER).join("conversations");
    let mut recorder = Recorder::at(conversations, private.join(CURSOR_FILE), Some(agent.clone()), Some(parent))
        .with_pending(private.join(PENDING_FILE));
    recorder.set_version(Some("1.6.0"));
    recorder.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
    recorder.flush();
    drop(recorder);
    assert!(lines(&dir.path().join("agent")).is_empty(), "an unverified version reports nothing at turn end");

    let root = dir.path().join("delegated-harness");
    sweep_delegated_into(&root, &agent);
    assert!(lines(&dir.path().join("agent")).is_empty(), "a sweep keeps an unverified run pending");

    let mut pending: Pending = serde_json::from_slice(&std::fs::read(private.join(PENDING_FILE)).unwrap()).unwrap();
    assert_eq!(pending.version.as_deref(), Some("1.6.0"));
    pending.version = Some("1.5.25".into());
    std::fs::write(private.join(PENDING_FILE), serde_json::to_vec(&pending).unwrap()).unwrap();
    sweep_delegated_into(&root, &agent);
    let written = lines(&dir.path().join("agent"));
    assert_eq!(written.len(), 2);
    assert_eq!(written[0]["model"], "gemini-3.1-pro");
    assert_eq!(written[0]["session_id"], "omp-parent");
    sweep_delegated_into(&root, &agent);
    assert_eq!(lines(&dir.path().join("agent")).len(), 2, "a second sweep reports nothing again");
}

#[test]
fn startup_recovers_a_delegation_that_never_ended_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent");
    std::fs::create_dir_all(agent.join("tokenmunchers")).unwrap();
    let private = delegated_run(dir.path(), "omgui-child");
    let conversations = private.join("gemini").join(super::super::SETTINGS_FOLDER).join("conversations");
    let mut recorder = Recorder::at(conversations, private.join(CURSOR_FILE), None, None)
        .with_pending(private.join(PENDING_FILE));
    recorder.set_version(Some("1.5.25"));
    drop(recorder);

    let root = dir.path().join("delegated-harness");
    sweep_delegated_into(&root, &agent);
    sweep_delegated_into(&root, &agent);
    assert_eq!(lines(&dir.path().join("agent")).len(), 2);
}

#[test]
fn startup_recovers_a_legacy_conversation_with_a_verified_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent");
    std::fs::create_dir_all(agent.join("tokenmunchers")).unwrap();
    let private = delegated_run(dir.path(), "omgui-child");
    let root = dir.path().join("delegated-harness");
    sweep_delegated_into(&root, &agent);
    assert!(lines(&dir.path().join("agent")).is_empty());

    std::fs::write(private.join(CURSOR_FILE), format!(r#"{{"{CONVERSATION}":1}}"#)).unwrap();
    sweep_delegated_into(&root, &agent);
    sweep_delegated_into(&root, &agent);
    let written = lines(&dir.path().join("agent"));
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["id"], format!("{CONVERSATION}:3"));
}

fn swept_ids(steps: &str, cursor: i64, idle: Duration) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent");
    std::fs::create_dir_all(agent.join("tokenmunchers")).unwrap();
    let private = delegated_run(dir.path(), "omgui-child");
    let conversations = private.join("gemini").join(super::super::SETTINGS_FOLDER).join("conversations");
    let path = conversations.join(format!("{CONVERSATION}.db"));
    rusqlite::Connection::open(&path).unwrap()
        .execute_batch(&format!("DELETE FROM steps; INSERT INTO steps VALUES {steps};")).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() - idle).unwrap();
    std::fs::write(private.join(PENDING_FILE), r#"{"version":"1.5.25"}"#).unwrap();
    std::fs::write(private.join(CURSOR_FILE), format!(r#"{{"{CONVERSATION}":{cursor}}}"#)).unwrap();
    let root = dir.path().join("delegated-harness");
    sweep_delegated_into(&root, &agent);
    sweep_delegated_into(&root, &agent);
    lines(&agent).iter().map(|line| line["id"].as_str().unwrap().rsplit_once(':').unwrap().1.to_owned()).collect()
}

#[test]
fn startup_recovers_a_run_that_stopped_at_a_failed_step_without_repeating_calls() {
    let call = "x'4a080805100718034801'";
    assert_eq!(swept_ids(&format!("(1, 3, {call}), (2, 7, NULL), (3, 3, {call}), (4, 6, {call}), (5, 3, {call})"), 1, Duration::ZERO), ["3", "4", "5"]);
}

#[test]
fn a_sweep_passes_an_unknown_status_only_when_it_ended_and_the_run_is_quiet() {
    let quiet = SWEEP_QUIET + Duration::from_secs(60);
    let call = "x'4a080805100718034801'";
    let now = u64::try_from(omgui_util_api::time::now_ms() / 1000).unwrap();
    let ended: String = timestamp_metadata(now).iter().map(|byte| format!("{byte:02x}")).collect();
    let ended = format!("(1, 42, x'{ended}'), (2, 3, {call})");
    assert_eq!(swept_ids(&ended, 0, quiet), ["1", "2"]);
    assert_eq!(swept_ids(&ended, 0, Duration::ZERO), [""; 0], "another OMGUI may still be running it");
    assert_eq!(swept_ids(&format!("(1, 42, {call}), (2, 3, {call})"), 0, quiet), [""; 0]);
}

#[test]
fn an_unknown_status_waits_for_the_session_to_close() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    let db = unfinished(dir.path());
    rusqlite::Connection::open(&db).unwrap()
        .execute("UPDATE steps SET status = 42, metadata = ?1 WHERE idx = 2", [timestamp_metadata(1_797_866_492)]).unwrap();
    assert_eq!(report(&mut recorder, None).len(), 1, "a live run may still be writing the step");
    drop(recorder);
    assert_eq!(wait_for_lines(dir.path(), 2).len(), 2);
}

#[test]
fn a_sweep_ignores_unsafe_conversation_ids() {
    let dir = tempfile::tempdir().unwrap();
    let agent = dir.path().join("agent");
    std::fs::create_dir_all(agent.join("tokenmunchers")).unwrap();
    let private = delegated_run(dir.path(), "omgui-child");
    let conversations = private.join("gemini").join(super::super::SETTINGS_FOLDER).join("conversations");
    std::fs::rename(conversations.join(format!("{CONVERSATION}.db")), conversations.join("not a conversation.db")).unwrap();
    let pending = serde_json::json!({"version": "1.5.25"});
    std::fs::write(private.join(PENDING_FILE), serde_json::to_vec(&pending).unwrap()).unwrap();
    sweep_delegated_into(&dir.path().join("delegated-harness"), &agent);
    assert!(lines(&dir.path().join("agent")).is_empty());
}
