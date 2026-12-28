use super::*;
use omgui_node_sessions::transcript;
use crate::runtime::AppHandle;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
use crate::maintenance::updates;
use crate::runtime::test_host::{expect_invalid, expect_message, local_app, response, with_workspace};
use crate::session_actions::session_activity::*;
use crate::session_actions::session_controls::{session_controls, session_controls_set};
use omgui_harness_api::{Capabilities, ModelSwitch};
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{ElementKind, attr};
use omgui_harness::testing::ScriptedAdapter;
use serde_json::json;
use std::sync::Arc;
mod parity_programs_tests;

#[cfg(unix)]
pub(super) async fn until<T>(condition: impl FnMut() -> Option<T>) -> T {
    let poll = crate::runtime::test_host::poll(10, condition);
    tokio::time::timeout(Duration::from_secs(6), poll).await.unwrap()
}

async fn desktop(dir: &str) -> AppHandle {
    let app = local_app(dir).await;
    ConfigStore::in_dir(app.data_dir()).edit(|config| {
        for entry in omgui_app::HARNESSES.entries.iter().filter(|entry| !entry.traits.server_url) {
            config.harness.executables.insert(entry.id.into(), Path::new(dir).join(entry.id));
        }
    }).unwrap();
    app.refresh_harnesses().unwrap();
    for entry in omgui_app::HARNESSES.entries {
        app.register_adapter(Arc::new(ScriptedAdapter::new(entry.id)), entry.traits.approval_modes);
    }
    app
}

async fn launch(dir: &str) -> String {
    start_session(dir.into(), "codex".into(), dir.into(), None, None).await.unwrap()
}

async fn with_session(run: impl AsyncFnOnce(&str, AppHandle, String)) {
    with_workspace(async |dir| {
        let app = desktop(dir).await;
        run(dir, app, launch(dir).await).await;
    }).await;
}

