use super::*;
use super::super::tests::{Fixture, file};
use crate::run::NodeState;
use serde_json::{Value, json};

const SESSION: &str = "saved-session";
const GRAPH: &str = "# Preserve exact comments, quotes, and whitespace.\n[[node]]\nid = 'check_route'\nrun = ['touch', 'unapproved']\noutcomes = ['pass', 'fail']\n\n[[node]]\nid = 'receipt'\nrun = ['printf', 'receipt']\noutcomes = ['pass']\n\n[[edge]]\nfrom = 'check_route'\non = 'pass'\nto = 'receipt'\n";

fn project() -> (tempfile::TempDir, Fixture) {
    let (dir, app) = Fixture::temporary();
    let cwd = dir.path().join("project");
    fs::create_dir(&cwd).unwrap();
    app.host.borrow_mut().cwd = cwd;
    app.host.borrow_mut().overrides = json!({"project_dir":"workflows"});
    (dir, app)
}

impl Fixture {
    fn put(&self, relative: &str, source: &str) -> PathBuf {
        file(self.host.borrow().cwd.join("workflows").join(relative), source)
    }

    fn call(&self, request: Value) -> Result<Value, String> {
        self.library(SESSION, request)
    }
}

#[test]
fn jam_library_opens_and_saves_an_exact_project_copy_without_a_board() {
    let (dir, project) = project();
    let source = GRAPH.replace('\n', "\r\n");
    let original = project.put("routes.toml", &source);
    file(dir.path().join("jams/global.toml"), GRAPH);

    assert_eq!(project.call(json!({"kind": "list"})).unwrap(), json!({"names": ["routes"]}));
    assert!(project.call(json!({"kind": "open", "name": "global"})).is_err());
    assert_eq!(project.call(json!({"kind": "open", "name": "routes"})).unwrap()["source"], source.as_str());
    let edited = source.replace("on = 'pass'", "on = 'fail'");
    assert!(project.call(json!({"kind": "save", "from": "routes", "name": "broken", "source": edited.replace("to = 'receipt'", "to = 'absent'")})).is_err());
    assert!(!original.with_file_name("broken.toml").exists());
    assert_eq!(project.call(json!({"kind": "save", "from": "routes", "name": "fallback", "source": edited})).unwrap()["names"], json!(["fallback", "routes"]));
    assert_eq!(project.call(json!({"kind": "open", "name": "fallback"})).unwrap()["source"], edited.as_str());
    assert!(project.call(json!({"kind": "save", "from": "fallback", "name": "routes", "source": edited})).is_err());
    assert_eq!(fs::read_to_string(original).unwrap(), source);
    assert!(!project.boards().exists(SESSION));
    assert!(!dir.path().join("project").join("unapproved").exists());
}

#[test]
fn jam_library_only_runs_current_source_and_keeps_ask_first_and_the_live_run() {
    let (dir, project) = project();
    let saved = project.put("routes.toml", GRAPH);
    let old = project.call(json!({"kind": "open", "name": "routes"})).unwrap()["source"].clone();
    let current = GRAPH.replace("on = 'pass'", "on = 'fail'");
    fs::write(saved, &current).unwrap();
    let refused = project.call(json!({"kind": "run", "name": "routes", "source": old})).unwrap_err();
    assert!(refused.contains("Reopen"), "{refused}");
    assert!(!project.boards().exists(SESSION));

    project.call(json!({"kind": "run", "name": "routes", "source": current})).unwrap();
    let boards = project.boards();
    let board = boards.load(SESSION).unwrap();
    let id = &board.live_run().unwrap().id;
    let run = project.runs().load(SESSION, id).unwrap();
    assert_eq!(run.nodes[0].state, NodeState::Held);
    assert_eq!(run.loaded.top().edges[0].on, "fail");
    assert!(board.approved.is_empty());
    let refused = project.call(json!({"kind": "run", "name": "routes", "source": current})).unwrap_err();
    assert!(refused.contains("already live"), "{refused}");
    assert_eq!(&boards.load(SESSION).unwrap().live_run().unwrap().id, id);
    assert!(!dir.path().join("project").join("unapproved").exists());
}

