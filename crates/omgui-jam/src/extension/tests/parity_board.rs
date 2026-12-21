use super::*;
use crate::USER;
use omgui_ext_api::Delivery;

const LEAD: &str = "lead";

fn board_call(app: &Fixture, session: &str, name: &str, args: Value, unread: usize) -> String {
    let text = app.tool(session, name, args).unwrap();
    assert!(text.ends_with(&format!("\n\n{unread} unread")), "{name}: {text}");
    text
}

fn posted(text: &str) -> &str { text.strip_prefix("Posted ").unwrap().split_whitespace().next().unwrap() }

#[test]
fn jammin_attaches_the_board_and_second_send_keeps_it() {
    let (_dir, app) = Fixture::temporary();
    assert!(app.command("jammin").as_str().unwrap().contains("board_titles"));
    assert_eq!(app.snapshot(LEAD, None, None).unwrap()["root"], LEAD);
    let boards = app.boards();
    assert_eq!(boards.roots().unwrap(), [LEAD]);
    let post = boards.post(LEAD, USER, None, "Review brief", "This stays on the board.").unwrap();
    let second = app.command("jammin");
    let second = second.as_str().unwrap();
    assert!(second.contains("Board: 1 unread"));
    assert!(second.contains("Review brief"));
    assert!(!second.contains("Skim with board_titles"));
    assert_eq!(boards.roots().unwrap(), [LEAD]);
    assert_eq!(boards.load(LEAD).unwrap().post(&post).unwrap().content, "This stays on the board.");
}

#[test]
fn authored_text_survives_jam_context() {
    let (_dir, app) = Fixture::temporary();
    app.command("jammin");
    let titles = ["Review brief", "Release checklist", "Test report"];
    let boards = app.boards();
    let ids: Vec<_> = titles.iter().map(|title| boards.post(LEAD, USER, None, title, "Detail").unwrap()).collect();
    let full = app.hook("prompt", Value::Null).unwrap();
    let full = full.as_str().unwrap();
    assert!(full.starts_with("Board: 3 unread\n"), "{full}");
    assert!(titles.iter().all(|&title| full.contains(title)), "{full}");
    assert_eq!(app.hook("prompt", Value::Null).unwrap(), "Board: 3 unread (board_titles to skim)");
    boards.mark_read(LEAD, LEAD, &ids).unwrap();
    assert!(app.hook("prompt", Value::Null).unwrap().is_null());
}

