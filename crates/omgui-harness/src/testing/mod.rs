pub mod acp;
mod scripted;

pub use scripted::{ScriptedAdapter, Seen};

use omgui_base_api::delegation::AccessLevel;
use omgui_codec::native::NativeCodec;
use omgui_core::MemorySink;
use omgui_core_api::{Dom, Draft, ElementKind, NodeId, Patch, PatchSink, TextUpdate, attr};
use omgui_harness_api::Answer;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_util_api::error::{Errc, Error, Result};
use serde_json::Value;
use std::{collections::BTreeMap, fs, io, path::{Path, PathBuf}, sync::Arc, time::Duration};
use tokio::sync::watch;

#[derive(Default)]
pub struct WatchSink {
    pub inner: MemorySink,
    pub seq: watch::Sender<u64>,
}

impl PatchSink for WatchSink {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        self.inner.commit_at(draft, ts).inspect(|patch| { self.seq.send_replace(patch.seq); })
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        Ok(self.inner.reconcile_text_at(node, update, ts)?.inspect(|&seq| { self.seq.send_replace(seq); }))
    }
}

impl WatchSink {
    pub async fn start(adapter: &dyn Adapter, config: SessionConfig) -> (Arc<Self>, Box<dyn HarnessSession>) {
        let sink = Arc::<Self>::default();
        let session = adapter.start(config, sink.clone()).await.unwrap();
        (sink, session)
    }

    pub async fn until(&self, what: &str, done: impl Fn(&Dom) -> bool) {
        self.wait_map(what, |dom| done(dom).then_some(())).await
    }

    pub async fn wait_map<T>(&self, what: &str, read: impl Fn(&Dom) -> Option<T>) -> T {
        let mut seq = self.seq.subscribe();
        let mut found = None;
        let wait = seq.wait_for(|_| {
            found = self.inner.with_dom(&read);
            found.is_some()
        });
        if tokio::time::timeout(Duration::from_secs(20), wait).await.is_err() {
            panic!("timed out waiting for {what}:\n{}", self.inner.with_dom(omgui_core::xml::to_string));
        }
        found.unwrap()
    }
}

pub async fn poll_until(interval_ms: u64, mut done: impl FnMut() -> bool) {
    while !done() {
        tokio::time::sleep(Duration::from_millis(interval_ms)).await;
    }
}

pub async fn pending<T: std::fmt::Debug, U>(call: impl Future<Output = T>, why: &str, observed: impl Future<Output = U>) -> U {
    tokio::select! {
        result = call => panic!("{why}: {result:?}"),
        ready = observed => ready,
    }
}

pub fn delegated(id: &str, dir: &Path, access: AccessLevel) -> SessionConfig {
    SessionConfig { session_id: id.into(), cwd: dir.to_owned(), delegated_access: Some(access), private_dir: Some(dir.join("private")), ..Default::default() }
}

pub fn waiting_decision(dom: &Dom) -> Option<NodeId> {
    dom.iter().find(|node| node.is_waiting_decision()).map(|node| node.id)
}

pub fn turn_done(dom: &Dom) -> bool {
    dom.iter().any(|node| node.kind == ElementKind::Turn && node.str_attr(attr::STATUS) == Some("done"))
}

pub fn vote(by: &str, value: &str) -> Answer {
    Answer { values: vec![value.into()], by: by.into(), reason: None }
}

pub fn allow_once(by: &str) -> Answer {
    vote(by, omgui_core_api::answer::ALLOW_ONCE)
}

pub async fn refused(adapter: &dyn Adapter, config: SessionConfig, code: Errc, expected: &[&str]) -> Arc<WatchSink> {
    let sink = Arc::<WatchSink>::default();
    let error = adapter.start(config, sink.clone()).await.err().expect("startup should be refused");
    assert_eq!(error.code, code, "{error}");
    for text in expected {
        assert!(error.message.contains(text), "expected {text:?} in {error}");
    }
    sink
}

pub fn assert_startup_error(error: &Error, code: Errc, stage: &str) {
    assert_eq!(error.code, code, "{stage}: {error}");
    assert!(error.message.contains(stage), "{stage}: {error}");
    assert!(!error.message.contains("private-startup-value"), "{stage}: {error}");
}

pub async fn startup_failures<S: PatchSink + Default + 'static, A: Adapter>(
    id: &str, cases: &[(&str, &str, Errc)], build: impl Fn(&mut SessionConfig, &FakeProcess, &str) -> A,
) {
    for &(stage, script, code) in cases {
        let fake = FakeProcess::scripted(script);
        let mut config = fake.config(id);
        let adapter = build(&mut config, &fake, stage);
        let error = adapter.start(config, Arc::<S>::default()).await.err().unwrap();
        assert_startup_error(&error, code, stage);
    }
}