#[test]
fn jam_library_copies_bundle_assets_and_validates_at_the_new_location() {
    let (dir, project) = project();
    let main = "# bundle\nargs = { target = 'required' }\n[[node]]\nid = 'check_route'\ngraph = 'child'\n";
    let child = "[interface]\noutcomes = ['pass']\n[[node]]\nid = 'check'\nrun = ['script.sh']\noutcomes = ['pass']\n";
    let original = project.put("routes/routes.jam", main);
    project.put("routes/child.jam", child);
    project.put("routes/script.sh", "printf 'hello'\n");
    project.put("routes.toml", GRAPH);
    assert_eq!(project.call(json!({"kind": "open", "name": "routes"})).unwrap()["source"], main);
    let edited = main.replace("# bundle", "# copy");
    project.call(json!({"kind": "save", "from": "routes", "name": "copy", "source": edited})).unwrap();
    let jams = original.parent().unwrap().parent().unwrap();
    assert_eq!(fs::read_to_string(jams.join("copy/copy.jam")).unwrap(), edited);
    assert_eq!(fs::read_to_string(jams.join("copy/child.jam")).unwrap(), child);
    assert_eq!(fs::read_to_string(jams.join("copy/script.sh")).unwrap(), "printf 'hello'\n");
    assert!(!jams.join("copy/routes.jam").exists());
    assert_eq!(fs::read_to_string(&original).unwrap(), main);

    file(dir.path().join("jams/fallback.toml"), child);
    let recursive = edited.replace("graph = 'child'", "graph = 'fallback'");
    let error = project.call(json!({"kind": "save", "from": "routes", "name": "fallback", "source": recursive})).unwrap_err();
    assert!(error.contains("recursive inclusion"), "{error}");
    assert!(!jams.join("fallback").exists());
}

#[test]
fn jam_library_does_not_clobber_an_entry_created_during_validation() {
    let (_dir, project) = project();
    let changed = GRAPH.replace("on = 'pass'", "on = 'fail'");
    for (input, name, output, bundled) in [
        ("routes.toml", "copy", "copy.toml", false),
        ("bundled/bundled.jam", "raced", "raced/raced.jam", true),
    ] {
        let original = project.put(input, GRAPH);
        let dir = project.host.borrow().cwd.join("workflows");
        let error = folder::save_source_as(&changed, &original, &dir, name, |entry| {
            if bundled { fs::remove_dir(entry).unwrap(); }
            fs::write(entry, GRAPH).unwrap();
            Ok(())
        }).unwrap_err();
        assert!(error.contains(Path::new(output).file_name().unwrap().to_str().unwrap()), "{error}");
        assert_eq!(fs::read_to_string(dir.join(output)).unwrap(), GRAPH);
    }
}

#[cfg(unix)]
#[test]
fn jam_library_rejects_traversal_and_external_symlinks() {
    use std::os::unix::fs::symlink;

    let (dir, project) = project();
    let original = project.put("routes.toml", GRAPH);
    let jams = original.parent().unwrap();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let foreign = outside.join("alias.toml");
    fs::write(&foreign, GRAPH).unwrap();
    symlink(&foreign, jams.join("alias.toml")).unwrap();
    symlink(&outside, jams.join("external")).unwrap();
    assert_eq!(project.call(json!({"kind": "list"})).unwrap()["names"], json!(["routes"]));
    assert!(project.call(json!({"kind": "open", "name": "alias"})).is_err());
    for name in ["../escaped", "external/created", "alias", "external"] {
        assert!(project.call(json!({"kind": "save", "from": "routes", "name": name, "source": GRAPH})).is_err(), "{name}");
    }
    assert_eq!(fs::read_to_string(foreign).unwrap(), GRAPH);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert!(!dir.path().join("project").join("escaped.toml").exists());

    fs::rename(jams, dir.path().join("project").join("moved")).unwrap();
    symlink(&outside, jams).unwrap();
    assert!(project.call(json!({"kind": "list"})).is_err());
}
