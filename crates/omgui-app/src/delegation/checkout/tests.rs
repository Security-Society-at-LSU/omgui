use super::*;
use omgui_fs::testing::fixture_tree;

const UNAVAILABLE: &str = "cwd_repository_unavailable";

fn init(path: &Path) -> PathBuf {
    let path = fixture_tree(path.to_owned());
    git(&path, &["init", "-q", "--template="], None).unwrap();
    path
}

fn commit(path: &Path) {
    git(path, &["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgSign=false", "commit", "-q", "--allow-empty", "-m", "init"], None).unwrap();
}

#[cfg(unix)]
fn link(link: &Path, target: &Path) { std::os::unix::fs::symlink(target, link).unwrap(); }

#[cfg(windows)]
fn link(link: &Path, target: &Path) {
    assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).status().unwrap().success());
}

fn chosen(source: &Path, path: &Path) -> Result<PathBuf, &'static str> {
    Checkout::resolve(source, path, false).map(|checkout| checkout.cwd)
}

#[test]
fn a_session_outside_git_reaches_only_folders_inside_its_own() {
    let temp = tempfile::tempdir().unwrap();
    let folder = fixture_tree(temp.path().join("folder"));
    let repository = init(&folder.join("site"));
    let source = fixture_tree(repository.join("src"));
    let plain = fixture_tree(folder.join("notes/deep"));
    for path in [&folder, &repository, &source, &plain] {
        assert_eq!(chosen(&folder, path), Ok(directory(path).unwrap()));
    }
    assert_eq!(chosen(&folder, &repository.join("../notes/deep")), Ok(directory(&plain).unwrap()));

    let sibling = init(&temp.path().join("folder-two"));
    link(&folder.join("escape"), &sibling);
    link(&folder.join("inside"), &repository);
    fixture_tree(plain.join(".agents/rules"));
    fixture_tree(repository.join(".git/hooks"));
    for path in [temp.path().to_owned(), sibling, folder.join("../folder-two"), folder.join("escape"),
        repository.join(".git"), repository.join(".git/hooks"), plain.join(".agents/rules")] {
        assert_eq!(chosen(&folder, &path), Err(OUTSIDE_FOLDER), "{}", path.display());
    }
    assert_eq!(chosen(&folder, &folder.join("inside")), Ok(directory(&repository).unwrap()));
    assert_eq!(Checkout::resolve(&folder, &repository, true), Err(UNAVAILABLE));
}

#[test]
fn a_repository_git_cannot_open_is_not_treated_as_a_plain_folder() {
    let temp = tempfile::tempdir().unwrap();
    for (name, pointer) in [("damaged", None), ("dangling", Some("gitdir: missing"))] {
        let folder = fixture_tree(temp.path().join(name));
        match pointer {
            Some(pointer) => std::fs::write(folder.join(".git"), pointer).unwrap(),
            None => { fixture_tree(folder.join(".git")); }
        }
        let nested = init(&folder.join("work/site"));
        assert_eq!(chosen(&folder, &nested), Err(UNAVAILABLE), "{name}");
        assert_eq!(chosen(&folder.join("work"), &nested), Err(UNAVAILABLE), "{name}");
    }
    let config = init(&temp.path().join("config"));
    std::fs::write(config.join(".git/config"), "[broken").unwrap();
    assert_eq!(chosen(&config, &config), Err(UNAVAILABLE));
    assert!(!outside_git(temp.path(), "worktree_unavailable: program not found"));
}

#[test]
fn a_folder_that_changes_before_launch_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let folder = fixture_tree(temp.path().join("folder"));
    let outside = fixture_tree(temp.path().join("outside"));
    let nested = fixture_tree(folder.join("nested"));
    let checkout = Checkout::resolve(&folder, &nested, false).unwrap();
    assert_eq!(checkout.verify(), Ok(()));
    std::fs::rename(&nested, folder.join("moved")).unwrap();
    assert_eq!(checkout.verify(), Err("cwd_changed"));
    link(&nested, &outside);
    assert_eq!(checkout.verify(), Err("cwd_changed"));

    let moved = Checkout::resolve(&folder, &folder.join("moved"), false).unwrap();
    init(&folder);
    assert_eq!(moved.verify(), Err("cwd_changed"));
}

#[test]
fn a_session_in_a_repository_keeps_to_that_repository_and_its_worktrees() {
    let temp = tempfile::tempdir().unwrap();
    let repository = init(&temp.path().join("repository"));
    commit(&repository);
    let source = fixture_tree(repository.join("src"));
    let worktree = temp.path().join("worktree");
    git(&repository, &["worktree", "add", "-q", "--detach", "--"], Some(&worktree)).unwrap();
    for path in [&repository, &source, &worktree] {
        assert_eq!(chosen(&source, path), Ok(directory(path).unwrap()));
    }
    let nested = init(&repository.join("nested"));
    let sibling = init(&temp.path().join("sibling"));
    for path in [nested, sibling, temp.path().to_owned(), repository.join(".git")] {
        assert_eq!(chosen(&repository, &path), Err(OUTSIDE), "{}", path.display());
    }
    assert_eq!(Checkout::resolve(&repository, &source, true), Err(OUTSIDE));
    assert!(Checkout::resolve(&repository, &worktree, true).is_ok());
}