pub fn round_trip<C: NativeCodec>(native: &Path) {
    let import = |path: &Path| {
        let sink = MemorySink::new();
        C::import(path, &sink).unwrap_or_else(|e| panic!("importing {}: {e}", path.display()));
        sink.dom()
    };
    let first = import(native);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join(native.file_name().unwrap_or("session".as_ref()));
    C::export(&first, &out).unwrap_or_else(|e| panic!("exporting {}: {e}", native.display()));
    assert_eq!(omgui_core::xml::to_string(&import(&out)), omgui_core::xml::to_string(&first), "{}", native.display());
}

#[track_caller]
pub fn temporary_path(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    (dir, path)
}

#[track_caller]
pub fn fixture_file(path: PathBuf, contents: impl AsRef<[u8]>) -> PathBuf {
    fs::write(&path, contents).unwrap();
    path
}

#[track_caller]
pub fn fixture_dir(path: PathBuf) -> PathBuf {
    fs::create_dir(&path).unwrap();
    path
}

#[track_caller]
pub fn fixture_tree(path: PathBuf) -> PathBuf {
    fs::create_dir_all(&path).unwrap();
    path
}

#[derive(Debug, Clone)]
pub struct FakeProcess {
    executable: PathBuf,
    root: Option<Arc<tempfile::TempDir>>,
}

impl FakeProcess {
    pub fn scripted(script: &str) -> Self {
        let (dir, fake) = Self::temporary(script).unwrap();
        Self { root: Some(Arc::new(dir)), ..fake }
    }

    pub fn dir(&self) -> &Path {
        self.root.as_ref().map_or_else(|| self.executable.parent().unwrap(), |dir| dir.path())
    }

    pub fn config(&self, id: &str) -> SessionConfig {
        SessionConfig { session_id: id.into(), cwd: self.dir().to_owned(), ..Default::default() }
    }

    pub fn temporary(script: &str) -> io::Result<(tempfile::TempDir, Self)> {
        let dir = tempfile::tempdir()?;
        let process = Self::install(dir.path(), script)?;
        Ok((dir, process))
    }

    pub fn install(dir: &Path, script: &str) -> io::Result<Self> {
        Self::named(dir, "harness", script)
    }

    pub fn named(dir: &Path, name: &str, script: &str) -> io::Result<Self> {
        assert!(Path::new(name).file_name().is_some_and(|file| file == name));
        let dir = std::path::absolute(dir)?;
        let executable = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        fs::write(dir.join("script"), script)?;
        fs::write(dir.join("version"), "19.0.0\n")?;
        let fixture = env!("OMGUI_FAKE_HARNESS");
        if !executable.is_file()
            && let Err(error) = fs::hard_link(fixture, &executable)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            fs::copy(fixture, &executable)?;
        }
        Ok(Self { executable, root: None })
    }

    pub fn executable(&self) -> &Path { &self.executable }

    fn read(&self, log: &str) -> String {
        fs::read_to_string(self.executable.with_file_name(log)).unwrap_or_default()
    }

    pub fn args(&self) -> Vec<String> {
        self.read("args").lines().map(str::to_owned).collect()
    }

    pub fn env(&self) -> BTreeMap<String, String> {
        self.read("env").lines().filter_map(|line| line.split_once('=')).map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
    }

    pub fn received(&self) -> Vec<Value> { self.received_on("stdin.log") }

    pub fn received_on_jam_lane(&self) -> Vec<Value> { self.received_on("jam.log") }

    fn received_on(&self, log: &str) -> Vec<Value> {
        self.read(log).lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
    }
}

pub fn handshake_v2() -> String {
    r#"> {"type":"ready","protocolVersion":1,"supportedProtocolVersions":[1,2],"maxFrameBytes":1048576,"maxReassembledFrameBytes":67108864,"supportsBashExcludeFromContext":true}
< negotiate_protocol neg
> {"type":"response","id":"{{neg}}","command":"negotiate_protocol","success":true,"data":{"protocolVersion":2}}
"#
    .to_owned()
}

pub const FAKE_CLAUDE: &str = env!("OMGUI_FAKE_CLAUDE");

pub fn reply(command: &str, data: &str) -> String {
    format!("< {command} {command}\n> {{\"type\":\"response\",\"id\":\"{{{{{command}}}}}\",\"command\":\"{command}\",\"success\":true,\"data\":{data}}}\n")
}

pub fn arbitrary_json() -> impl proptest::strategy::Strategy<Value = Value> {
    use proptest::prelude::*;

    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        any::<String>().prop_map(Value::String),
    ].prop_recursive(4, 64, 4, |inner| {
        let key = prop_oneof![
            any::<String>(),
            prop::sample::select(vec!["type", "id", "item", "turn", "message", "request", "text", "delta", "itemId", "turnId"])
                .prop_map(str::to_owned),
        ];
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            prop::collection::vec((key, inner), 0..5).prop_map(|pairs| Value::Object(pairs.into_iter().collect())),
        ]
    })
}

pub trait Transcript {
    fn frame(&mut self, frame: Value, writer: &omgui_core_api::writer::DomWriter);
    fn answer(&mut self, id: NodeId, reply: &Answer, writer: &omgui_core_api::writer::DomWriter);
}
