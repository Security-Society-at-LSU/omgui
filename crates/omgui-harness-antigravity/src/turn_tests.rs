use super::*;
use omgui_harness_api::Prompt;
use omgui_core_api::writer::DomWriter;
use omgui_core::MemorySink;
use omgui_harness_runtime::insert_root;
use usage::Recorder;

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(usage) = &self.usage { usage.flush(); }
    }
}

fn usage_recorder(temp: &std::path::Path) -> Recorder {
    let conversations = temp.join("conversations");
    std::fs::create_dir_all(&conversations).unwrap();
    let connection = rusqlite::Connection::open(conversations.join("native-1.db")).unwrap();
    connection
        .execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB); INSERT INTO steps (idx, status, metadata) VALUES (0, 3, x'4a080805100718034801')")
        .unwrap();
    drop(connection);
    std::fs::create_dir_all(temp.join("agent").join("tokenmunchers")).unwrap();
    let mut recorder = Recorder::at(conversations, temp.join("usage-cursor.json"), Some(temp.join("agent")), None);
    recorder.set_version(Some("1.5.25"));
    recorder
}

fn report_turn(stop_reason: &str) -> Json {
    let temp = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let config = SessionConfig { model: Some("gemini-3.1-pro".into()), cwd: temp.path().into(), ..Default::default() };
    let mut session = Session::start(&config);
    session.usage = Some(usage_recorder(temp.path()));
    let mut mapper = (acp::DIALECT.new_mapper)(root, &config).unwrap().with_agent(&config, session);
    mapper.load("native-1");
    mapper.prompt(&w, "p1".into(), &Prompt::default()).unwrap();
    mapper.response(&w, "p1", Ok(&json!({ "stopReason": stop_reason }))).unwrap();
    drop(mapper);

    let mut written = usage::tests::lines(temp.path());
    assert_eq!(written.len(), 1, "a {stop_reason} turn's finished model call should be charged");
    assert_eq!(written[0]["id"], "native-1:0");
    written.pop().unwrap()
}

#[test]
fn a_finished_turn_reports_the_usage_its_harness_recorded() {
    let call = report_turn("end_turn");
    assert_eq!(call["model"], "gemini-3.1-pro");
    assert_eq!((&call["input_tokens"], &call["output_tokens"], &call["cache_read_tokens"]), (&json!(7), &json!(3), &json!(0)));
}

#[test]
fn a_cancelled_turn_still_reports_its_finished_calls() {
    assert_eq!(report_turn("cancelled")["model"], "gemini-3.1-pro");
}