#[tokio::test]
async fn harness_recheck_uses_one_fresh_configuration_for_paths_default_and_adapters() {
    use std::fs::{File, FileTimes};

    with_workspace(async |dir| {
        let app = desktop(dir).await;
        let before = app.adapter("codex").unwrap();
        let unchanged = app.adapter("omp").unwrap();
        let store = ConfigStore::in_dir(app.data_dir());
        let stamp = store.stamp().unwrap();
        let restore_stamp = || {
            File::options().write(true).open(store.path()).unwrap()
                .set_times(FileTimes::new().set_modified(stamp.0)).unwrap();
            assert_eq!(store.stamp(), Some(stamp));
        };
        let mut edited = app.config().load().unwrap();
        assert_eq!(edited.harness.default, "omp");
        edited.harness.default = "omp2".into();
        let next = Path::new(dir).join("tool");
        edited.harness.executables.insert("codex".into(), next.clone());
        store.save(&edited).unwrap();
        restore_stamp();

        let (_, default, targets) = probe_targets(dir.into(), Probe::Overview).await.unwrap();
        assert_eq!(default, "omp2");
        let codex = targets.iter().find(|target| target.entry.id == "codex").unwrap();
        assert_eq!(codex.configured.as_ref(), Some(&next));
        assert!(!Arc::ptr_eq(&before, &codex.adapter));
        assert!(Arc::ptr_eq(&unchanged, &app.adapter("omp").unwrap()));
        assert_eq!(app.refresh_harnesses().unwrap(), "omp2");
        assert!(Arc::ptr_eq(&codex.adapter, &app.adapter("codex").unwrap()));

        let mut damaged = std::fs::read(store.path()).unwrap();
        damaged[0] = 0;
        std::fs::write(store.path(), damaged).unwrap();
        restore_stamp();
        expect_message(probe_targets(dir.into(), Probe::Overview).await.map(drop), "Load harness settings");
        assert!(Arc::ptr_eq(&codex.adapter, &app.adapter("codex").unwrap()));
    }).await;
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[tokio::test]
async fn updates_restore_refuses_live_bindings_without_ending_the_session() {
    with_session(async |dir, app, id| {
        expect_message(updates::updates_restore_app(dir.into(), "0.0.1".into()).await, "Close active sessions");
        assert!(!app.bindings().is_empty());
        app.close(&id, false).await.unwrap();
        expect_message(updates::updates_restore_app(dir.into(), "0.0.1".into()).await, "Restore previous desktop version");
    }).await;
}

#[tokio::test]
async fn selected_harness_and_model_survive_reopening_the_session() {
    with_workspace(async |dir| {
        let app = desktop(dir).await;
        let adapter = ScriptedAdapter::new("codex")
            .capabilities(Capabilities { model_switch: ModelSwitch::PerTurn, ..Default::default() })
            .models(&[("local/model", &[])]);
        app.register_adapter(Arc::new(adapter.clone()), &[]);
        harnesses_set_default(dir.into(), "codex".into()).await.unwrap();
        expect_invalid(harnesses_set_executable(dir.into(), "codex".into(), Some(dir.into())).await);
        assert_eq!(response(harnesses_overview(dir.into()).await)["defaultId"], "codex");
        let picker = response(harnesses(dir.into(), None).await);
        assert_eq!(picker[0]["id"], "codex");
        assert!(picker.as_array().unwrap().iter().any(|row| row["id"] == "omp2" && row["deferred"] == true));
        let target = response(harnesses(dir.into(), Some("omp2".into())).await);
        assert_eq!(target.as_array().unwrap().len(), 1);
        assert_eq!(target[0]["id"], "omp2");
        assert!(target[0].get("deferred").is_none());

        let id = launch(dir).await;
        app.close(&id, false).await.unwrap();
        let controls = async || response(session_controls(dir.into(), Some(id.clone()), None, false, None).await);
        let change = json!({"kind":"model", "value":"local/model"});
        session_controls_set(dir.into(), id.clone(), change.to_string()).await.unwrap();
        let pending = controls().await;
        assert_eq!(pending["bound"], false);
        assert_eq!(pending["modelPending"], true);
        assert_eq!(pending["model"], "local/model");
        reconnect_session(dir.into(), id.clone()).await.unwrap();
        assert_eq!(adapter.seen().configs.last().unwrap().model.as_deref(), Some("local/model"));
        let resumed = controls().await;
        assert_eq!(resumed["bound"], true);
        assert_eq!(resumed["modelPending"], false);
    }).await;
}

#[tokio::test]
async fn withdrawing_a_queued_attachment_does_not_answer_or_replay_the_pending_question() {
    with_workspace(async |dir| {
        let app = desktop(dir).await;
        let adapter = ScriptedAdapter::new("codex").with_question();
        app.register_adapter(Arc::new(adapter.clone()), &[]);
        let id = launch(dir).await;
        let chat = async || response(transcript(dir.into(), id.clone()).await);
        let first = send_prompt(dir.into(), id.clone(), "choose".into(), vec![], vec![], None).await.unwrap();
        let SendResult::Settled(outcome) = first else { panic!("first message queued") };
        assert_eq!(outcome.state, "accepted", "{:?}", outcome.message);
        let pending = chat().await;
        for images in [vec![], vec![photo()]] {
            let with_image = !images.is_empty();
            let file = sent_files::RawPromptFile { name: "draft.txt".into(), bytes: b"private draft".to_vec() };
            let queued = send_prompt(dir.into(), id.clone(), "later".into(), images, vec![file], None).await.unwrap();
            let SendResult::Queued { sequence, task } = queued else { panic!("sent during a pending decision") };
            let row_id = queued_row_id(sequence);
            let pending = chat().await;
            let row = pending["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(row["id"], row_id);
            assert_eq!(row["files"][0]["name"], "draft.txt");
            let session_dir = sent_images::session_dir(app.data_dir(), &id);
            let has_batch = |prefix: &str| std::fs::read_dir(&session_dir).unwrap()
                .any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with(prefix));
            assert!(has_batch("files-"));
            assert_eq!(has_batch("sent-"), with_image);
            assert!(!row.to_string().contains("private draft"));
            withdraw_queued_message(dir.into(), id.clone(), row_id.clone()).await.unwrap();
            assert_eq!(task.await.unwrap().state, "withdrawn");
            assert!(!chat().await["messages"].as_array().unwrap().iter().any(|row| row["id"] == row_id));
            assert!(!has_batch("files-") && !has_batch("sent-"));
            assert_eq!(pending["decisions"], chat().await["decisions"]);
        }
        let decision = pending["decisions"][0]["id"].as_str().unwrap();
        let reply = async || answer(dir.into(), id.clone(), decision.into(), vec!["Blue".into()], None, true).await;
        reply().await.unwrap();
        assert_eq!(chat().await["decisions"], json!([]));
        expect_message(reply().await, "no longer waiting");
        assert_eq!(adapter.seen().prompts, ["choose"]);
    }).await;
}

fn photo() -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(1, 1).write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

#[tokio::test]
async fn sent_image_keys_are_scoped_to_the_owning_journal() {
    with_session(async |dir, _app, id| {
        let other = launch(dir).await;
        let png = photo();
        let sent = send_prompt(dir.into(), id.clone(), "photo".into(), vec![png.clone()], vec![], None).await.unwrap();
        let SendResult::Settled(outcome) = sent else { panic!("unexpected queued image") };
        assert_eq!(outcome.state, "accepted", "{:?}", outcome.message);
        let chat = response(transcript(dir.into(), id.clone()).await);
        let key = chat["messages"][0]["images"][0]["key"].as_str().unwrap();
        let bytes = sent_image(dir.into(), id, key.into()).await.unwrap().unwrap();
        assert_eq!(&bytes[..], &png);
        assert!(sent_image(dir.into(), other, key.into()).await.unwrap().is_none());
    }).await;
}

#[tokio::test]
async fn turn_ids_cannot_be_used_as_job_handles_or_malformed_branch_points() {
    with_session(async |dir, app, id| {
        app.send(&id, Prompt { text: "summarize".into(), ..Prompt::default() }).await.unwrap();
        let tree = response(session_tree(dir.into(), id.clone()).await);
        let row = tree["rows"].as_array().unwrap().iter().find(|row| row["kind"] == "turn").unwrap();
        let turn = row["turnNodeId"].as_u64().unwrap();
        let activity = response(session_activity(dir.into(), id.clone()).await);
        assert_eq!(activity["jobs"], json!([]));
        expect_message(session_job_stop(dir.into(), id.clone(), turn.to_string()).await, "Job not found");
        expect_message(session_agent_transcript(dir.into(), id.clone(), turn.to_string()).await, "Subagent job not found");
        expect_message(session_agent_transcript_preview(dir.into(), id.clone(), turn.to_string()).await,
            "Subagent job not found");
        expect_invalid(session_agent_transcript_preview(dir.into(), id.clone(), format!("0{turn}")).await);
        expect_message(session_agent_detach(dir.into(), id.clone(), turn.to_string()).await, "Subagent not found");
        let bad = format!("0{turn}");
        expect_invalid(session_tree_fork(dir.into(), id.clone(), bad.clone()).await);
        expect_invalid(session_tree_rewind(dir.into(), id.clone(), bad).await);
        assert_eq!(response(session_tree(dir.into(), id.clone()).await), tree);

        let writer = app.library().live(&id).unwrap().writer;
        DomWriter::new(&*writer).insert(omgui_core_api::NodeId(turn), ElementKind::Usage, [
            (attr::INPUT_TOKENS, 11_i64), (attr::OUTPUT_TOKENS, 3_i64),
        ], "").unwrap();
        let usage = response(omgui_node_sessions::session_usage::session_usage(dir.into(), id).await);
        assert_eq!(usage["tokens"], json!({"value": 14.0, "partial": false}));
        assert_eq!(usage["cost"], json!({"value": null, "partial": true}));
    }).await;
}

#[tokio::test]
async fn subagent_transcripts_follow_delegated_sessions_and_recorded_references() {
    with_workspace(async |dir| {
        expect_message(session_agent_transcript_preview(dir.into(), "local".into(), "1".into()).await,
            "Session local doesn't exist");
        let app = desktop(dir).await;
        let id = launch(dir).await;
        let child = launch(dir).await;
        app.send(&child, Prompt { text: "old\none\ntwo\r\nthree\nfour\nfive".into(), ..Prompt::default() }).await.unwrap();
        let writer = app.library().live(&id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let job = |attrs: &[(&'static str, &str)]| {
            let attrs = [(attr::KIND, "subagent")].into_iter().chain(attrs.iter().copied());
            DomWriter::new(&*writer).insert(root, ElementKind::Job, attrs.collect::<Vec<_>>(), "").unwrap().0.to_string()
        };
        let delegated = job(&[(attr::DELEGATED_ACCESS, "ask"), (attr::SESSION, &child)]);
        let reference = job(&[(attr::SESSION, &child)]);
        let elsewhere = job(&[(attr::SESSION, "/nowhere/agent.jsonl")]);
        let unshared = job(&[(attr::DELEGATED_ACCESS, "ask")]);
        let unknown = job(&[]);

        let preview = async |node: &str| session_agent_transcript_preview(dir.into(), id.clone(), node.into()).await;
        let tail = response(preview(&delegated).await);
        assert_eq!(tail, json!([{"id":"3", "role":"user", "text":"two\nthree\nfour\nfive"}, {"id":"4", "role":"assistant", "text":"ok"}]));
        assert_eq!(response(preview(&reference).await), tail);
        let full = response(session_agent_transcript(dir.into(), id.clone(), reference.clone()).await);
        assert_eq!(full["transcript"]["messages"][0]["text"], "old\none\ntwo\r\nthree\nfour\nfive");
        assert_eq!(full["transcript"]["working"], false);
        for (node, reason) in [
            (elsewhere, "isn't on this machine"),
            (unshared, "Delegated subagent session is unavailable"),
            (unknown, "No transcript is available"),
        ] {
            expect_message(preview(&node).await, reason);
        }
    }).await;
}

#[tokio::test]
async fn side_questions_cannot_start_or_cancel_work_in_closed_history() {
    with_session(async |dir, app, id| {
        app.close(&id, false).await.unwrap();
        let before = response(session_btw(dir.into(), id.clone()).await);
        assert_eq!(before["bound"], false);
        expect_message(session_btw_ask(dir.into(), id.clone(), "Still there?".into(), None).await, "Send a message first");
        expect_message(session_btw_cancel(dir.into(), id.clone(), None).await, "isn't running");
        assert_eq!(response(session_btw(dir.into(), id).await), before);
    }).await;
}

#[tokio::test]
async fn archived_jam_reads_legacy_boards_without_activating_or_migrating() {
    with_workspace(async |dir| {
        crate::runtime::test_host::seed_history(dir);
        let data = Path::new(dir);
        let snapshot = async |known| response(jam_snapshot(dir.into(), "s".into(), known, None, None, None).await);
        assert_eq!(snapshot(None).await["root"], json!(null));
        let boards = omgui_jam::board::Boards::open(data.join("boards")).unwrap();
        boards.create("s", "lead", "ask").unwrap();
        boards.post("s", "s", None, "History", "Archived post").unwrap();
        drop(boards);
        let saved = snapshot(Some(String::new())).await;
        assert_eq!(saved["posts"][0]["title"], "History");
        assert!(snapshot(Some(saved["revision"].as_str().unwrap().into())).await.is_null());
        assert!(data.join("boards/s").is_dir());
        assert!(!data.join("extensions").exists());
        assert!(!data.join("node.key").exists());
    }).await;
}

#[tokio::test]
async fn jam_snapshot_changes_after_a_post_but_not_a_library_read() {
    with_session(async |dir, app, id| {
        app.extension_action("jam", "jam".into(), "open".into(), json!({"session":id}), false).unwrap();
        let snapshot = async |known| response(jam_snapshot(dir.into(), id.clone(), known, None, None, None).await);
        let first = snapshot(None).await;
        let revision = first["revision"].as_str().unwrap();
        let list = response(jam_library(dir.into(), id.clone(), json!({"kind":"list"}).to_string()).await);
        assert_eq!(list["names"], json!([]));
        assert!(snapshot(Some(revision.into())).await.is_null());
        let channel = &first["channels"][0]["name"];
        let post = json!({"kind":"post", "channel":channel, "title":"Check", "body":"Review this session"});
        jam_action(dir.into(), id.clone(), post.to_string()).await.unwrap();
        let changed = snapshot(Some(revision.into())).await;
        assert_eq!(changed["posts"][0]["body"], "Review this session");
        assert_ne!(changed["revision"], first["revision"]);
    }).await;
}