#[test]
fn omp_board_tools_respect_private_channels_and_persist_threads_and_unread() {
    let (dir, app) = Fixture::temporary();
    let refused = app.tool("outsider", "board_titles", json!({})).unwrap_err();
    assert!(refused.contains("sending jammin"));
    app.command("jammin");
    let public = board_call(&app, LEAD, "board_post", json!({"title":"Release preview", "content":"Public body marker"}), 0);
    let unseen = board_call(&app, LEAD, "board_post", json!({"title":"Later discussion", "content":"Another public note"}), 0);
    let opening = app.hook("delegate", Value::Null).unwrap();
    let opening = opening.as_str().unwrap();
    for fragment in ["board_titles", "board_status", "Release preview", "Later discussion"] {
        assert!(opening.contains(fragment), "missing {fragment:?} in {opening:?}");
    }
    assert!(!opening.contains("Public body marker"));
    let child = "worker";
    app.boards().join(LEAD, child, "reviewer").unwrap();
    board_call(&app, LEAD, "board_channel", json!({"name":"#planning", "members":[]}), 0);
    let private = board_call(&app, LEAD, "board_post", json!({"title":"Embargoed announcement", "content":"Original embargoed text", "channel":"#planning"}), 0);
    let private = posted(&private);
    let reply = board_call(&app, LEAD, "board_reply", json!({"post_id":private, "content":"Confidential reply marker"}), 0);
    let reply = posted(&reply);
    board_call(&app, LEAD, "board_edit", json!({"id":private, "content":"Revised announcement marker"}), 0);
    board_call(&app, child, "board_status", json!({"text":"Reviewing the release"}), 2);
    let lead_titles = board_call(&app, LEAD, "board_titles", json!({}), 0);
    for fragment in ["@reviewer", "Reviewing the release", "Embargoed announcement", "replies: 1"] {
        assert!(lead_titles.contains(fragment), "{lead_titles}");
    }
    let reviewer_titles = board_call(&app, child, "board_titles", json!({}), 2);
    assert!(reviewer_titles.contains("Release preview"));
    for text in [&lead_titles, &reviewer_titles] {
        for content in ["Public body marker", "Revised announcement marker", "Confidential reply marker"] {
            assert!(!text.contains(content), "titles leaked {content}");
        }
    }
    assert!(!reviewer_titles.contains("Embargoed announcement"));
    assert!(!reviewer_titles.contains("#planning"));
    let filtered = board_call(&app, child, "board_titles", json!({"channel":"#planning"}), 2);
    assert!(!filtered.contains("Embargoed announcement"));
    let public_read = board_call(&app, child, "board_read", json!({"ids":[private, reply, posted(&public)]}), 1);
    assert!(public_read.contains("Public body marker"));
    for hidden in ["#planning", "Embargoed announcement", "Revised announcement marker", "Confidential reply marker"] {
        assert!(!public_read.contains(hidden), "read leaked {hidden}");
    }
    let private_read = board_call(&app, LEAD, "board_read", json!({"ids":[reply]}), 0);
    assert!(private_read.contains("Revised announcement marker"));
    assert!(!private_read.contains("Original embargoed text"));
    assert!(private_read.contains("Confidential reply marker"));

    assert_eq!(app.open(), LEAD);
    let snapshot = app.snapshot(LEAD, None, None).unwrap();
    let planning = snapshot["channels"].as_array().unwrap().iter().find(|row| row["name"] == "#planning").unwrap();
    assert_eq!(planning["private"], true);
    let thread = snapshot["posts"].as_array().unwrap().iter().find(|row| row["id"] == private).unwrap();
    assert_eq!(thread["channel"], "#planning");
    assert_eq!(thread["replies"][0]["id"], reply);
    app.update(LEAD, actions::JamAction::Read { ids: vec![private.into(), reply.into()] }).unwrap();
    drop(app);
    let reopened = Fixture::new(dir.path());
    let board = reopened.boards().load(LEAD).unwrap();
    let thread = board.post(private).unwrap();
    assert_eq!(thread.content, "Revised announcement marker");
    assert_eq!(thread.replies[0].content, "Confidential reply marker");
    assert_eq!(board.unread(child).iter().map(|item| item.post.as_str()).collect::<Vec<_>>(), [posted(&unseen)]);
    assert_eq!(board.unread(USER).iter().map(|item| item.post.as_str()).collect::<Vec<_>>(), [posted(&public), posted(&unseen)]);
}

fn permissions(mode: &str) -> ExtensionCall {
    ExtensionCall::Action {
        tile: "jam".into(), action: "jamLibrary".into(), gesture: true,
        payload: json!({"session":LEAD, "request":{"kind":"permissions", "mode":mode}}),
    }
}

#[test]
fn raising_jam_permissions_sweeps_a_waiting_delegate_approval() {
    let (_dir, app) = Fixture::opened();
    app.event(LEAD, EventKind::DecisionWaiting { decision: 42 });
    assert!(app.host.borrow().answers.is_empty());
    assert_eq!(app.boards().presence(LEAD)[LEAD].as_str(), "waiting on input");
    app.request(permissions("tools")).unwrap();
    let host = app.host.borrow();
    let answers: Vec<_> = host.answers.iter().filter(|(id, ..)| id == LEAD).collect();
    assert_eq!(answers, [&(LEAD.to_owned(), 0, json!("allow_once"))]);
}

