use super::*;

#[test]
fn jam_snapshot_projects_the_local_human_board_and_archived_graphs() {
    use crate::{USER, board::AutoState, graph::{Roots, load_source}, run::{Action, Run}};

    let (directory, app) = Fixture::temporary();
    let root = app.open();
    let boards = app.boards();
    let runs = app.runs();
    boards.join(&root, "member", "worker").unwrap();
    boards.status(&root, "member", "Reviewing the draft").unwrap();
    boards.set_presence(&root, "member", AutoState::Working);
    boards.channel(&root, "lead", "#private", &["member".into()]).unwrap();
    let private = boards.post(&root, "member", Some("#private"), "Private post", "Private body @user").unwrap();
    let private_reply = boards.reply(&root, "lead", &private, "Private reply").unwrap();
    boards.mark_read(&root, USER, &[private.clone(), private_reply.clone()]).unwrap();
    let public = boards.post(&root, "lead", None, "Public post", "Public body").unwrap();
    let own_reply = boards.reply(&root, USER, &public, "My reply").unwrap();
    let public_reply = boards.reply(&root, "member", &public, "Public reply @user").unwrap();
    let followup = boards.reply(&root, "lead", &public, "Follow-up").unwrap();
    boards.mark_read(&root, USER, std::slice::from_ref(&public)).unwrap();

    let global = directory.path().join("jams");
    std::fs::create_dir(&global).unwrap();
    std::fs::write(global.join("checks.toml"), [
        "[interface]\noutcomes = ['clear']\n".into(),
        source::agent("inspect", "Inspect the draft", &["ready"]),
        source::agent("report", "Report your findings", &["clear"]) + "description = 'Record the inspection result'\n",
        source::edge("inspect", "ready", "report"),
    ].concat()).unwrap();
    let loaded = load_source(&[
        "args = { release = 'required' }\n".into(),
        source::agent("review", "Review the draft", &["done", "check"])
            + "agent = 'reviewer'\ndescription = 'Check the draft before publishing'\n",
        source::agent("publish", "Publish the draft", &["done"]) + "harness = 'omp'\nafter = ['review']\n",
        instance("checks", "checks") + "description = 'Run an inspection on request'\n",
        source::agent("collect", "Collect the result", &["done"]) + "for_each = 'review.items'\n",
        instance("baseline", "checks"),
        source::program("scan", "['printf', '%s', '{{args.release}}']", &["done"]) + "description = 'Scan the release'\n",
        source::program("announce", r#""printf '%s' \"$JAM_RUN\"""#, &["done"]) + "after = ['scan']\n",
        source::edge("review", "check", "checks") + "max_visits = 2\n",
    ].concat(), &Roots { global, agents: vec!["reviewer".into()], ..Roots::default() }, [("release".into(), "nightly preview".into())].into()).unwrap();
    let mut run = Run::new("release-run", loaded, 3);
    run.set_clock(1234);
    let exec = |action| match action { Action::Exec(exec) => Some(exec), _ => None };
    let scan = run.start().into_iter().find_map(exec).unwrap();
    let pending_scan = scan.resolve(directory.path());
    run.hold(&scan.path, &pending_scan);
    run.started("review", "member", None, None);
    runs.save(&root, &run).unwrap();
    boards.index_run(&root, &run.id, "Release review", run.status.as_str()).unwrap();
    runs.save_layout(&root, &run.id, r#"{"review":[17.5,-25],"checks/report":[100,200]}"#).unwrap();

    let loaded = load_source(&[
        source::agent("ship", "Ship the draft", &["released"]),
        source::program("notify", "['printf', '%s', '{{item}}']", &["sent"])
            + "description = 'Notify release recipients'\nfor_each = 'ship.items'\n",
        source::program("verify", "['printf', '%s', 'Verified']", &["released"]) + "after = ['notify']\n",
    ].concat(), &Roots::default(), Default::default()).unwrap();
    let mut finished = Run::new("finished-run", loaded, 1);
    finished.set_clock(2000);
    finished.start();
    finished.set_clock(3000);
    finished.done("ship", "released", "Draft shipped", vec!["first recipient".into(), "second recipient".into()]).unwrap();
    let mut actions = finished.ended("ship");
    let mut dispatched = Vec::new();
    for (outcome, summary) in [("sent", "Delivered"), ("sent", "Delivered"), ("released", "Verified")] {
        let command = actions.into_iter().find_map(exec).unwrap();
        let invocation = command.resolve(directory.path());
        dispatched.push(invocation.display_command());
        finished.program_dispatched(&command.path, &invocation);
        let report = json!({ "outcome": outcome, "summary": summary }).to_string();
        actions = finished.exited(&command.path, Some(0), &report);
    }
    let mut revised = finished.loaded.clone();
    revised.graphs.get_mut(&revised.root).unwrap().nodes.retain(|node| node.id != "verify");
    finished.reconfigure(revised).unwrap();
    runs.save(&root, &finished).unwrap();
    boards.index_run(&root, &finished.id, "Shipping", finished.status.as_str()).unwrap();
    runs.save_layout(&root, &finished.id, r#"{"ship":"not a position"}"#).unwrap();

    let snapshot = |app: &Fixture, id: &str| app.snapshot(id, None, None).unwrap();
    let expected = snapshot(&app, "lead");
    let archived = Jam::history(Some((root.clone(), boards.clone(), runs.clone())), None, None, false).unwrap().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&archived).unwrap(), expected);
    let revision = expected["revision"].as_str().unwrap();
    assert!(revision.starts_with("lead:"));
    assert_eq!(revision.split(':').count(), 3);
    assert!(app.snapshot("member", Some(revision), None).is_none());
    assert!(app.snapshot("member", Some(""), None).is_some());
    assert_eq!(expected["root"], "lead");
    assert_eq!(expected["channels"], json!([
        { "name": "#main", "private": false },
        { "name": "#private", "private": true, "memberIds": ["lead", "member"] },
    ]));
    let worker = expected["members"].as_array().unwrap().iter().find(|m| m["id"] == "member").unwrap();
    assert_eq!(worker["label"], "worker");
    assert_eq!(worker["status"], "Reviewing the draft");
    assert_eq!(worker["state"], "working");
    assert!(worker["updated"].as_i64().unwrap() > 0);

    let mut posts = expected["posts"].clone();
    let check_created = |row: &mut Value| {
        let created = row.as_object_mut().unwrap().remove("created").unwrap();
        assert!(created.as_i64().unwrap() > 0);
    };
    for post in posts.as_array_mut().unwrap() {
        check_created(post);
        post["replies"].as_array_mut().unwrap().iter_mut().for_each(check_created);
    }
    assert_eq!(posts, json!([
        {
            "id": public, "channel": "#main", "title": "Public post", "author": "lead", "body": "Public body",
            "unread": true, "mentioned": true, "unreadCount": 2, "mentionCount": 1,
            "replies": [
                {"id": own_reply, "author": USER, "body": "My reply"},
                {"id": public_reply, "author": "worker", "body": "Public reply @user"},
                {"id": followup, "author": "lead", "body": "Follow-up"}
            ]
        },
        {
            "id": private, "channel": "#private", "title": "Private post", "author": "worker", "body": "Private body @user",
            "unread": false, "mentioned": true, "unreadCount": 0, "mentionCount": 0,
            "replies": [{"id": private_reply, "author": "lead", "body": "Private reply"}]
        }
    ]));

    let [finished_summary, run] = expected["runs"].as_array().unwrap().as_slice() else { panic!("expected both saved runs") };
    assert_eq!(finished_summary, &json!({
        "id": "finished-run", "title": "Shipping", "state": "finished", "outcome": "released",
        "openIncidents": 0, "detailed": false,
    }));
    let requested = app.snapshot("lead", None, Some("finished-run")).unwrap();
    let finished = &requested["runs"][0];
    assert_eq!(finished["id"], "finished-run");
    assert_eq!(finished["detailed"], true);
    assert_eq!(&requested["runs"][1], run);
    assert_eq!(finished["positions"], json!({}));
    let finished_nodes = finished["nodes"].as_array().unwrap();
    let finished_node = |id: &str| finished_nodes.iter().find(|node| node["id"] == id).unwrap();
    assert_eq!(finished_node("ship"), &json!({
        "id": "ship", "label": "ship", "state": "done", "detail": "released — Draft shipped",
        "definition": { "kind": "agent", "agent": null, "harness": null, "prompt": "Ship the draft", "description": null },
        "runtime": null,
    }));
    let notify_definition = json!({
        "kind": "program", "argv": ["printf", "%s", "{{item}}"], "shell": null, "description": "Notify release recipients",
    });
    assert_eq!(finished_node("notify")["definition"], notify_definition);
    assert_eq!(finished_node("notify")["detail"], "2/2 done");
    assert!(finished_node("notify")["runtime"].is_null());
    for (id, command) in ["notify[0]", "notify[1]"].into_iter().zip(&dispatched) {
        let row = finished_node(id);
        assert_eq!(row["state"], "done");
        assert_eq!(row["detail"], "sent (exit 0) — Delivered");
        assert_eq!(row["definition"], notify_definition);
        assert_eq!(row["runtime"], json!({
            "kind": "program", "argv": null, "shell": null, "command": command, "commandState": "dispatched",
        }));
    }
    assert_eq!(finished_node("verify"), &json!({
        "id": "verify", "label": "verify", "state": "done", "detail": "released (exit 0) — Verified",
        "definition": null,
        "runtime": { "kind": "program", "argv": null, "shell": null, "command": dispatched[2], "commandState": "dispatched" },
    }));
    assert!(finished["activity"].as_array().unwrap().contains(&json!({"at": 3000, "text": "Run finished"})));
    assert_eq!(run["id"], "release-run");
    assert_eq!(run["title"], "Release review");
    assert_eq!(run["state"], "running");
    assert_eq!(run["detailed"], true);
    assert!(run["outcome"].is_null());
    assert_eq!(run["activity"][0], json!({"at": 1234, "text": "Run started"}));
    assert_eq!(run["positions"], json!({"review": [17.5, -25.0], "checks/report": [100.0, 200.0]}));
    let nodes = run["nodes"].as_array().unwrap();
    let node = |id: &str| nodes.iter().find(|node| node["id"] == id).unwrap();
    assert_eq!(node("review")["state"], "running");
    assert_eq!(node("review")["detail"], "Reviewing the draft");
    assert_eq!(node("review")["definition"], json!({
        "kind": "agent", "agent": "reviewer", "harness": null, "prompt": "Review the draft",
        "description": "Check the draft before publishing",
    }));
    assert_eq!(node("review")["runtime"], json!({
        "kind": "agent", "agent": "reviewer", "harness": "omp", "prompt": "Review the draft",
    }));
    assert_eq!(node("publish")["state"], "waiting");
    assert_eq!(node("publish")["detail"], "");
    assert_eq!(node("publish")["definition"], json!({
        "kind": "agent", "agent": null, "harness": "omp", "prompt": "Publish the draft", "description": null,
    }));
    assert!(node("publish")["runtime"].is_null());
    assert_eq!(node("checks")["definition"], json!({
        "kind": "graph", "graph": "checks", "description": "Run an inspection on request",
    }));
    assert_eq!(node("checks/report")["state"], "waiting");
    assert_eq!(node("checks/report")["detail"], "");
    assert_eq!(node("checks/report")["definition"], json!({
        "kind": "agent", "agent": null, "harness": null, "prompt": "Report your findings",
        "description": "Record the inspection result",
    }));
    assert_eq!(node("baseline/inspect")["runtime"], json!({
        "kind": "agent", "agent": null, "harness": "omp", "prompt": "Inspect the draft",
    }));
    assert_eq!(node("scan")["state"], "held");
    assert_eq!(node("scan")["detail"], "approval needed");
    assert_eq!(node("scan")["definition"], json!({
        "kind": "program", "argv": ["printf", "%s", "{{args.release}}"], "shell": null, "description": "Scan the release",
    }));
    assert_eq!(node("scan")["runtime"], json!({
        "kind": "program", "argv": ["printf", "%s", "nightly preview"], "shell": null,
        "command": pending_scan.display_command(), "commandState": "pending",
    }));
    assert_eq!(node("announce")["definition"], json!({
        "kind": "program", "argv": null, "shell": "printf '%s' \"$JAM_RUN\"", "description": null,
    }));
    let edges = run["edges"].as_array().unwrap();
    assert!(edges.contains(&json!({"from": "review", "to": "publish", "label": "after"})));
    assert!(edges.contains(&json!({"from": "review", "to": "collect", "label": "for each"})));
    assert!(edges.contains(&json!({"from": "review", "to": "checks", "label": "check", "maxVisits": 2})));
    assert!(edges.contains(&json!({"from": "checks/inspect", "to": "checks/report", "label": "ready"})));
    boards.mark_read(&root, USER, std::slice::from_ref(&followup)).unwrap();
    let updated = app.snapshot("lead", Some(revision), None).unwrap();
    assert_ne!(updated["revision"], revision);
    assert_eq!(updated["posts"][0]["unreadCount"], 1);

    let read_revision = updated["revision"].as_str().unwrap();
    assert!(boards.set_presence(&root, "member", AutoState::Waiting));
    let mut updated = app.snapshot("lead", Some(read_revision), None).unwrap();
    assert_ne!(updated["revision"], read_revision);
    assert_eq!(updated["revision"].as_str().unwrap().rsplit_once(':').unwrap().1, read_revision.rsplit_once(':').unwrap().1);
    assert_eq!(updated["runs"], expected["runs"]);
    let worker = updated["members"].as_array().unwrap().iter().find(|m| m["id"] == "member").unwrap();
    assert_eq!(worker["state"], AutoState::Waiting.as_str());
    assert!(app.snapshot("lead", updated["revision"].as_str(), None).is_none());

    boards.status(&root, "member", "Rechecking the draft").unwrap();
    updated = app.snapshot("lead", updated["revision"].as_str(), None).unwrap();
    let review = updated["runs"][1]["nodes"].as_array().unwrap().iter().find(|node| node["id"] == "review").unwrap();
    assert_eq!(review["detail"], "Rechecking the draft");
    runs.save_layout(&root, "release-run", r#"{"review":[4,5]}"#).unwrap();
    updated = app.snapshot("lead", updated["revision"].as_str(), None).unwrap();
    assert_eq!(updated["runs"][1]["positions"], json!({"review": [4.0, 5.0]}));
    
    drop(boards);
    drop(app);

    let history = Fixture::mounted(directory.path());
    let worker = updated["members"].as_array_mut().unwrap().iter_mut().find(|m| m["id"] == "member").unwrap();
    worker["state"] = json!("idle");
    let reopened = snapshot(&history, "member");
    assert_ne!(reopened["revision"], updated["revision"]);
    updated["revision"] = reopened["revision"].clone();
    assert_eq!(reopened, updated);
    assert_eq!(snapshot(&history, "lead"), updated);
    assert!(history.snapshot("lead", updated["revision"].as_str(), None).is_none());
    let empty = json!({ "root": null, "revision": "", "channels": [], "members": [], "posts": [], "runs": [] });
    assert_eq!(snapshot(&history, "unrelated"), empty);
    assert!(history.snapshot("unrelated", Some(""), None).is_none());
    assert_eq!(snapshot(&history, "unknown"), empty);
}

#[test]
fn jam_snapshot_updates_after_run_only_save_and_defaults_to_the_newest_without_a_live_run() {
    use crate::{USER, graph::{Roots, load_source}, run::{Control, Run}};

    let (_dir, app) = Fixture::temporary();
    let root = app.open();
    let boards = app.boards();
    let runs = app.runs();
    let loaded = load_source("[[node]]\nid='work'\nprompt='Do the work'\noutcomes=['ok']", &Roots::default(), Default::default()).unwrap();
    let mut older = Run::new("older", loaded.clone(), 1);
    older.start();
    let mut newest = Run::new("newest", loaded, 1);
    newest.control(Control::Cancel, USER);
    for run in [&older, &newest] {
        runs.save(&root, run).unwrap();
        boards.index_run(&root, &run.id, "Work", run.status.as_str()).unwrap();
    }

    let snapshot = |known: Option<&str>, detail: Option<&str>| app.snapshot("lead", known, detail);
    let initial = snapshot(None, None).unwrap();
    assert_eq!(initial["runs"][0]["id"], "newest");
    assert_eq!(initial["runs"][0]["detailed"], false);
    assert_eq!(initial["runs"][1]["id"], "older");
    assert_eq!(initial["runs"][1]["detailed"], true);
    let revision = initial["revision"].as_str().unwrap();
    assert!(snapshot(Some(revision), None).is_none());

    assert!(older.set_waiting("work", Some("host capacity")));
    assert!(runs.save(&root, &older).unwrap());
    let updated = snapshot(Some(revision), None).unwrap();
    let board_prefix = revision.rsplit_once(':').unwrap().0;
    assert_eq!(updated["revision"], format!("{board_prefix}:{}", runs.revision(&root)));
    assert_eq!(updated["runs"][1]["nodes"][0]["detail"], "Waiting for host capacity");
    assert!(snapshot(updated["revision"].as_str(), None).is_none());

    older.started("work", "worker", None, None);
    older.done("work", "ok", "Work completed", Vec::new()).unwrap();
    older.ended("work");
    runs.save(&root, &older).unwrap();
    boards.index_run(&root, &older.id, "Work", older.status.as_str()).unwrap();
    let default = snapshot(updated["revision"].as_str(), None).unwrap();
    assert_eq!(default["runs"][0]["id"], "newest");
    assert_eq!(default["runs"][0]["detailed"], true);
    assert_eq!(default["runs"][1], json!({
        "id": "older", "title": "Work", "state": "finished", "outcome": "ok",
        "openIncidents": 0, "detailed": false,
    }));

    let requested = snapshot(None, Some("older")).unwrap();
    assert_eq!(requested["runs"][0], default["runs"][0]);
    assert_eq!(requested["runs"][1]["id"], "older");
    assert_eq!(requested["runs"][1]["detailed"], true);
    assert_eq!(requested["runs"][1]["nodes"][0]["detail"], "ok — Work completed");
    
}
