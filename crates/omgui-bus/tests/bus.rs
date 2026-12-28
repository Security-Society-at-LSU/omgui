use omgui_core::DomEdit;
use omgui_bus::{Authorize, Event, JournalOptions, Listing, Parent, Persist, Policy, SessionId, SessionWriter, Store, WriterConfig};
use omgui_bus_api::NodeKey;
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{Dom, Draft, ElementKind, Op, Patch, PatchSink, Role, TextUpdate, Value, attr};
use omgui_core_api::NodeId;
use omgui_util_api::error::{Errc, Result, fail};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MSG: NodeId = NodeId(3);
const OWNER: NodeKey = NodeKey([1; 32]);

fn draft(i: u64) -> Draft {
    match i {
        0 => Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, [(attr::ID, Value::from("s")), (attr::HARNESS, Value::from("omp")), (attr::NODE, Value::from("k")), (attr::CREATED, Value::from(1i64))], ""),
        1 => Draft::insert(NodeId(1), ElementKind::Turn, std::iter::empty::<(&str, Value)>(), ""),
        2 => Draft::insert(NodeId(2), ElementKind::Message, [(attr::ROLE, Value::from(Role::Assistant))], ""),
        _ => Draft::append(MSG, format!("t{i} ")),
    }
}

fn history(n: u64) -> Vec<Patch> {
    let mut dom = Dom::new();
    (0..n).map(|i| dom.commit(draft(i), 1_700_000_000_000 + i as i64).unwrap()).collect()
}

fn replay(patches: &[Patch], seq: u64) -> Dom {
    let mut dom = Dom::new();
    patches[..seq as usize].iter().for_each(|p| dom.apply(p).unwrap());
    dom
}

fn store(n: u64, patches: &[Patch]) -> (tempfile::TempDir, Store, Vec<u64>) {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path(), JournalOptions { snapshot_every: n, keep_snapshots: 2 }).unwrap();
    let (journal, mut dom) = (store.create("s").unwrap(), Dom::new());
    let len = || fs::metadata(tmp.path().join("s/journal.loaj")).unwrap().len();
    let offsets = patches.iter().map(|p| (len(), dom.apply(p).unwrap(), journal.append_applied(p, &dom).unwrap()).0).collect();
    (tmp, store, offsets)
}

fn flip(path: &Path, offset: u64) {
    let mut bytes = fs::read(path).unwrap();
    bytes[offset as usize] ^= 0x5a;
    fs::write(path, bytes).unwrap();
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| !p.ends_with("lock")).collect();
    files.sort();
    files
}

fn snapshot_path(root: &Path, seq: u64) -> PathBuf {
    root.join("s").join(format!("snap-{seq:020}.loas"))
}

fn writer_for(journal: Arc<omgui_bus::Journal>, local: NodeKey) -> SessionWriter {
    SessionWriter::new(WriterConfig {
        session: journal.session_id().into(), owner: OWNER, local, dom: Dom::new(),
        persist: Box::new(journal), authorize: Arc::new(TextOnly),
    })
}

fn journal_writer(every: u64, initial: u64) -> (tempfile::TempDir, Store, Arc<omgui_bus::Journal>, SessionWriter) {
    let (dir, store, _) = store(every, &[]);
    let journal = Arc::new(store.open("s").unwrap());
    let writer = writer_for(journal.clone(), OWNER);
    for i in 0..initial { writer.commit(draft(i)).unwrap(); }
    (dir, store, journal, writer)
}

