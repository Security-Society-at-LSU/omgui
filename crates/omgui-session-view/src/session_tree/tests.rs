use super::*;

type Fixture = (Option<String>, TreeSessionInfo);

fn info(id: &str, parent: Option<(&str, u64)>, turns: &[(u64, u64, &str)]) -> Fixture {
    let session = TreeSessionInfo {
        id: id.into(),
        forked_at: parent.map(|(_, at)| at),
        title: String::new(),
        harness: None,
        delegated: false,
        turns: turns
            .iter()
            .map(|&(node_id, seq, prompt)| TreeTurn {
                node_id,
                seq,
                prompt: prompt.to_owned(),
            })
            .collect(),
    };
    (parent.map(|(p, _)| p.into()), session)
}

fn project(family: Vec<Fixture>, current: &str) -> SessionTreeSnapshot {
    let graph = if family.iter().any(|(_, info)| info.id == current) {
        let links = family.iter().map(|(parent, info)| (info.id.as_str(), parent.as_deref()));
        session_family(links, current)
    } else {
        let order = family.iter().map(|(parent, info)| {
            let edge = family.iter().position(|(_, candidate)| parent.as_ref() == Some(&candidate.id));
            (info.id.clone(), edge)
        }).collect();
        Family { order, selected: 0 }
    };
    let mut sessions: HashMap<_, _> = family.into_iter().map(|(_, info)| (info.id.clone(), info)).collect();
    graph.load(|id, _| Ok::<_, ()>(sessions.remove(&id).unwrap())).unwrap().project(current, str::to_owned)
}

fn outline(family: Vec<Fixture>, current: &str) -> Vec<String> {
    let tree = project(family, current);
    tree.rows.into_iter().map(|row| {
        let body = match row.kind {
            SessionTreeRowKind::Session => {
                let mark = if row.is_current { "*" } else if row.on_path { "+" } else { "" };
                format!("S {}{mark}", row.session_id)
            }
            SessionTreeRowKind::ForkPoint => format!("F {}", row.label),
            SessionTreeRowKind::Turn => format!("T {}", row.label),
        };
        format!("{}{body}", "  ".repeat(usize::from(row.depth)))
    }).collect()
}

#[test]
fn delegated_children_appear_directly_under_the_parent_session() {
    let parent = info("parent", None, &[(10, 1, "first")]);
    let mut child = info("child", Some(("parent", 0)), &[]);
    child.1.delegated = true;
    let fork = info("fork", Some(("parent", 1)), &[]);
    assert_eq!(
        outline(vec![parent, child, fork], "parent"),
        ["S parent*", "  S child", "  T first", "  F first", "    S fork"]
    );
}

#[test]
fn forks_hang_under_their_turns_and_cycles_become_roots() {
    let root = || info("root", None, &[(10, 1, "one"), (20, 5, "two"), (30, 9, "three")]);
    let cases: [(Vec<Fixture>, &str, &[&str]); 3] = [
        (
            vec![info("b", Some(("root", 9)), &[]), root(), info("x", Some(("root", 5)), &[])],
            "root",
            &["S root*", "  T one", "  T two", "  F two", "    S x", "  T three", "  F three", "    S b"],
        ),
        (
            vec![info("root", None, &[(10, 4, "one")]), info("a", Some(("root", 2)), &[])],
            "root",
            &["S root*", "  F at #2", "    S a", "  T one"],
        ),
        (
            vec![
                info("child", Some(("a", 1)), &[]),
                info("a", Some(("b", 1)), &[]),
                info("b", Some(("a", 1)), &[]),
                info("d", Some(("d", 1)), &[]),
            ],
            "x",
            &["S child", "S a", "S b", "S d"],
        ),
    ];
    for (family, current, want) in cases {
        assert_eq!(outline(family, current), want);
    }
}

