use super::*;
use crate::{graph::NodeKind, run::{NodeState, Source}};

impl Fixture {
    fn project_file(&self, name: &str, text: &str) {
        file(self.host.borrow().cwd.join(".omp").join(name), text);
    }

    fn run_project(&self, name: &str) {
        self.command(&format!("jammin {name}"));
    }

    fn edit_source(&self, kind: &str, run: &str, source: &str) -> Value {
        self.library(ROOT, json!({"kind":kind, "run":run, "source":source})).unwrap()
    }

    fn child(&self, path: &str, previous: Option<&str>) -> String {
        while !self.host.borrow().queue.is_empty() {
            assert_eq!(self.admit(true), "launched");
        }
        let node = self.latest().nodes.into_iter().find(|node| node.path == path).unwrap();
        assert_eq!(node.state, NodeState::Running);
        let worker = node.session.unwrap();
        assert_ne!(Some(worker.as_str()), previous);
        worker
    }

    fn check_launch(&self, worker: &str, model: &str, effort: &str, prompt: &str, count: usize) {
        let host = self.host.borrow();
        let index = worker.strip_prefix("worker-").unwrap().parse::<usize>().unwrap() - 1;
        let args = &host.launches[index];
        assert_eq!(args["model"], model);
        assert_eq!(args["effort"], effort);
        assert!(args["task"].as_str().unwrap().starts_with(prompt));
        assert_eq!(host.launches.iter().filter(|args| args["task"].as_str().unwrap().starts_with(prompt)).count(), count);
    }
}

#[test]
fn folder_jam_agents_come_from_its_agents_folder() {
    let (_dir, test) = Fixture::with_board("tools");
    test.project_file("jams/fix/fix.jam", "[[node]]\nid = 'worker'\nagent = 'fixer'\nprompt = 'Fix the build.'\noutcomes = ['ok']\n");
    test.project_file("jams/fix/agents/fixer.md", "---\nname: fixer\n---\nBundled fixer instructions.\n");
    test.run_project("fix");
    test.child("worker", None);
    assert!(test.host.borrow().launches.iter().any(|args| {
        let prompt = args["task"].as_str().unwrap();
        prompt.contains("Bundled fixer instructions.") && prompt.contains("Fix the build.")
    }));
}

fn save_jams(test: &Fixture, parent: &str) {
    test.project_file("jams/pipeline/pipeline.jam", parent);
    let child = format!("[interface]\noutcomes = ['ok']\n{}agent = 'test-folder-scope-reviewer'\n",
        source::agent("review", "Review the nested graph.", &["ok"]));
    test.project_file("jams/component/component.jam", &child);
}

fn bundle_agent(test: &Fixture, dir: &str, model: &str, effort: &str, body: &str) {
    test.project_file(&format!("{dir}/agents/test-folder-scope-reviewer.md"), &format!(
        "---\nname: test-folder-scope-reviewer\nmodel: {model}\nthinkingLevel: {effort}\n---\n{body}\n"
    ));
}

#[test]
fn nested_jam_launches_an_agent_defined_only_by_the_child() {
    let (_dir, test) = Fixture::with_board("ask");
    let parent = instance("nested", "component");
    save_jams(&test, &parent);
    bundle_agent(&test, "jams/component", "test/component", "high", "Component-only instructions.");
    test.run_project("pipeline");
    test.child("nested/review", None);
    assert!(test.host.borrow().launches.iter().any(|args| {
        args["task"].as_str().unwrap().starts_with("Component-only instructions.\n\nReview the nested graph.")
    }));

    let run = test.latest();
    let edited = format!("description = 'Revised pipeline'\n{parent}");
    assert!(test.edit_source("validate", &run.id, &edited).as_array().unwrap().is_empty());
    test.edit_source("apply", &run.id, &edited);
    assert_eq!(test.latest().loaded.top().description, "Revised pipeline");
}

#[test]
fn nested_jam_collision_uses_each_owning_folder_before_and_after_restore() {
    let (_dir, test) = Fixture::with_board("ask");
    let parent = instance("nested", "component") + &source::agent("review", "Review the top graph.", &["ok"])
        + "agent = 'test-folder-scope-reviewer'\n";
    save_jams(&test, &parent);
    bundle_agent(&test, ".", "test/project", "low", "Project instructions.");
    bundle_agent(&test, "jams/pipeline", "test/pipeline", "medium", "Pipeline instructions.");
    bundle_agent(&test, "jams/component", "test/component", "high", "Component instructions.");
    test.run_project("pipeline");
    let mut previous = [None::<String>, None];
    for launch in 1..=2 {
        for (previous, (path, model, effort, prompt)) in previous.iter_mut().zip([
            ("review", "test/pipeline", "medium", "Pipeline instructions.\n\nReview the top graph."),
            ("nested/review", "test/component", "high", "Component instructions.\n\nReview the nested graph."),
        ]) {
            let worker = test.child(path, previous.as_deref());
            let run = test.latest();
            let row = run.node_at(path);
            let graph = run.scope_graph(&row.instance).unwrap();
            let node = graph.nodes.iter().find(|node| node.id == row.node).unwrap();
            let NodeKind::Agent(agent) = &node.kind else { panic!("expected an agent node") };
            assert_eq!(run.effective_model(graph, agent, None), Some((model, Source::Agent)));
            assert_eq!(run.effective_effort(graph, agent, None), Some((effort, Source::Agent)));

            test.check_launch(&worker, model, effort, prompt, launch);
            *previous = Some(worker);
        }
        if launch == 1 {
            test.reopen();
        }
    }
}

#[test]
fn retained_worker_restart_keeps_original_bundle_role() {
    let (_dir, test) = Fixture::with_board("ask");
    let parent = |bundle| instance("nested", bundle);
    test.project_file("jams/pipeline/pipeline.jam", &parent("a"));
    for (bundle, model, effort, body, prompt) in [
        ("a", "test/a", "high", "Bundle A instructions.", "Review bundle A."),
        ("b", "test/b", "low", "Bundle B instructions.", "Review bundle B."),
    ] {
        let source = [
            "[interface]\noutcomes = ['ok']\n".into(),
            source::agent("prepare", "Prepare the review.", &["ready"]),
            source::agent("review", prompt, &["ok"]) + "agent = 'test-folder-scope-reviewer'\n",
            source::edge("prepare", "ready", "review"),
            source::edge("review", "ok", "review") + "max_visits = 1\n",
        ].concat();
        let dir = format!("jams/{bundle}");
        test.project_file(&format!("{dir}/{bundle}.jam"), &source);
        bundle_agent(&test, &dir, model, effort, body);
    }
    test.run_project("pipeline");
    let prepare = test.child("nested/prepare", None);
    test.done(&prepare, "ready");
    let path = "nested/review";
    let previous = test.child(path, None);
    let run = test.latest();
    let original = run.node_at(path);
    test.edit_source("apply", &run.id, &parent("b"));
    let edited = test.latest();
    assert_eq!(edited.node_at(path), original);
    assert_eq!(original.state, NodeState::Running);
    assert_eq!(original.session.as_deref(), Some(previous.as_str()));

    test.reopen();
    let worker = test.child(path, Some(&previous));
    let restored = test.latest();
    let retained = restored.node_at(path);
    assert_eq!(retained.visits, original.visits);
    test.check_launch(&worker, "test/a", "high", "Bundle A instructions.\n\nReview bundle A.", 2);

    test.done(&worker, "ok");
    let worker = test.child("nested/review@2", None);
    test.check_launch(&worker, "test/b", "low", "Bundle B instructions.\n\nReview bundle B.", 1);
}