#[test]
fn full_text_reconciliation_persists_only_changes_and_preserves_patch_semantics() {
    let (_dir, _, journal, writer) = journal_writer(0, 3);
    let w = DomWriter::new(&writer).at(42);
    w.append(MSG, "hé").unwrap();
    w.reconcile_text(MSG, TextUpdate::Growing("hé")).unwrap();
    w.reconcile_text(MSG, TextUpdate::Growing("héllo")).unwrap();
    w.reconcile_text(MSG, TextUpdate::Final("héllo".into())).unwrap();
    w.reconcile_text(MSG, TextUpdate::Final("héllo!".into())).unwrap();
    w.reconcile_text(MSG, TextUpdate::Growing("hello!")).unwrap();
    assert_eq!(writer.seq(), 7);
    let patches = journal.patches(5).unwrap().collect::<Result<Vec<_>>>().unwrap();
    assert_eq!(patches[0].op, Op::Append { text: "llo".into() });
    assert!(matches!(patches[1].op, Op::Set { .. }));
    assert!(patches.iter().all(|patch| patch.ts == 42));
    assert_eq!(journal.load().unwrap().get(MSG).unwrap().text, "hello!");
    assert_eq!(w.reconcile_text(NodeId(99), TextUpdate::Growing("")).unwrap_err().code, Errc::NotFound);
    writer.close();
    assert_eq!(w.reconcile_text(MSG, TextUpdate::Growing("hello!")).unwrap_err().code, Errc::Closed);
}

#[test]
fn checked_in_journals_open_and_rewrite_byte_for_byte() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/journal");
    let v1 = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/journal-v1");
    let bytes = |root: &Path| ["s", "f"].map(|id| files(&root.join(id)).iter().map(|p| fs::read(p).unwrap()).collect::<Vec<_>>());
    let old = tempfile::tempdir().unwrap();
    for path in ["s", "f"].iter().flat_map(|id| files(&v1.join(id))) {
        let to = old.path().join(path.strip_prefix(&v1).unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(&path, to).unwrap();
    }
    let old_store = Store::new(old.path(), JournalOptions { snapshot_every: 16, keep_snapshots: 2 }).unwrap();
    let s = old_store.open("s").unwrap();
    let patches: Vec<_> = s.patches(1).unwrap().map(Result::unwrap).collect();
    assert_eq!((s.last_seq(), s.load().unwrap(), s.load_at(20).unwrap()), (40, replay(&patches, 40), replay(&patches, 20)));
    assert_eq!(old_store.inspect("f").unwrap().parent, Some(Parent { session_id: "s".into(), forked_at: 0 }));
    let (new, store, _) = store(16, &patches);
    drop(store.open("s").unwrap().fork(0, "f").unwrap());
    assert_eq!(bytes(new.path()), bytes(&fixtures));
}