#[test]
fn session_family_breaks_cycles_and_retains_parent_edges() {
    let links = [("root", None), ("child", Some("root")), ("grandchild", Some("child")), ("other", None)];
    let family = session_family(links, "grandchild");
    assert_eq!(family.order, [("root".to_owned(), None), ("child".to_owned(), Some(0)), ("grandchild".to_owned(), Some(1))]);

    let broken = [("solo", Some("missing")), ("other", Some("missing"))];
    assert_eq!(session_family(broken, "solo").order, [("solo".to_owned(), None)]);

    let cycle = session_family([("a", Some("b")), ("b", Some("a"))], "a");
    assert_eq!(cycle.order, [("b".to_owned(), Some(1)), ("a".to_owned(), Some(0))]);
}

#[test]
fn unreadable_members_only_disconnect_their_own_branches() {
    let links = [("a", Some("b")), ("b", Some("c")), ("c", Some("a")), ("orphan", Some("b"))];
    let load = |selected: &str| session_family(links, selected).load(|id, _| {
        if id == "b" { return Err("unreadable"); }
        let mut row = info(&id, None, &[]).1;
        row.delegated = true;
        Ok(row)
    });
    assert_eq!(load("b").err(), Some("unreadable"));
    for selected in ["a", "c"] {
        let tree = load(selected).unwrap().project(selected, str::to_owned);
        let rows = tree.rows.iter().map(|r| (r.session_id.as_str(), r.depth, r.on_path)).collect::<Vec<_>>();
        assert_eq!(rows, [("a", 0, true), ("c", 1, selected == "c")]);
    }
    let isolated = load("orphan").unwrap().project("orphan", str::to_owned);
    assert_eq!(isolated.rows.len(), 1);
    assert!(isolated.rows[0].is_current);
}

#[test]
fn only_selected_sessions_and_parents_of_real_forks_request_turn_history() {
    let links = [("parent", None), ("child", Some("parent")), ("peer", Some("parent"))];
    for delegated in [true, false] {
        let mut reads = Vec::new();
        session_family(links, "child").load(|id, needs_turns| {
            if needs_turns { reads.push(id.clone()); }
            let mut row = info(&id, None, &[]).1;
            row.delegated = id == "child" || id == "peer" && delegated;
            Ok::<_, ()>(row)
        }).unwrap();
        if delegated { assert_eq!(reads, ["child"]); }
        else { assert_eq!(reads, ["child", "parent"]); }
    }
}

#[test]
fn project_session_tree_marks_current_path_and_turn_ids() {
    let mut parent = info("root", None, &[(10, 1, "hello")]);
    parent.1.title = "Main chat".into();
    parent.1.harness = Some("omp".into());
    let mut child = info("fork", Some(("root", 1)), &[(20, 2, "branch")]);
    child.1.title = "Forked".into();
    child.1.harness = Some("omp".into());
    let snap = project(vec![parent, child], "fork");
    assert_eq!(snap.current_id, "fork");
    assert_eq!(snap.rows.len(), 4);
    assert!(snap.rows[0].on_path && !snap.rows[0].is_current && snap.rows[0].has_children);
    assert_eq!(snap.rows[0].harness.as_deref(), Some("omp"));
    assert_eq!(snap.rows[0].label, "Main chat");
    assert_eq!(snap.rows[1].kind, SessionTreeRowKind::ForkPoint);
    assert_eq!(snap.rows[1].row_id, "fork:root:1");
    assert!(snap.rows[1].has_children && snap.rows[1].harness.is_none());
    assert_eq!(snap.rows[1].turn_node_id, Some(10));
    assert!(snap.rows[2].is_current && snap.rows[2].on_path);
    assert_eq!(snap.rows[3].kind, SessionTreeRowKind::Turn);
    assert_eq!(snap.rows[3].turn_node_id, Some(20));
    assert!(!snap.rows[3].has_children);
    assert!(snap.rows[2].has_children);
}

#[test]
fn forks_at_different_revisions_of_one_turn_share_a_single_marker() {
    let family = vec![
        info("root", None, &[(10, 1, "one"), (20, 5, "two")]),
        info("later", Some(("root", 4)), &[]),
        info("earlier", Some(("root", 2)), &[]),
    ];
    assert_eq!(outline(family, "root"), ["S root*", "  T one", "  F one", "    S earlier", "    S later", "  T two"]);
}