#[test]
fn agent_modes_auto_answer_new_app_tool_approvals() {
    for mode in ["tools", "full"] {
        let (_dir, app) = Fixture::opened();
        app.request(permissions(mode)).unwrap();
        app.host.borrow_mut().answers.clear();
        app.event(LEAD, EventKind::DecisionWaiting { decision: 42 });
        assert_eq!(app.host.borrow().answers, [(LEAD.to_owned(), 42, json!("allow_once"))]);
    }
}

#[test]
fn jam_permissions_persist_and_seed_new_boards_without_changing_old_ones() {
    let (dir, app) = Fixture::opened();
    app.action("second", "open", json!({}), false).unwrap();
    app.request(permissions("tools")).unwrap();
    let saved = serde_json::from_str(&app.host.borrow().settings[0]).unwrap();
    drop(app);
    let reopened = Fixture::new(dir.path());
    reopened.request(ExtensionCall::Settings { settings: saved }).unwrap();
    reopened.action("third", "open", json!({}), false).unwrap();
    let boards = reopened.boards();
    assert_eq!(boards.load(LEAD).unwrap().permissions.as_deref(), Some("tools"));
    assert_eq!(boards.load("second").unwrap().permissions.as_deref(), Some("ask"));
    assert_eq!(boards.load("third").unwrap().permissions.as_deref(), Some("tools"));
}

fn scoped_graph_member(app: &Fixture) -> String {
    let dir = app.host.borrow().data.join("jams");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("checks.toml"), [
        "[interface]\noutcomes = ['ready']\n".into(),
        source::agent("worker", "Review the interface.", &["ready"]) + "channel = '#notes'\n",
    ].concat()).unwrap();
    std::fs::write(dir.join("scoped.toml"), instance("review", "checks") + "channel = '#contract'\n").unwrap();
    app.command("jammin");
    app.command("jammin scoped");
    app.admit(true);
    let board = app.boards().load(LEAD).unwrap();
    let child = board.by_label("review/worker").unwrap().id.clone();
    app.event(&child, EventKind::TurnStarted);
    app.event(&child, EventKind::DecisionWaiting { decision: 1 });
    child
}

#[test]
fn unfiltered_titles_include_every_visible_channel_for_scoped_workers() {
    let (_dir, app) = Fixture::temporary();
    let child = scoped_graph_member(&app);
    let child = child.as_str();
    let boards = app.boards();
    boards.post(LEAD, USER, None, "Whole-jam update", "Shared information").unwrap();
    boards.post(LEAD, USER, Some("#review/notes"), "Worker notes", "Scoped information").unwrap();
    let contract = board_call(&app, child, "board_post", json!({"title":"Interface contract", "content":"Contract details"}), 2);
    assert!(contract.contains("in #contract."));

    let all = board_call(&app, child, "board_titles", json!({}), 2);
    for title in ["Whole-jam update", "Worker notes", "Interface contract"] { assert!(all.contains(title), "{all}"); }
    let main = board_call(&app, child, "board_titles", json!({"channel":"#main"}), 2);
    assert!(main.contains("Interface contract"), "{main}");
    assert!(!main.contains("Whole-jam update") && !main.contains("Worker notes"), "{main}");
}

fn delivered(app: &Fixture) {
    app.event(LEAD, EventKind::Delivered { request: "ping".into(), outcome: Delivery::Sent });
}