#[test]
fn torn_tails_are_cut_and_other_damage_is_refused() {
    let set_len = |p: &Path, len| OpenOptions::new().write(true).open(p).unwrap().set_len(len).unwrap();
    type Damage<'a> = &'a (dyn Fn(&Path, &[u64], u64) + 'a);
    let cases: [(&str, Damage<'_>, Option<Errc>); 7] = [
        ("half a record", &|p, o, e| set_len(p, (o[20] + e) / 2), None),
        ("torn record header", &|p, o, _| set_len(p, o[20] + 3), None),
        ("zero filled tail", &|p, o, _| (set_len(p, o[20]), set_len(p, o[20] + 4096)).0, None),
        ("bad checksum on the last record", &|p, o, e| flip(p, (o[20] + e) / 2), None),
        ("damage before the last record", &|p, o, _| flip(p, o[9] + 10), Some(Errc::Corrupt)),
        ("future version", &|p, _, _| flip(p, 8), Some(Errc::Unsupported)),
        ("not a journal", &|p, _, _| fs::write(p, b"hello").unwrap(), Some(Errc::Corrupt)),
    ];
    let patches = history(21);
    for (name, damage, refused) in cases {
        let (tmp, store, offsets) = store(0, &patches);
        let path = tmp.path().join("s/journal.loaj");
        damage(&path, &offsets, fs::metadata(&path).unwrap().len());
        if refused.is_some() {
            assert_eq!(store.open("s").err().map(|e| e.code), refused, "{name}");
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        assert_eq!((store.read("s").unwrap(), fs::read(&path).unwrap()), (replay(&patches, 20), bytes), "{name}: reads repair nothing");
        let journal = store.open("s").unwrap();
        assert_eq!((journal.last_seq(), fs::metadata(&path).unwrap().len()), (20, offsets[20]), "{name}");
        journal.append(&patches[20]).unwrap();
        drop(journal);
        assert_eq!(store.open("s").unwrap().load().unwrap(), replay(&patches, 21), "{name}");
    }
}

#[test]
fn a_valid_checkpoint_missing_the_tail_target_retries_the_original_history() {
    let patches = history(5);
    let (dir, store, _) = store(0, &patches[..3]);
    let journal = store.open("s").unwrap();
    let mut unrelated = replay(&patches, 2);
    unrelated.commit(Draft::set(NodeId(1), attr::TITLE, "Other"), 1_700_000_000_002).unwrap();
    journal.write_snapshot(&unrelated).unwrap();
    assert!(snapshot_path(dir.path(), 3).exists());
    assert!(unrelated.apply(&patches[3]).is_err());
    for patch in &patches[3..] { journal.append(patch).unwrap(); }
    journal.close().unwrap();
    let expected = replay(&patches, 5);
    assert_eq!(store.read("s").unwrap(), expected);
    assert_eq!(store.read_with_lineage("s").unwrap().0, expected);
    assert_eq!(store.open("s").unwrap().load_at(4).unwrap(), replay(&patches, 4));
}

#[test]
fn damaged_snapshots_fall_back_to_older_ones_then_to_a_full_replay() {
    let flip_body = |s: &PathBuf| flip(s, fs::metadata(s).unwrap().len() - 1);
    type Damage<'a> = &'a (dyn Fn(&[PathBuf]) + 'a);
    let cases: [(Damage<'_>, bool); 4] =
        [(&|_| {}, true), (&|s| flip_body(&s[1]), true), (&|s| flip(&s[1], 13), true), (&|s| s.iter().for_each(flip_body), false)];
    let patches = history(250);
    for (i, (damage, loads)) in cases.into_iter().enumerate() {
        let (tmp, store, offsets) = store(100, &patches);
        flip(&tmp.path().join("s/journal.loaj"), offsets[9] + 10);
        damage(&files(&tmp.path().join("s"))[1..]);
        let loaded = store.open("s").unwrap().load().map_err(|e| e.code);
        assert_eq!(loaded, if loads { Ok(replay(&patches, 250)) } else { Err(Errc::Corrupt) }, "case {i}");
    }
}

#[test]
fn forks_copy_their_history_and_link_their_parent() {
    let patches = history(50);
    let (_tmp, store, _) = store(16, &patches);
    let s = store.open("s").unwrap();
    let b = s.fork(20, "b").unwrap();
    let branch = b.load().unwrap();
    let root = branch.root().unwrap();
    assert_eq!((b.parent(), b.last_seq()), (Some(&Parent { session_id: "s".into(), forked_at: 20 }), 23));
    assert_eq!([attr::ID, attr::PARENT_SESSION, attr::FORKED_AT].map(|a| root.attr(a).cloned()), [Some("b".into()), Some("s".into()), Some(Value::Int(20))]);
    let c = b.fork(22, "c").unwrap();
    assert_eq!((b.load_at(20).unwrap(), c.load_at(20).unwrap()), (replay(&patches, 20), replay(&patches, 20)));
    let refusals = [
        (s.fork(51, "x").map(drop), Errc::InvalidArgument),
        (s.fork(10, "c").map(drop), Errc::AlreadyExists),
        (store.create("../x").map(drop), Errc::InvalidArgument),
        (store.open("s").map(drop), Errc::Locked),
        (store.delete("b"), Errc::Locked),
        (store.open("nope").map(drop), Errc::NotFound),
    ];
    for (i, (result, code)) in refusals.into_iter().enumerate() {
        assert_eq!(result.map_err(|e| e.code), Err(code), "refusal {i}");
    }
    c.close().unwrap();
    assert_eq!(c.append(&patches[0]).map_err(|e| e.code), Err(Errc::Closed));
    drop((s, b));
    let sessions = store.list().unwrap();
    let lineage = sessions.iter().map(|l| match l {
        Listing::Session(i) => (i.id.as_str(), i.parent.as_ref().map(|p| (p.session_id.as_str(), p.forked_at)), i.last_seq),
        Listing::Unreadable { id, error } => panic!("{id}: {error}"),
    });
    assert_eq!(lineage.collect::<Vec<_>>(), [("b", Some(("s", 20)), 23), ("c", Some(("b", 22)), 25), ("s", None, 50)]);
    store.delete("s").unwrap();
    assert_eq!(store.open("c").unwrap().load_at(20).unwrap(), replay(&patches, 20), "forks outlive their source");
}

struct TextOnly;
impl Authorize for TextOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, d: &Draft, _: &Dom) -> Result<()> {
        if matches!(d, Draft::Append { .. }) { Ok(()) } else { fail(Errc::PermissionDenied, "text only") }
    }
}

#[test]
fn writers_order_persist_and_publish_patches() {
    let (tmp, store, journal, writer) = journal_writer(5, 0);
    let peer = NodeKey([2; 32]);
    let ((_, mut view), (_, mut lagging)) = (writer.subscribe(Policy::coalescing(8)), writer.subscribe(Policy::every_patch(4)));
    let mut committed: Vec<_> = (0..3).map(|i| writer.commit_at(draft(i), 0).unwrap()).collect();
    committed.extend(["a", "b", "c"].map(|text| writer.request(&peer, None, Draft::append(MSG, text), 0).unwrap()));
    let refused = [(Some(1), Draft::append(MSG, "x"), Errc::Conflict), (None, Draft::set(MSG, attr::MODEL, "m"), Errc::PermissionDenied), (None, Draft::append(NodeId(9), "x"), Errc::NotFound)];
    for (expected, draft, code) in refused {
        assert_eq!(writer.request(&peer, expected, draft, 0).map_err(|e| e.code), Err(code));
    }
    assert_eq!(writer.replicate(committed[0].clone()).map_err(|e| e.code), Err(Errc::PermissionDenied));
    let seqs = |sub: &mut omgui_bus::Subscription| {
        let key = |e: Event| match e { Event::Patch(p) => (p.seq, p.seq), Event::Appends(a) => (a.first_seq, a.last_seq), Event::Lagged { resync_from } => (resync_from, 0) };
        std::iter::from_fn(|| sub.try_recv()).map(key).collect::<Vec<_>>()
    };
    assert_eq!(seqs(&mut view), [(1, 1), (2, 2), (3, 3), (4, 6)]);
    assert_eq!(seqs(&mut lagging), [(1, 1), (2, 2), (3, 3), (4, 4), (5, 0)]);
    let mirror = writer_for(Arc::new(store.create("m").unwrap()), peer);
    for patch in committed { mirror.replicate(patch).unwrap(); }
    assert_eq!(mirror.commit(Draft::append(MSG, "x")).map_err(|e| e.code), Err(Errc::PermissionDenied));
    assert_eq!(mirror.with_dom(Dom::clone), writer.with_dom(Dom::clone));
    writer.close();
    assert_eq!((writer.commit(Draft::append(MSG, "x")).map_err(|e| e.code), view.try_recv()), (Err(Errc::Closed), None));
    assert_eq!((files(&tmp.path().join("s")).len() - 1, journal.patches(1).unwrap().count()), (1, 6));
    journal.close().unwrap();
    assert_eq!(store.open("s").unwrap().load().unwrap(), writer.with_dom(Dom::clone));
}

#[tokio::test]
async fn projections_keep_the_subscription_cut_and_never_consume_a_peers_patches() {
    let (_dir, _, _, writer) = journal_writer(0, 3);
    let (seed, mut changes) = writer.watch(|dom| (dom.seq(), dom.seq()), |dom, _| Some(dom.seq()), |seqs: &mut Vec<u64>, cursor, dom, patches, events| {
        assert_eq!(*cursor + 1, patches[0].seq);
        assert_eq!(dom.seq(), patches.last().unwrap().seq);
        *cursor = dom.seq();
        for &(seq, projected) in events.iter() {
            assert_eq!(seq, projected);
            seqs.push(projected);
        }
    });
    let (mut replica, mut peer) = writer.subscribe(Policy::every_patch(4));
    let (_, mut lagged) = writer.subscribe(Policy::every_patch(0));
    assert_eq!(seed, replica.seq());
    writer.commit_batch_if_revision(seed, [draft(3), draft(4)]).unwrap();
    assert_eq!(writer.commit_if_revision(seed, draft(5)).unwrap_err().code, Errc::Conflict);
    assert_eq!(changes.recv().await.unwrap(), [4, 5]);
    assert!(matches!(lagged.recv().await, Some(Event::Patch(p)) if p.seq == 4));
    assert_eq!(lagged.recv().await, Some(Event::Lagged { resync_from: 5 }));
    assert_eq!(lagged.recv().await, None);
    writer.commit(draft(5)).unwrap();
    writer.close();
    assert_eq!(changes.recv().await.unwrap(), [6]);
    assert!(changes.recv().await.is_none());
    while let Some(event) = peer.recv().await {
        let Event::Patch(patch) = event else { panic!("missing peer patch") };
        replica.apply(&patch).unwrap();
    }
    assert_eq!(replica, writer.with_dom(Dom::clone));
    assert!(writer.subscribe(Policy::every_patch(1)).1.recv().await.is_none());
}

#[test]
fn dropping_an_unread_projection_releases_its_payload_on_an_idle_writer() {
    let (_dir, _, _, writer) = journal_writer(0, 0);
    let item = Arc::new(());
    let pending = || Arc::strong_count(&item) - 1;
    let (_, changes) = writer.watch(|_| ((), Arc::downgrade(&item)), |_, _| Some(()),
        |items: &mut Vec<Arc<()>>, item, _, _, events| {
            items.extend(events.iter().map(|_| item.upgrade().unwrap()));
        });
    writer.commit(draft(0)).unwrap();
    writer.commit_batch_if_revision(1, [draft(1), draft(2)]).unwrap();
    assert_eq!(pending(), 3);
    drop(changes);
    assert_eq!(pending(), 0);
}

#[tokio::test]
async fn failed_batches_leave_pending_projections_and_peer_history_untouched() {
    let (_dir, store, journal, writer) = journal_writer(0, 3);
    let (_, mut peer) = writer.subscribe(Policy::every_patch(8));
    let (_, mut changes) = writer.watch(|dom| ((), dom.seq()), |dom, _| Some(dom.get(MSG)?.text.clone()),
        |texts: &mut Vec<String>, cursor, dom, patches, events| {
            assert_eq!(*cursor + 1, patches[0].seq);
            *cursor = dom.seq();
            texts.extend(events.iter_mut().map(|(_, text)| std::mem::take(text)));
        });
    writer.commit(Draft::append(MSG, "kept")).unwrap();
    assert_eq!(writer.commit_batch_if_revision(4, [draft(4), Draft::remove(NodeId(99))]).unwrap_err().code, Errc::NotFound);
    writer.commit_batch_if_revision(4, [Draft::append(MSG, "!")]).unwrap();
    assert_eq!(changes.recv().await.unwrap(), ["kept", "kept!"]);
    journal.close().unwrap();
    assert_eq!(writer.commit_batch_if_revision(5, [draft(5), draft(6)]).unwrap_err().code, Errc::Closed);
    assert_eq!(writer.commit(draft(5)).unwrap_err().code, Errc::Closed);
    assert_eq!(writer.commit(Draft::remove(NodeId(99))).unwrap_err().code, Errc::NotFound);
    assert_eq!(writer.with_dom_and_projection_revision(|dom, seq| (dom.seq(), seq)), (5, 5));
    assert_eq!(store.read("s").unwrap(), writer.with_dom(Dom::clone));
    for seq in [4, 5] {
        assert!(matches!(peer.try_recv(), Some(Event::Patch(p)) if p.seq == seq));
    }
    assert!(peer.try_recv().is_none());
    writer.close();
    assert!(changes.recv().await.is_none());
}

#[test]
fn lineage_applies_the_tail_to_the_snapshot_root() {
    let (dir, store, _, writer) = journal_writer(3, 1);
    let root = NodeId(1);
    writer.commit(Draft::set(root, attr::PARENT_SESSION, "parent")).unwrap();
    writer.commit(Draft::set(root, attr::FORKED_AT, 2i64)).unwrap();
    writer.commit(Draft::set(root, attr::FORKED_AT, 7i64)).unwrap();
    let lineage = store.session_lineage("s").unwrap();
    assert!(snapshot_path(dir.path(), 3).is_file());
    assert_eq!((lineage.parent.as_deref(), lineage.forked_at), (Some("parent"), Some(7)));
}

#[test]
fn failed_checkpoints_back_off_without_losing_patches() {
    let (tmp, store, journal, writer) = journal_writer(4, 0);
    let snapshot = |seq| snapshot_path(tmp.path(), seq);
    fs::create_dir(snapshot(4)).unwrap();
    fs::create_dir(snapshot(68)).unwrap();
    let (_, mut feed) = writer.subscribe(Policy::every_patch(160));
    for i in 0..130 {
        assert_eq!(writer.commit_at(draft(i), i as i64).unwrap().seq, i + 1);
    }
    assert!((5..=130).all(|seq| seq == 68 || !snapshot(seq).exists()));
    assert_eq!(store.read("s").unwrap(), writer.with_dom(Dom::clone));
    writer.commit_batch_if_revision(130, (130..132).map(draft)).unwrap();
    assert!(!snapshot(131).exists());
    assert!(snapshot(132).is_file(), "the first eligible batch must retry at its final revision");
    for seq in 1..=132 {
        assert!(matches!(feed.try_recv(), Some(Event::Patch(patch)) if patch.seq == seq));
    }
    assert_eq!(feed.try_recv(), None);
    let expected = writer.with_dom(Dom::clone);
    drop((writer, journal));
    assert_eq!(store.open("s").unwrap().load().unwrap(), expected);
}

#[test]
fn writing_a_checkpoint_explicitly_bypasses_the_automatic_backoff() {
    let (tmp, store, _) = store(4, &[]);
    let snapshot = |seq| snapshot_path(tmp.path(), seq);
    fs::create_dir(snapshot(4)).unwrap();
    let journal = store.open("s").unwrap();
    let mut dom = Dom::new();
    for patch in history(9) {
        dom.apply(&patch).unwrap();
        let result = journal.append_applied(&patch, &dom);
        if patch.seq == 4 {
            assert!(result.unwrap_err().message.contains("snap-"));
            assert_eq!(journal.load().unwrap(), dom, "the returned error did not roll back the append");
            continue;
        }
        result.unwrap();
        if patch.seq == 5 {
            assert!(!snapshot(5).exists());
            journal.write_snapshot(&dom).unwrap();
            assert!(snapshot(5).is_file());
        }
    }
    assert!(snapshot(9).is_file(), "success restores the ordinary checkpoint schedule");
}

#[test]
fn failed_checkpoint_pruning_does_not_delay_later_checkpoints() {
    let (tmp, _, _, writer) = journal_writer(4, 0);
    let snapshot = |seq| snapshot_path(tmp.path(), seq);
    for i in 0..8 { writer.commit_at(draft(i), 0).unwrap(); }
    fs::remove_file(snapshot(4)).unwrap();
    fs::create_dir(snapshot(4)).unwrap();
    for i in 8..16 { writer.commit_at(draft(i), 0).unwrap(); }
    assert!(snapshot(12).is_file(), "the checkpoint was written before pruning failed");
    assert!(snapshot(16).is_file(), "the next checkpoint is still due on schedule");
}

#[test]
#[ignore = "manual checkpoint fault measurement, no timing assertion"]
fn measure_checkpoint_fault_cost() {
    use std::time::Instant;

    for blocked in [false, true] {
        let (tmp, _, _, writer) = journal_writer(4, 0);
        writer.commit_at(draft(0), 0).unwrap();
        writer.commit_at(draft(1), 0).unwrap();
        writer.commit_at(Draft::insert(NodeId(2), ElementKind::Message,
            [(attr::ROLE, Role::Assistant)], "x".repeat(2 * 1024 * 1024)), 0).unwrap();
        if blocked {
            for seq in 4..36 { fs::create_dir(snapshot_path(tmp.path(), seq)).unwrap(); }
        }
        let start = Instant::now();
        for seq in 4..36 {
            writer.commit_at(Draft::set(NodeId(1), attr::TITLE, format!("Title {seq}")), 0).unwrap();
        }
        eprintln!("2 MiB, blocked={blocked}: {:?}/patch", start.elapsed() / 32);
    }
}

#[test]
fn committed_batch_keeps_sequences_available_for_replay_and_fork() {
    let patches = history(12);
    let (dir, store, _) = store(4, &patches[..4]);
    let mut journal = Arc::new(store.open("s").unwrap());
    let path = dir.path().join("s/journal.loaj");
    let legacy = fs::read(&path).unwrap();
    assert_eq!(journal.append_batch(&patches[5..]).unwrap_err().code, Errc::Conflict);
    assert_eq!(fs::read(&path).unwrap(), legacy);
    journal.append_batch(&patches[4..]).unwrap();
    assert_eq!(journal.fork(12, "before-snapshot").unwrap().load_at(12).unwrap(), replay(&patches, 12));
    journal.write_snapshot(&replay(&patches, 12)).unwrap();
    journal.close().unwrap();
    let journal = store.open("s").unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 2);
    for seq in 4..=12 {
        assert_eq!(journal.load_at(seq).unwrap(), replay(&patches, seq));
        assert_eq!(journal.patches(seq).unwrap().map(Result::unwrap).collect::<Vec<_>>(), patches[(seq - 1) as usize..]);
        let id = format!("fork-{seq}");
        let fork = journal.fork(seq, &id).unwrap();
        assert_eq!(fork.load_at(seq).unwrap(), replay(&patches, seq));
        assert_eq!(fork.load().unwrap().root().unwrap().str_attr(attr::ID), Some(id.as_str()));
    }
    let (fork, initialized, ()) = journal.fork_initialized_owned(7, "initialized", |_| Ok((vec![draft(7)], ()))).unwrap();
    assert_eq!(initialized, fork.load().unwrap());
    journal.close().unwrap();
    flip(&path, bytes.len() as u64 - 1);
    let repaired = store.open("s").unwrap();
    assert_eq!(repaired.load().unwrap(), replay(&patches, 4));
    assert_eq!(path.metadata().unwrap().len(), legacy.len() as u64);
}

#[test]
fn recent_suffix_seeks_to_its_first_frame_and_checks_the_whole_batch() {
    let patches = history(530);
    let (dir, store, _) = store(0, &patches[..4]);
    let path = dir.path().join("s/journal.loaj");
    let mut journal = Arc::new(store.open("s").unwrap());
    for patch in &patches[4..525] { journal.append(patch).unwrap(); }
    let batch = path.metadata().unwrap().len();
    journal.append_batch(&patches[525..529]).unwrap();
    journal.append(&patches[529]).unwrap();
    journal.sync().unwrap();

    for reopen in [false, true] {
        if reopen {
            journal.close().unwrap();
            journal = Arc::new(store.open("s").unwrap());
        }
        let suffix = |seq| journal.patches(seq)?.collect::<Result<Vec<_>>>();
        assert_eq!(suffix(19).unwrap(), patches[18..]);
        flip(&path, batch - 1);
        assert_eq!(suffix(529).unwrap(), patches[528..]);
        assert_eq!(suffix(525).unwrap_err().code, Errc::Corrupt);
        flip(&path, batch - 1);
        flip(&path, batch + 8);
        assert_eq!(suffix(529).unwrap_err().code, Errc::Corrupt);
        flip(&path, batch + 8);
    }
}
