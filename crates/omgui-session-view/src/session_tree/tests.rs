use super::*;

fn info(id: &str, parent: Option<(&str, u64)>, turns: &[(u64, u64, &str)]) -> TreeSessionInfo {
    TreeSessionInfo {
        id: id.into(),
        parent: parent.map(|(p, _)| p.into()),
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
    }
}

fn outline(family: Vec<TreeSessionInfo>, current: &str) -> Vec<String> {
    let tree = project_session_tree(family, current, str::to_owned);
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
    child.delegated = true;
    let fork = info("fork", Some(("parent", 1)), &[]);
    assert_eq!(
        outline(vec![parent, child, fork], "parent"),
        ["S parent*", "  S child", "  T first", "  F first", "    S fork"]
    );
}

#[test]
fn forks_hang_under_their_turns_and_cycles_become_roots() {
    let root = || info("root", None, &[(10, 1, "one"), (20, 5, "two"), (30, 9, "three")]);
    let cases: [(Vec<TreeSessionInfo>, &str, &[&str]); 3] = [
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
fn collect_family_ids_breaks_cycles_and_marks_parents() {
    let links = HashMap::from([
        ("root", (None, None)),
        ("child", (Some("root"), Some(5))),
        ("grandchild", (Some("child"), Some(8))),
        ("other", (None, None)),
    ]);
    let (mut family, parents) = collect_family_ids(&links, "grandchild");
    family.sort();
    assert_eq!(family, ["child", "grandchild", "root"]);
    assert!(parents.contains("root"));
    assert!(parents.contains("child"));
    assert!(!parents.contains("grandchild"));
    assert!(!family.contains(&"other".to_owned()));

    let cycle = HashMap::from([("a", (Some("b"), None)), ("b", (Some("a"), None))]);
    let (mut cyc_family, _) = collect_family_ids(&cycle, "a");
    cyc_family.sort();
    assert_eq!(cyc_family, ["a", "b"]);
}

#[test]
fn project_session_tree_marks_current_path_and_turn_ids() {
    let mut parent = info("root", None, &[(10, 1, "hello")]);
    parent.title = "Main chat".into();
    parent.harness = Some("omp".into());
    let mut child = info("fork", Some(("root", 1)), &[(20, 2, "branch")]);
    child.title = "Forked".into();
    child.harness = Some("omp".into());
    let snap = project_session_tree(vec![parent, child], "fork", |id| id.to_owned());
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
