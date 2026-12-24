use super::node_identity_problem;

const DATA_DIR: &str = "OMGUI_TEST_IDENTITY_DATA";

#[tokio::test]
async fn a_damaged_node_key_is_explained_kept_and_usable_once_repaired() {
    let Some(data) = std::env::var_os(DATA_DIR) else {
        let data = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "maintenance::tests::a_damaged_node_key_is_explained_kept_and_usable_once_repaired", "--nocapture"])
            .env(DATA_DIR, data.path()).env("OMGUI_NODE_KEY_STORE", "file")
            .output().unwrap();
        let output = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && output.contains("1 passed"), "{output}{}", String::from_utf8_lossy(&child.stderr));
        return;
    };
    let data = std::path::PathBuf::from(data);
    let key = data.join("node.key");
    let problem = async || node_identity_problem(data.to_str().unwrap().to_owned()).await.unwrap();

    std::fs::write(&key, "damaged").unwrap();
    assert!(problem().await.is_some_and(|reason| reason.contains("7 bytes, expected 32")));
    assert_eq!(std::fs::read(&key).unwrap(), b"damaged", "a damaged key is never replaced");

    std::fs::write(&key, [7; 32]).unwrap();
    assert_eq!(problem().await, None, "Try Again works once the key is repaired");
    assert_eq!(std::fs::read(&key).unwrap(), [7; 32]);
}
