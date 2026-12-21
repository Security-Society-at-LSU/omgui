use super::*;

#[cfg(unix)]
#[tokio::test]
async fn configured_root_alias_allows_unique_native_project_and_skips_linked_projects() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().canonicalize().unwrap();
    let mut config = SessionConfig { cwd: cwd.clone(), ..Default::default() };
    config.env.insert("CLAUDE_CONFIG_DIR".into(), "alias".into());
    let projects = cwd.join("relocated-projects");
    std::fs::create_dir(&projects).unwrap();
    std::fs::create_dir(cwd.join("config")).unwrap();
    symlink(&projects, cwd.join("config/projects")).unwrap();
    symlink(cwd.join("config"), cwd.join("alias")).unwrap();
    let id = Uuid::new_v4();
    let file = format!("{id}.jsonl");
    let project = |dir: PathBuf| {
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(&file), "").unwrap();
        dir
    };
    symlink(project(cwd.join("outside")), projects.join("linked")).unwrap();
    assert!(native_path(&config, id, Artifact::Transcript).await.is_none());
    let unique = project(projects.join("long-name-alias"));
    assert_eq!(native_path(&config, id, Artifact::Transcript).await, Some(unique.join(&file)));
    project(projects.join("second-alias"));
    assert!(native_path(&config, id, Artifact::Transcript).await.is_none());
}

#[tokio::test]
async fn resume_audit_accepts_a_line_at_the_read_boundary_and_skips_a_partial_append() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("transcript.jsonl");
    let earlier = b"{\"type\":\"summary\"}\n";
    let recent = b"{\"type\":\"user\",\"uuid\":\"known\",\"message\":{\"content\":\"hi\"}}\n\
                       {\"type\":\"assistant\",\"uuid\":\"extra\",\"message\":{\"content\":\"reply\"}}\n";
    let id = Uuid::new_v4();
    let known = HashSet::from(["known"]);
    let content = [earlier.as_slice(), recent.as_slice()].concat();
    tokio::fs::write(&path, &content).await.unwrap();
    let boundary = recent.len() as u64;
    for length in [boundary, boundary + 1, boundary - 1] {
        let (tail, clipped) = read_tail(&path, length).await.unwrap();
        let audit = scan(&tail, clipped, id, &known, None);
        assert_eq!([audit.anchored, audit.unseen], [length >= boundary; 2]);
    }

    let incomplete = [content.as_slice(), b"{\"type\":\"user\""].concat();
    tokio::fs::write(&path, incomplete).await.unwrap();
    let (tail, clipped) = read_tail(&path, TAIL_BYTES).await.unwrap();
    assert!(!scan(&tail, clipped, id, &known, None).unseen);
}

#[test]
fn trailing_aborts_resume_at_the_last_kept_message() {
    use serde_json::json;
    let id = Uuid::new_v4();
    let session = id.to_string();
    let user = |uuid: &str, content: Value| json!({"type":"user","uuid":uuid,"sessionId":session,"message":{"content":content}});
    let kept = user("kept", json!("hi"));
    let stop = user("stop", json!(STOP));
    let denial = user("denial", json!([{"type":"tool_result","is_error":true,"content":DENIAL}]));
    let blocks = user("stop", json!([{"type":"text","text":TOOL_STOP},{"type":"text","text":STOP}]));
    let synthetic = json!({"type":"assistant","uuid":"failed","sessionId":session,"message":{"model":"<synthetic>","content":[]}});
    let known = HashSet::new();
    let trim = |rows: &[&Value]| {
        let tail: String = rows.iter().map(|row| format!("{row}\n")).collect();
        scan(tail.as_bytes(), false, id, &known, None).trim
    };
    assert_eq!(trim(&[&kept, &stop]).as_deref(), Some("kept"));
    for ending in [user("stop", json!(TOOL_STOP)), blocks] {
        assert_eq!(trim(&[&kept, &denial, &ending]).as_deref(), Some("kept"));
    }
    assert_eq!(trim(&[&stop]), None);
    assert_eq!(trim(&[&kept, &denial]), None);
    assert_eq!(trim(&[&kept, &synthetic]), None);
}