#[test]
fn pings_do_not_restart_a_finished_scoped_graph_node() {
    let (_dir, app) = Fixture::temporary();
    let child = scoped_graph_member(&app);
    let boards = app.boards();
    boards.post(LEAD, USER, None, "Queued during the node turn", "@review/worker @lead").unwrap();
    let while_waiting = |session: &str, kind| {
        app.host.borrow_mut().busy_worker = Some(child.clone());
        app.event(session, kind);
        app.host.borrow_mut().busy_worker = None;
    };
    while_waiting(LEAD, EventKind::Ready);
    let heard = |text: &str| app.host.borrow().notices.iter().any(|n| n.session == LEAD && n.text.contains(text));
    assert!(heard("mentioned you: Queued during the node turn"));
    delivered(&app);
    assert_eq!(app.host.borrow().launches.len(), 1);
    assert!(!app.host.borrow().notices.iter().any(|n| n.session == child));

    app.tool(&child, "jam_done", json!({"outcome":"ready", "summary":"Interface ready"})).unwrap();
    while_waiting(&child, EventKind::DecisionAnswered);
    app.event(&child, EventKind::TurnEnded { turn: 1, status: "done".into() });
    app.event(LEAD, EventKind::Ready);
    assert!(heard("Run scoped finished: ready"));
    app.event(LEAD, EventKind::TurnEnded { turn: 2, status: "done".into() });
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "idle");

    boards.post(LEAD, USER, None, "Arrived after completion", "@review/worker @lead").unwrap();
    app.event(&child, EventKind::Ready);
    assert!(heard("mentioned you: Arrived after completion"));
    let host = app.host.borrow();
    assert_eq!(host.launches.len(), 1);
    assert!(!host.notices.iter().any(|n| n.session == child), "{:?}", host.notices);
}

#[test]
fn idle_replies_wake_the_author_and_busy_mentions_wait_for_one_notice() {
    let (_dir, app) = Fixture::opened();
    let boards = app.boards();
    let first = board_call(&app, LEAD, "board_post", json!({"title":"Initial proposal", "content":"Proposal"}), 0);
    boards.join(LEAD, "worker", "reviewer").unwrap();
    let reply = board_call(&app, "worker", "board_reply", json!({"post_id":posted(&first), "content":"Looks good"}), 1);
    {
        let host = app.host.borrow();
        assert_eq!(host.notices.len(), 1);
        let notice = &host.notices[0];
        assert_eq!(notice.session, LEAD);
        assert!(notice.text.contains(&format!("#main {}/{} @reviewer replied: Initial proposal", posted(&first), posted(&reply))));
        assert_eq!(notice.context, None);
    }
    delivered(&app);
    app.event(LEAD, EventKind::TurnStarted);
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "working");
    app.host.borrow_mut().blocked = true;
    let one = boards.post(LEAD, USER, None, "Build finished", "See this, @lead.").unwrap();
    let two = boards.post(LEAD, USER, None, "Tests passed", "See this too, @lead.").unwrap();
    app.event(LEAD, EventKind::DecisionWaiting { decision: 1 });
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "waiting on input");
    assert_eq!(app.host.borrow().notices.len(), 1);
    app.event(LEAD, EventKind::DecisionAnswered);
    app.event(LEAD, EventKind::TurnEnded { turn: 2, status: "done".into() });
    app.host.borrow_mut().blocked = false;
    app.event(LEAD, EventKind::Ready);
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "idle");
    {
        let host = app.host.borrow();
        assert_eq!(host.notices.len(), 2);
        let notice = &host.notices[1];
        assert_eq!(notice.session, LEAD);
        assert!(notice.text.contains(&format!("#main {one} @user mentioned you: Build finished")));
        assert!(notice.text.contains(&format!("#main {two} @user mentioned you: Tests passed")));
        assert_eq!(notice.context, None);
        assert!(host.closed.is_empty());
    }
    app.event(LEAD, EventKind::Closed);
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "done");
}

#[test]
fn mention_steers_busy_lead() {
    let (_dir, app) = Fixture::opened();
    app.boards().join(LEAD, "worker", "reviewer").unwrap();
    app.event(LEAD, EventKind::TurnStarted);
    let post = board_call(&app, "worker", "board_post", json!({"title":"Worker update", "content":"Ready for @lead."}), 0);
    let host = app.host.borrow();
    assert_eq!(host.notices.len(), 1);
    let notice = &host.notices[0];
    assert!(notice.steer);
    assert_eq!(notice.session, LEAD);
    assert_eq!(notice.text, format!("Jam board pings:\n- #main {} @reviewer mentioned you: Worker update", posted(&post)));
    assert_eq!(notice.context, None);
    assert_eq!(app.boards().presence(LEAD)[LEAD].as_str(), "working");
    assert!(host.closed.is_empty());
}
