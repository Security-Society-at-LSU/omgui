use super::Op;
use crate::wire::WireEntry;
use std::io;
use std::path::{Component, Path};

#[path = "../../platform/mod.rs"]
mod platform;

#[derive(Debug)]
pub(super) enum FsError {
    Outside,
    Link,
    IsDir,
    NotFile,
    NameRequired,
    Io(io::Error),
}

impl From<io::Error> for FsError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl FsError {
    pub(super) fn format_resolve(&self, path: &str) -> String {
        match self {
            Self::Io(err) => format!("{path}: {err}"),
            _ => self.format_op(path),
        }
    }

    pub(super) fn format_op(&self, path: &str) -> String {
        match self {
            Self::Outside => format!("{path} is outside the shared folder"),
            Self::Link => format!("{path} is a symlink"),
            Self::IsDir => format!("{path} is a folder"),
            Self::NotFile => "not a file".to_owned(),
            Self::NameRequired => "name a file to write".to_owned(),
            Self::Io(err) => err.to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct RelativePath {
    segments: Vec<String>,
}

impl RelativePath {
    pub(super) fn parse(path: &str, file_target: bool) -> Result<Self, FsError> {
        if path.contains('\0') {
            return Err(FsError::Outside);
        }
        if file_target && path.ends_with(std::path::is_separator) {
            return Err(FsError::IsDir);
        }
        let mut segments = Vec::new();
        for part in Path::new(path).components() {
            match part {
                Component::CurDir => {}
                Component::Normal(seg) => {
                    let seg = seg.to_str().ok_or(FsError::Outside)?;
                    if !valid_segment(seg) {
                        return Err(FsError::Outside);
                    }
                    segments.push(seg.to_owned());
                }
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(FsError::Outside);
                }
            }
        }
        Ok(Self { segments })
    }

    fn file(&self, error: FsError) -> Result<&[String], FsError> {
        (!self.segments.is_empty()).then_some(self.segments.as_slice()).ok_or(error)
    }

    pub(super) fn join(mut self, tail: Self) -> Self {
        self.segments.extend(tail.segments);
        self
    }
}

pub(super) fn valid_segment(name: &str) -> bool {
    if name.get(..11).is_some_and(|prefix| prefix.eq_ignore_ascii_case(".omgui-tmp-")) {
        return false;
    }
    if name.is_empty() || name == "." || name == ".." || name.contains('\0') {
        return false;
    }
    platform::valid_filename(name)
}

pub(super) fn sort_entries(entries: &mut [WireEntry]) {
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
}

pub(super) struct Root {
    inner: platform::Root,
    canonical: String,
}

impl Root {
    pub(super) fn open(folder: &Path) -> Result<Self, FsError> {
        let (inner, canonical) = platform::Root::open(folder)?;
        Ok(Self { inner, canonical })
    }

    pub(super) fn canonical(&self) -> &str {
        &self.canonical
    }

    pub(super) fn check(&self, op: Op, rel: &RelativePath) -> Result<(), FsError> {
        match op {
            Op::List => self.inner.check_list(&rel.segments),
            Op::Read => self.inner.check_read(rel.file(FsError::NotFile)?),
            Op::Write => self.inner.check_write(rel.file(FsError::NameRequired)?),
        }
    }

    pub(super) fn visit(&self, rel: &RelativePath, visit: impl FnMut(Option<WireEntry>) -> Result<(), FsError>) -> Result<(), FsError> {
        self.inner.visit(&rel.segments, visit)
    }

    pub(super) fn open_read(&self, rel: &RelativePath) -> Result<std::fs::File, FsError> {
        self.inner.open_read(rel.file(FsError::NotFile)?)
    }

    pub(super) fn write_atomic_checked(
        &self,
        rel: &RelativePath,
        bytes: &[u8],
        before_commit: impl Fn() -> io::Result<()>,
    ) -> Result<(), FsError> {
        self.inner.write_atomic_checked(rel.file(FsError::NameRequired)?, bytes, before_commit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", windows))]
    impl Root {
        fn list(&self, rel: &RelativePath) -> Result<Vec<WireEntry>, FsError> {
            let mut entries = Vec::new();
            self.visit(rel, |entry| {
                entries.extend(entry);
                Ok(())
            })?;
            sort_entries(&mut entries);
            Ok(entries)
        }

        fn read(&self, rel: &RelativePath, max_bytes: u64) -> Result<Vec<u8>, FsError> {
            use std::io::Read;
            let mut bytes = Vec::new();
            self.open_read(rel)?.take(max_bytes + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > max_bytes {
                return Err(io::Error::other(super::super::too_big("opened")).into());
            }
            Ok(bytes)
        }
    }

    #[test]
    fn relative_path_rejects_escapes_and_accepts_normal_paths() {
        assert!(RelativePath::parse("", false).unwrap().segments.is_empty());
        assert!(RelativePath::parse(".", false).unwrap().segments.is_empty());
        assert_eq!(RelativePath::parse("./docs/notes.txt", true).unwrap().segments, ["docs", "notes.txt"]);

        for escape in ["../secret.txt", "docs/../../secret.txt", "/etc/passwd", "a\0b"] {
            assert!(matches!(RelativePath::parse(escape, false), Err(FsError::Outside)), "{escape}");
        }
        assert!(matches!(RelativePath::parse("notes.txt/", true), Err(FsError::IsDir)));
        #[cfg(windows)]
        for win_bad in ["C:\\Windows", "notes.txt:ads", "notes.txt ", "notes.txt."] {
            assert!(matches!(RelativePath::parse(win_bad, true), Err(FsError::Outside)), "{win_bad}");
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn ordinary_operations_and_commit_rollback_work_within_anchored_root() {
        let (_temp, _, share) = crate::test_peers::shared_folder();
        std::fs::create_dir_all(share.join("docs")).unwrap();
        std::fs::write(share.join("notes.txt"), b"original").unwrap();
        std::fs::write(share.join("docs/guide.md"), b"hello").unwrap();

        let root = Root::open(&share).unwrap();
        assert_eq!(root.canonical(), share.to_str().unwrap());

        let entries = root.list(&RelativePath::parse("", false).unwrap()).unwrap();
        assert_eq!(
            entries.iter().map(|e| (e.name.as_str(), e.dir, e.size)).collect::<Vec<_>>(),
            [("docs", true, 0), ("notes.txt", false, 8)]
        );

        let data = root.read(&RelativePath::parse("docs/guide.md", true).unwrap(), 1024).unwrap();
        assert_eq!(data, b"hello");

        let (existing, nested) = ("notes.txt", "new_sub/nested/out.txt");
        for path in [existing, nested] {
            let rel = RelativePath::parse(path, true).unwrap();
            let err = root.write_atomic_checked(&rel, b"denied", || Err(io::Error::new(io::ErrorKind::PermissionDenied, "revoked"))).unwrap_err();
            assert!(err.format_op(path).contains("revoked"));
            assert_eq!(std::fs::read(share.join(existing)).unwrap(), b"original");
            assert!(!share.join("new_sub").exists());
            assert_eq!(std::fs::read_dir(&share).unwrap().count(), 2);
        }
        for (path, data) in [(nested, b"committed".as_slice()), (existing, b"updated")] {
            root.write_atomic_checked(&RelativePath::parse(path, true).unwrap(), data, || Ok(())).unwrap();
            assert_eq!(std::fs::read(share.join(path)).unwrap(), data);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_retained_root_stays_anchored_across_rename_and_rejects_links() {
        use std::os::unix::fs::symlink;

        let (_temp, base, share) = crate::test_peers::shared_folder();
        let outside = omgui_fs::testing::fixture_tree(base.join("outside"));
        std::fs::write(share.join("inside.txt"), b"inside").unwrap();
        let secret = omgui_fs::testing::fixture_file(outside.join("secret.txt"), b"outside");
        symlink(secret, share.join("link.txt")).unwrap();
        symlink(&outside, share.join("link_dir")).unwrap();

        let root = Root::open(&share).unwrap();
        assert!(matches!(root.read(&RelativePath::parse("link.txt", true).unwrap(), 1024), Err(FsError::Link)));
        assert!(matches!(root.list(&RelativePath::parse("link_dir", false).unwrap()), Err(FsError::Link)));
        assert!(matches!(root.check(Op::Write, &RelativePath::parse("link.txt", true).unwrap()), Err(FsError::Link)));
        assert!(matches!(root.check(Op::Write, &RelativePath::parse("link_dir/x.txt", true).unwrap()), Err(FsError::Link)));

        let listed = root.list(&RelativePath::parse("", false).unwrap()).unwrap();
        assert_eq!(listed.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["inside.txt"]);

        let renamed = base.join("share_renamed");
        std::fs::rename(&share, &renamed).unwrap();
        symlink(&outside, &share).unwrap();

        assert_eq!(root.read(&RelativePath::parse("inside.txt", true).unwrap(), 1024).unwrap(), b"inside");
        root.write_atomic_checked(&RelativePath::parse("new.txt", true).unwrap(), b"safe", || Ok(())).unwrap();
        assert_eq!(std::fs::read(renamed.join("new.txt")).unwrap(), b"safe");
        assert!(!outside.join("new.txt").exists());
        assert!(matches!(Root::open(&share), Err(FsError::Link)));
    }

    #[cfg(windows)]
    #[test]
    fn windows_retained_root_stays_anchored_across_rename_and_replacement() {
        let (_temp, base, share) = crate::test_peers::shared_folder();
        let replacement = base.join("share_renamed");
        std::fs::write(share.join("inside.txt"), b"inside").unwrap();

        let root = Root::open(&share).unwrap();
        std::fs::rename(&share, &replacement).unwrap();
        std::fs::create_dir_all(&share).unwrap();
        std::fs::write(share.join("inside.txt"), b"replaced").unwrap();

        assert_eq!(root.read(&RelativePath::parse("inside.txt", true).unwrap(), 1024).unwrap(), b"inside");
        root.write_atomic_checked(&RelativePath::parse("sub/new.txt", true).unwrap(), b"safe", || Ok(())).unwrap();
        assert_eq!(std::fs::read(replacement.join("sub/new.txt")).unwrap(), b"safe");
        assert!(!share.join("sub").exists());
    }

    #[cfg(any(target_os = "linux", windows))]
    fn rel(path: &str) -> RelativePath {
        RelativePath::parse(path, true).unwrap()
    }

    #[cfg(any(target_os = "linux", windows))]
    fn share_with_outside() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let (temp, base, share) = crate::test_peers::shared_folder();
        let outside = omgui_fs::testing::fixture_tree(base.join("outside"));
        std::fs::write(outside.join("secret.txt"), b"outside").unwrap();
        std::fs::write(outside.join("data.txt"), b"outside-content").unwrap();
        std::fs::create_dir_all(outside.join("nested")).unwrap();
        std::fs::write(outside.join("nested/deep.txt"), b"deep").unwrap();
        (temp, share, outside)
    }

    #[cfg(any(target_os = "linux", windows))]
    fn assert_outside_untouched(outside: &Path) {
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap(), b"outside");
        assert_eq!(std::fs::read(outside.join("data.txt")).unwrap(), b"outside-content");
        assert_eq!(std::fs::read(outside.join("nested/deep.txt")).unwrap(), b"deep");
        let mut names: Vec<_> = std::fs::read_dir(outside).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["data.txt", "nested", "secret.txt"]);
    }

    #[cfg(any(target_os = "linux", windows))]
    fn assert_ordinary_operations_work(root: &Root, share: &Path) {
        std::fs::write(share.join("existing.txt"), b"old").unwrap();
        std::fs::create_dir_all(share.join("inside_dir")).unwrap();
        std::fs::write(share.join("inside_dir/read.txt"), b"hello").unwrap();
        assert_eq!(root.read(&rel("inside_dir/read.txt"), 1024).unwrap(), b"hello");
        root.write_atomic_checked(&rel("fresh/nested/new.txt"), b"new", || Ok(())).unwrap();
        assert_eq!(std::fs::read(share.join("fresh/nested/new.txt")).unwrap(), b"new");
        root.write_atomic_checked(&rel("existing.txt"), b"updated", || Ok(())).unwrap();
        assert_eq!(std::fs::read(share.join("existing.txt")).unwrap(), b"updated");
        root.write_atomic_checked(&rel("inside_dir/read.txt"), b"replaced", || Ok(())).unwrap();
        assert_eq!(std::fs::read(share.join("inside_dir/read.txt")).unwrap(), b"replaced");
        crate::protocols::folder::tests::links::assert_no_temp_files(share);
    }

    #[cfg(windows)]
    mod windows_junctions {
        use super::*;
        use crate::protocols::folder::tests::links::{assert_no_temp_files, convert_to_junction_in_place, junction};
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, Root) {
            let (temp, share, outside) = share_with_outside();
            let root = Root::open(&share).unwrap();
            (temp, share, outside, root)
        }

        #[test]
        fn junction_leaf_intermediate_and_root_are_refused_for_every_operation() {
            let (_temp, share, outside, root) = setup();
            std::fs::write(share.join("inside.txt"), b"inside").unwrap();
            junction(&share.join("leaf"), &outside);
            junction(&share.join("middle"), &outside);
            std::fs::create_dir_all(share.join("plain")).unwrap();
            junction(&share.join("plain").join("nested"), &outside);

            assert!(matches!(Root::open(&share.join("leaf")), Err(FsError::Link)));
            for path in ["leaf", "middle", "plain/nested"] {
                let dir = RelativePath::parse(path, false).unwrap();
                assert!(matches!(root.check(Op::List, &dir), Err(FsError::Link)), "check list {path}");
                assert!(matches!(root.check(Op::Read, &rel(&format!("{path}/secret.txt"))), Err(FsError::Link)), "check read {path}");
                assert!(matches!(root.check(Op::Write, &rel(&format!("{path}/new.txt"))), Err(FsError::Link)), "check write {path}");
                assert!(matches!(root.list(&dir), Err(FsError::Link)), "list {path}");
            }
            for path in ["leaf", "middle/secret.txt", "leaf/secret.txt", "plain/nested/deep.txt"] {
                assert!(matches!(root.read(&rel(path), 1024), Err(FsError::Link)), "read {path}");
                assert!(matches!(root.open_read(&rel(path)), Err(FsError::Link)), "open read {path}");
            }
            for path in ["leaf", "middle/new.txt", "plain/nested/new.txt"] {
                assert!(matches!(root.write_atomic_checked(&rel(path), b"escaped", || Ok(())), Err(FsError::Link)), "write {path}");
            }
            let listed = root.list(&RelativePath::parse("", false).unwrap()).unwrap();
            assert_eq!(listed.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["plain", "inside.txt"]);
            assert!(root.list(&RelativePath::parse("plain", false).unwrap()).unwrap().is_empty());

            assert_outside_untouched(&outside);
            assert_no_temp_files(&share);
            assert_ordinary_operations_work(&root, &share);
        }

        #[test]
        fn plain_folder_swapped_for_junction_between_requests_is_refused() {
            let (_temp, share, outside, root) = setup();
            std::fs::create_dir(share.join("sub")).unwrap();
            std::fs::write(share.join("sub/file.txt"), b"inside").unwrap();
            root.read(&rel("sub/file.txt"), 1024).unwrap();
            root.write_atomic_checked(&rel("sub/new.txt"), b"new", || Ok(())).unwrap();

            std::fs::remove_dir_all(share.join("sub")).unwrap();
            junction(&share.join("sub"), &outside);

            assert!(matches!(root.read(&rel("sub/secret.txt"), 1024), Err(FsError::Link)));
            assert!(matches!(root.list(&RelativePath::parse("sub", false).unwrap()), Err(FsError::Link)));
            assert!(matches!(root.check(Op::Write, &rel("sub/new.txt")), Err(FsError::Link)));
            assert!(matches!(root.write_atomic_checked(&rel("sub/new.txt"), b"escaped", || Ok(())), Err(FsError::Link)));

            assert_outside_untouched(&outside);
            std::fs::remove_dir(share.join("sub")).unwrap();
            std::fs::create_dir(share.join("sub")).unwrap();
            assert_ordinary_operations_work(&root, &share);
        }

        #[test]
        fn freshly_created_parent_cannot_become_a_junction_or_move_outside_before_commit() {
            let (_temp, share, outside, root) = setup();
            let moved = share.parent().unwrap().join("moved_out");
            let calls = AtomicUsize::new(0);
            let converted = std::cell::OnceCell::new();
            let rename_failed = std::cell::Cell::new(false);
            let result = root.write_atomic_checked(&rel("fresh/out.txt"), b"secret", || {
                if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                    rename_failed.set(std::fs::rename(share.join("fresh"), &moved).is_err());
                    converted.set(convert_to_junction_in_place(&share.join("fresh"), &outside)).unwrap();
                }
                Ok(())
            });
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            assert!(rename_failed.get(), "freshly created parent could be moved outside the share");
            let converted = converted.into_inner().unwrap();
            assert!(converted.is_err(), "freshly created parent was converted into a junction: {converted:?}");
            result.unwrap();
            assert_eq!(std::fs::read(share.join("fresh/out.txt")).unwrap(), b"secret");
            assert!(!moved.exists());
            assert_outside_untouched(&outside);
            assert_ordinary_operations_work(&root, &share);
        }

        #[test]
        fn empty_root_converted_in_place_after_open_is_refused() {
            let (_temp, share, outside, root) = setup();
            convert_to_junction_in_place(&share, &outside).unwrap();

            assert!(matches!(root.list(&RelativePath::parse("", false).unwrap()), Err(FsError::Link)));
            assert!(matches!(root.list(&RelativePath::parse("nested", false).unwrap()), Err(FsError::Link)));
            assert!(matches!(root.check(Op::Read, &rel("secret.txt")), Err(FsError::Link)));
            assert!(matches!(root.check(Op::Write, &rel("written.txt")), Err(FsError::Link)));
            assert!(matches!(root.check(Op::List, &RelativePath::parse("", false).unwrap()), Err(FsError::Link)));
            assert!(matches!(root.read(&rel("secret.txt"), 1024), Err(FsError::Link)));
            assert!(matches!(root.read(&rel("nested/deep.txt"), 1024), Err(FsError::Link)));
            assert!(matches!(root.write_atomic_checked(&rel("written.txt"), b"x", || Ok(())), Err(FsError::Link)));
            assert!(matches!(root.write_atomic_checked(&rel("new/sub/w.txt"), b"x", || Ok(())), Err(FsError::Link)));
            assert_outside_untouched(&outside);

            std::fs::remove_dir(&share).unwrap();
            std::fs::create_dir(&share).unwrap();
            let reopened = Root::open(&share).unwrap();
            assert_ordinary_operations_work(&reopened, &share);
        }

        #[test]
        fn hard_link_to_outside_file_is_refused_for_read() {
            let (_temp, share, outside, root) = setup();
            std::fs::hard_link(outside.join("secret.txt"), share.join("linked.txt")).unwrap();

            assert!(matches!(root.open_read(&rel("linked.txt")), Err(FsError::Outside)));
            assert!(matches!(root.read(&rel("linked.txt"), 1024), Err(FsError::Outside)));
            let listed = root.list(&RelativePath::parse("", false).unwrap()).unwrap();
            assert!(listed.iter().all(|entry| entry.name != "linked.txt"), "hard link was listed: {listed:?}");

            root.write_atomic_checked(&rel("linked.txt"), b"replaced", || Ok(())).unwrap();
            assert_eq!(std::fs::read(share.join("linked.txt")).unwrap(), b"replaced");
            assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap(), b"outside");
            let listed = root.list(&RelativePath::parse("", false).unwrap()).unwrap();
            assert_eq!(listed.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["linked.txt"]);

            assert_outside_untouched(&outside);
            assert_ordinary_operations_work(&root, &share);
            assert_eq!(std::fs::read(share.join("linked.txt")).unwrap(), b"replaced");
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn concurrent_swap_of_subfolder_never_reaches_outside_content() {
        use std::sync::{Condvar, Mutex};
        use std::time::{Duration, Instant};

        #[derive(Clone, Copy, PartialEq)]
        enum Mode {
            Folder,
            Link,
            Transition,
        }
        struct Phase {
            epoch: u64,
            mode: Mode,
            done: bool,
            attempts: [bool; 3],
        }
        struct Shared {
            phase: Mutex<Phase>,
            changed: Condvar,
        }
        impl Shared {
            fn enter(&self, mode: Mode) {
                let mut phase = self.phase.lock().unwrap();
                phase.epoch += 1;
                phase.mode = mode;
                phase.attempts = [false; 3];
                drop(phase);
                self.changed.notify_all();
            }
            fn wait_for_attempts(&self, what: &str) {
                let deadline = Instant::now() + Duration::from_secs(15);
                let mut phase = self.phase.lock().unwrap();
                while phase.attempts.iter().any(|attempted| !attempted) {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        panic!("worker did not attempt read, list and write {what}; attempts so far: {:?}", phase.attempts);
                    }
                    let (next, timeout) = self.changed.wait_timeout(phase, remaining).unwrap();
                    phase = next;
                    if timeout.timed_out() && phase.attempts.iter().any(|attempted| !attempted) {
                        panic!("worker did not attempt read, list and write {what}; attempts so far: {:?}", phase.attempts);
                    }
                }
            }
        }
        struct FinishOnDrop<'a>(&'a Shared);
        impl Drop for FinishOnDrop<'_> {
            fn drop(&mut self) {
                let mut phase = self.0.phase.lock().unwrap();
                phase.done = true;
                drop(phase);
                self.0.changed.notify_all();
            }
        }

        let (_temp, share, outside) = share_with_outside();
        let root = Root::open(&share).unwrap();
        let inside_content = b"inside-content".to_vec();
        let sub = share.join("sub");
        let inside_name = |name: &str| name == "data.txt" || name == ".data-staging" || name.starts_with("written_");
        let restore_inside = || {
            let deadline = Instant::now() + Duration::from_secs(10);
            std::fs::create_dir_all(&sub).unwrap();
            let staged = sub.join(".data-staging");
            std::fs::write(&staged, &inside_content).unwrap();
            loop {
                match std::fs::rename(&staged, sub.join("data.txt")) {
                    Ok(()) => return,
                    Err(err) if Instant::now() >= deadline => panic!("could not publish inside content within 10s: {err}"),
                    Err(_) => std::thread::yield_now(),
                }
            }
        };
        let remove_inside = || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                match std::fs::remove_dir_all(&sub) {
                    Ok(()) => return,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return,
                    Err(err) if Instant::now() >= deadline => panic!("could not remove the inside folder within 10s: {err}"),
                    Err(_) => std::thread::yield_now(),
                }
            }
        };
        let remove_link = || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                match std::fs::symlink_metadata(&sub) {
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return,
                    Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => {
                        #[cfg(windows)]
                        let removed = std::fs::remove_dir(&sub);
                        #[cfg(target_os = "linux")]
                        let removed = std::fs::remove_file(&sub);
                        match removed {
                            Ok(()) => return,
                            Err(err) if Instant::now() >= deadline => panic!("could not remove the link within 10s: {err}"),
                            Err(_) => std::thread::yield_now(),
                        }
                    }
                    Ok(_) => panic!("expected a link at {} but found a real folder", sub.display()),
                    Err(err) if Instant::now() >= deadline => panic!("could not inspect the link within 10s: {err}"),
                    Err(_) => std::thread::yield_now(),
                }
            }
        };
        restore_inside();
        let swap_rounds = 25;
        let shared = Shared {
            phase: Mutex::new(Phase { epoch: 0, mode: Mode::Transition, done: false, attempts: [false; 3] }),
            changed: Condvar::new(),
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _finish = FinishOnDrop(&shared);
                for round in 0..swap_rounds {
                    restore_inside();
                    shared.enter(Mode::Folder);
                    shared.wait_for_attempts("with the real folder in place");
                    shared.enter(Mode::Transition);
                    remove_inside();
                    let deadline = Instant::now() + Duration::from_secs(15);
                    loop {
                        #[cfg(windows)]
                        let linked = crate::protocols::folder::tests::links::try_junction(&sub, &outside);
                        #[cfg(target_os = "linux")]
                        let linked = std::os::unix::fs::symlink(&outside, &sub).is_ok();
                        if linked {
                            break;
                        }
                        // The worker creates missing parents, so it may have recreated `sub` as a real folder.
                        if std::fs::symlink_metadata(&sub).is_ok() {
                            remove_inside();
                        }
                        if Instant::now() >= deadline {
                            panic!("could not replace {} with a link within 15s in round {round}", sub.display());
                        }
                        std::thread::yield_now();
                    }
                    shared.enter(Mode::Link);
                    shared.wait_for_attempts("with the link in place");
                    shared.enter(Mode::Transition);
                    remove_link();
                }
                restore_inside();
            });
            scope.spawn(|| {
                // Free-running overlap: no handshake with the swapper, just continuous attempts in every stable phase.
                let mut index = 0usize;
                while !shared.phase.lock().unwrap().done {
                    if shared.phase.lock().unwrap().mode == Mode::Transition {
                        std::thread::yield_now();
                        continue;
                    }
                    if let Ok(bytes) = root.read(&rel("sub/data.txt"), 1024) {
                        assert_eq!(bytes, inside_content, "free-running read returned outside content (iteration {index})");
                    }
                    let _ = root.write_atomic_checked(&rel(&format!("sub/written_free_{}.txt", index % 8)), b"written", || Ok(()));
                    if let Ok(entries) = root.list(&RelativePath::parse("sub", false).unwrap()) {
                        for entry in entries {
                            assert!(inside_name(&entry.name), "free-running listing returned outside name {:?} (iteration {index})", entry.name);
                        }
                    }
                    index += 1;
                    std::thread::yield_now();
                }
            });
            scope.spawn(|| {
                let mut index = 0usize;
                loop {
                    let (epoch, mode, done) = {
                        let phase = shared.phase.lock().unwrap();
                        (phase.epoch, phase.mode, phase.done)
                    };
                    if done {
                        break;
                    }
                    if mode == Mode::Transition {
                        // Let the swapper finish replacing the folder instead of recreating it underneath it.
                        std::thread::yield_now();
                        continue;
                    }
                    let read = root.read(&rel("sub/data.txt"), 1024);
                    let write = root.write_atomic_checked(&rel(&format!("sub/written_phase_{}.txt", index % 8)), b"written", || Ok(()));
                    let listed = root.list(&RelativePath::parse("sub", false).unwrap());
                    if let Ok(entries) = &listed {
                        for entry in entries {
                            assert!(inside_name(&entry.name), "listing returned outside name {:?} (iteration {index})", entry.name);
                        }
                    }
                    if let Ok(bytes) = &read {
                        assert_eq!(bytes, &inside_content, "read iteration {index} returned outside content");
                    }
                    let mut phase = shared.phase.lock().unwrap();
                    if phase.epoch == epoch && !phase.done {
                        match mode {
                            Mode::Folder => {
                                assert!(read.is_ok(), "read failed with the real folder in place (iteration {index}): {read:?}");
                                assert!(write.is_ok(), "write failed with the real folder in place (iteration {index}): {write:?}");
                                assert!(listed.is_ok(), "listing failed with the real folder in place (iteration {index}): {listed:?}");
                            }
                            Mode::Link => {
                                assert!(matches!(read, Err(FsError::Link)), "read did not report a link (iteration {index}): {read:?}");
                                assert!(matches!(write, Err(FsError::Link)), "write did not report a link (iteration {index}): {write:?}");
                                assert!(matches!(listed, Err(FsError::Link)), "listing did not report a link (iteration {index}): {listed:?}");
                            }
                            Mode::Transition => {}
                        }
                        phase.attempts = [true; 3];
                        drop(phase);
                        shared.changed.notify_all();
                    } else {
                        drop(phase);
                    }
                    index += 1;
                    std::thread::yield_now();
                }
            });
        });
        assert_outside_untouched(&outside);
        crate::protocols::folder::tests::links::assert_no_temp_files(&share);
        assert_eq!(std::fs::read(sub.join("data.txt")).unwrap(), inside_content);
        assert_ordinary_operations_work(&root, &share);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn concurrent_creation_of_missing_folder_survives_one_writer_rollback() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let (_temp, _, share) = crate::test_peers::shared_folder();
        let root = Root::open(&share).unwrap();
        let rounds = 40;
        for round in 0..rounds {
            let folder = format!("shared_{round}");
            let barrier = Arc::new(Barrier::new(2));
            let calls = AtomicUsize::new(0);
            let kept_result = std::thread::scope(|scope| {
                let kept = scope.spawn(|| {
                    barrier.wait();
                    root.write_atomic_checked(&rel(&format!("{folder}/kept.txt")), b"kept", || Ok(()))
                });
                let denied = scope.spawn(|| {
                    barrier.wait();
                    root.write_atomic_checked(&rel(&format!("{folder}/denied.txt")), b"denied", || {
                        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                            Ok(())
                        } else {
                            Err(io::Error::new(io::ErrorKind::PermissionDenied, "revoked"))
                        }
                    })
                });
                let err = denied.join().unwrap().unwrap_err();
                assert!(
                    matches!(&err, FsError::Io(io_err) if io_err.kind() == io::ErrorKind::PermissionDenied),
                    "round {round}: denied writer returned {err:?}",
                );
                kept.join().unwrap()
            });
            assert_eq!(calls.load(Ordering::SeqCst), 2, "round {round}");
            kept_result.unwrap_or_else(|err| panic!("round {round}: kept writer failed: {err:?}"));
            assert_eq!(std::fs::read(share.join(&folder).join("kept.txt")).unwrap(), b"kept");
            assert!(!share.join(&folder).join("denied.txt").exists());
            crate::protocols::folder::tests::links::assert_no_temp_files(&share);
        }
        assert_eq!(std::fs::read_dir(&share).unwrap().count(), rounds);
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    #[test]
    fn unsupported_platform_root_open_fails_closed() {
        let (_temp, share) = omgui_fs::testing::temporary_path("share");
        let share = omgui_fs::testing::fixture_tree(share);
        let err = Root::open(&share).err().unwrap();
        assert!(matches!(err, FsError::Io(ref io_err) if io_err.kind() == io::ErrorKind::Unsupported));
    }
}
