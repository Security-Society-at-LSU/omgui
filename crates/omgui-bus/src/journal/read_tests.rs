use super::*;
use omgui_core_api::{DOCUMENT, ElementKind};
use std::cell::RefCell;

thread_local! {
    static DECODED: RefCell<Option<Vec<u64>>> = const { RefCell::new(None) };
}

pub(super) fn decoded(offset: u64) {
    DECODED.with_borrow_mut(|seen| {
        if let Some(seen) = seen { seen.push(offset); }
    });
}

fn checked_read<T>(expected: &[u64], read: impl FnOnce() -> Result<T>) -> Result<T> {
    DECODED.set(Some(Vec::new()));
    let result = read();
    assert_eq!(DECODED.take().unwrap(), expected);
    result
}

fn saved(snapshot: bool) -> (tempfile::TempDir, Store, Dom, [u64; 3]) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path(), JournalOptions::default()).unwrap();
    let journal = store.create("s").unwrap();
    let offset = || journal.inner.locked().end;
    let mut dom = Dom::new();
    let attrs = [(attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "owner".into()), (attr::CREATED, 1i64.into())];
    let root = dom.commit(Draft::insert(DOCUMENT, ElementKind::Session, attrs, ""), 1).unwrap();
    let first = offset();
    journal.append(&root).unwrap();
    if snapshot { journal.write_snapshot(&dom).unwrap(); }
    let batch = offset();
    journal.append_batch(&[
        dom.commit(Draft::set(root.node, attr::PARENT_SESSION, "parent"), 2).unwrap(),
        dom.commit(Draft::set(root.node, attr::FORKED_AT, 2i64), 3).unwrap(),
    ]).unwrap();
    let last = offset();
    journal.append(&dom.commit(Draft::set(root.node, attr::FORKED_AT, 7i64), 4).unwrap()).unwrap();
    journal.close().unwrap();
    (dir, store, dom, [first, batch, last])
}

#[test]
fn saved_reads_decode_each_tail_frame_once() {
    for snapshot in [false, true] {
        let (_dir, store, dom, offsets) = saved(snapshot);
        assert_eq!(checked_read(&offsets, || store.read("s")).unwrap(), dom);
        let (loaded, lineage) = checked_read(&offsets, || store.read_with_lineage("s")).unwrap();
        assert_eq!(loaded, dom);
        for lineage in [lineage, checked_read(&offsets, || store.session_lineage("s")).unwrap()] {
            assert_eq!((lineage.parent.as_deref(), lineage.forked_at), (Some("parent"), Some(7)));
        }
        store.open("s").unwrap().fork(2, "child").unwrap().close().unwrap();
        let child = checked_read(&[], || store.session_lineage("child")).unwrap();
        assert_eq!((child.parent.as_deref(), child.forked_at), (Some("s"), Some(2)));
    }
}

#[test]
fn fallback_replays_the_committed_prefix_strictly() {
    let (dir, store, dom, [_, batch, _]) = saved(true);
    let journal = store.open("s").unwrap();
    journal.write_snapshot(&dom).unwrap();
    journal.close().unwrap();
    let session = dir.path().join("s");
    let latest = Snapshot::list(&session).unwrap().pop().unwrap();
    OpenOptions::new().write(true).open(latest.path).unwrap().set_len(SNAP_HEADER as u64).unwrap();
    assert_eq!(store.read("s").unwrap(), dom);
    assert_eq!(store.session_lineage("s").unwrap().forked_at, Some(7));

    let path = session.join(JOURNAL_FILE);
    let mut bytes = fs::read(&path).unwrap();
    bytes[batch as usize..][..4].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(&path, &bytes).unwrap();
    assert_eq!(store.read("s").unwrap_err().code, Errc::Corrupt);
    assert_eq!(store.read_with_lineage("s").unwrap_err().code, Errc::Corrupt);
    assert_eq!(store.session_lineage("s").unwrap_err().code, Errc::Corrupt);
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn torn_batch_is_ignored_but_interior_damage_fails_before_visiting() {
    let (dir, store, _, [first, batch, last]) = saved(true);
    let path = dir.path().join("s").join(JOURNAL_FILE);
    let mut bytes = fs::read(&path).unwrap();
    let torn = &bytes[..last as usize - 1];
    fs::write(&path, torn).unwrap();
    let (dom, lineage) = checked_read(&[first], || store.read_with_lineage("s")).unwrap();
    assert_eq!(dom.seq(), 1);
    assert!(lineage.parent.is_none());
    assert!(checked_read(&[first], || store.session_lineage("s")).unwrap().parent.is_none());
    assert_eq!(fs::read(&path).unwrap(), torn);

    bytes[batch as usize + 4] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert_eq!(checked_read(&[first], || store.read("s")).unwrap_err().code, Errc::Corrupt);
    assert_eq!(checked_read(&[first], || store.read_with_lineage("s")).unwrap_err().code, Errc::Corrupt);
    assert_eq!(checked_read(&[first], || store.session_lineage("s")).unwrap_err().code, Errc::Corrupt);
    assert_eq!(store.visit_patches("s", |_| panic!("unvalidated tail")).unwrap_err().code, Errc::Corrupt);
    assert_eq!(fs::read(path).unwrap(), bytes);
}
