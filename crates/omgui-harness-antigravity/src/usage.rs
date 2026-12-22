use crate::external_usage::{self as usage, Call};
use omgui_harness_api::quota::{LiveUsageError, QuotaLimit};
use omgui_harness_runtime::SessionConfig;
use omgui_harness_api::UsageParent;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use omgui_util_api::LockExt;
use std::time::{Duration, Instant, SystemTime};

const BUSY_TIMEOUT: Duration = Duration::from_millis(250);
const RETRY_DELAYS: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(8), Duration::from_secs(49)];
const MAX_RETRIES: usize = 30;
const PENDING_FILE: &str = "usage-pending.json";
const CURSOR_FILE: &str = "usage-cursor.json";
const SWEEP_MAX_AGE: Duration = Duration::from_secs(13 * 12 * 60 * 60);
static REPORT_LOCK: Mutex<()> = Mutex::new(());

const TERMINAL_STATUS: i64 = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    #[cfg(test)]
    pub thinking: u64,
}

impl Tokens {
    fn empty(self) -> bool {
        self.input == 0 && self.output == 0 && self.cache_read == 0
    }
}

pub(crate) struct Recorder {
    conversations: PathBuf,
    cursor: PathBuf,
    pending: Option<PathBuf>,
    seen: Pending,
    agent_dir: Option<PathBuf>,
    parent: Option<UsageParent>,
    version: Option<String>,
    worker: Option<Worker>,
    worker_failed: bool,
    delays: [Duration; 3],
    warned: HashSet<String>,
}

impl Recorder {
    pub(crate) fn for_config(config: &SessionConfig) -> Option<Self> {
        let (app_data, cursor, parent) = match config.delegated_access {
            Some(_) => {
                let private = config.private_dir.as_ref()?;
                let recorder = Self::at(private.join("gemini").join(super::SETTINGS_FOLDER).join("conversations"), private.join(CURSOR_FILE), usage::agent_dir(), config.usage_parent.clone());
                return Some(recorder.with_pending(private.join(PENDING_FILE)));
            }
            None => (
                omgui_exec::paths::home()?.join(".gemini").join("antigravity-cli"),
                omgui_exec::paths::data_dir("omgui")?.join("antigravity-usage-cursor.json"),
                None,
            ),
        };
        Some(Self::at(app_data.join("conversations"), cursor, usage::agent_dir(), parent))
    }

    pub(crate) fn at(conversations: PathBuf, cursor: PathBuf, agent_dir: Option<PathBuf>, parent: Option<UsageParent>) -> Self {
        let seen = Pending::default();
        Self { conversations, cursor, pending: None, seen, agent_dir, parent, version: None, worker: None, worker_failed: false, delays: RETRY_DELAYS, warned: HashSet::new() }
    }

    pub(crate) fn with_pending(mut self, path: PathBuf) -> Self {
        self.seen = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        self.pending = Some(path);
        self
    }

    fn remember(&mut self, model: Option<&str>) {
        let Some(path) = &self.pending else { return };
        let next = Pending {
            version: self.version.clone(),
            model: model.map(str::to_owned).or_else(|| self.seen.model.clone()),
            session_id: self.parent.as_ref().map(|parent| parent.session_id.clone()),
            session_file: self.parent.as_ref().and_then(|parent| parent.session_file.clone()),
        };
        if next == self.seen && path.is_file() {
            return;
        }
        if serde_json::to_vec(&next).ok().is_some_and(|bytes| omgui_fs::write_atomic(path, &bytes, None).is_ok()) {
            self.seen = next;
        } else {
            tracing::warn!("Antigravity usage: couldn't save the recovery record");
        }
    }

    pub(crate) fn set_version(&mut self, version: Option<&str>) {
        self.version = version.map(str::to_owned);
        self.remember(None);
    }

    fn verified(&self) -> bool {
        self.version.as_deref().is_some_and(super::usage_verified)
    }

    fn worker(&mut self) -> Option<&Worker> {
        if self.worker.is_none() && !self.worker_failed {
            match Worker::start(self.cursor.clone(), self.delays) {
                Some(worker) => self.worker = Some(worker),
                None => {
                    self.worker_failed = true;
                    tracing::warn!("Antigravity usage: couldn't start the usage worker, so its usage isn't reported");
                }
            }
        }
        self.worker.as_ref()
    }

    pub(crate) fn turn_end(&mut self, conversation: Option<&str>, model: Option<&str>) {
        let Some(conversation) = conversation.filter(|id| valid_conversation(id)) else { return };
        self.remember(model);
        if !self.verified() {
            self.warn(conversation, "the running agy version's token counters aren't verified, so its usage isn't reported");
            return;
        }
        let Some(agent_dir) = self.agent_dir.clone() else { return };
        if !agent_dir.join("tokenmunchers").is_dir() {
            return;
        }
        let db = self.conversations.join(format!("{conversation}.db"));
        let parent = self.parent.clone();
        let model = model.unwrap_or("antigravity").to_owned();
        let job = Job::Turn(Turn { conversation: conversation.to_owned(), db, agent_dir, model, ts: omgui_util_api::time::now_ms(), parent, earliest: None });
        if self.worker().is_some_and(|worker| worker.tx.send(job).is_err()) {
            self.worker = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn with_retry_delays(mut self, delays: [Duration; 3]) -> Self {
        self.delays = delays;
        self
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        let Some(worker) = self.worker.as_ref() else { return };
        let (done, waited) = mpsc::channel();
        if worker.tx.send(Job::Flush(done)).is_ok() {
            let _ = waited.recv();
        }
    }

    fn warn(&mut self, conversation: &str, reason: &str) {
        if self.warned.insert(conversation.to_owned()) {
            tracing::warn!(conversation, "Antigravity usage: {reason}");
        }
    }
}

struct Worker {
    tx: Sender<Job>,
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.worker.is_none() && self.verified()
            && let Some(dir) = self.pending.as_deref().and_then(Path::parent)
            && let Some(agent_dir) = self.agent_dir.as_ref().filter(|path| path.join("tokenmunchers").is_dir())
        {
            let (dir, agent_dir) = (dir.to_owned(), agent_dir.clone());
            let _ = std::thread::Builder::new().name("omgui-antigravity-usage-close".into())
                .spawn(move || sweep_directory(&dir, &agent_dir));
        }
    }
}

enum Job {
    Turn(Turn),
    #[cfg(test)]
    Flush(Sender<()>),
}

#[derive(Clone)]
struct Turn {
    conversation: String,
    db: PathBuf,
    agent_dir: PathBuf,
    model: String,
    ts: i64,
    parent: Option<UsageParent>,
    earliest: Option<i64>,
}

struct Retry {
    turn: Turn,
    attempt: usize,
    due: Instant,
    cursor: i64,
}

impl Worker {
    fn start(cursor: PathBuf, delays: [Duration; 3]) -> Option<Self> {
        let (tx, jobs) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("omgui-antigravity-usage".into()).spawn(move || {
            let mut state = State::new(cursor);
            let mut retries: HashMap<String, Retry> = HashMap::new();
            let mut latest = HashMap::new();
            loop {
                let next = retries.values().map(|retry| retry.due).min();
                let job = match next {
                    Some(due) => jobs.recv_timeout(due.saturating_duration_since(Instant::now())),
                    None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match job {
                    Ok(Job::Turn(turn)) => {
                        retries.remove(&turn.conversation);
                        latest.insert(turn.conversation.clone(), turn.clone());
                        let outcome = state.report(&turn);
                        schedule(&mut retries, turn, outcome, 0, -1, &delays);
                    }
                    #[cfg(test)]
                    Ok(Job::Flush(done)) => {
                        let _ = done.send(());
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        let now = Instant::now();
                        let due: Vec<String> = retries.iter().filter(|(_, retry)| retry.due <= now).map(|(id, _)| id.clone()).collect();
                        for id in due {
                            let Some(retry) = retries.remove(&id) else { continue };
                            let outcome = state.report(&retry.turn);
                            schedule(&mut retries, retry.turn, outcome, retry.attempt + 1, retry.cursor, &delays);
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        for turn in latest.values() {
                            state.report(turn);
                        }
                        break;
                    }
                }
            }
        });
        spawned.ok().map(|_| Self { tx })
    }
}

fn schedule(retries: &mut HashMap<String, Retry>, turn: Turn, outcome: Outcome, attempt: usize, previous: i64, delays: &[Duration; 3]) {
    let cursor = match outcome {
        Outcome::Waiting(cursor) => cursor,
        Outcome::Done => previous,
    };
    let delay = match delays.get(attempt) {
        Some(delay) => *delay,
        None if attempt < MAX_RETRIES && cursor > previous => delays[delays.len() - 1],
        None => return,
    };
    retries.insert(turn.conversation.clone(), Retry { turn, attempt, due: Instant::now() + delay, cursor });
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Done,
    Waiting(i64),
}

#[derive(Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Pending {
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    session_file: Option<PathBuf>,
}

fn valid_conversation(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

pub fn sweep_delegated(root: &Path) {
    let Some(agent_dir) = usage::agent_dir() else { return };
    sweep_delegated_into(root, &agent_dir);
}

fn sweep_delegated_into(root: &Path, agent_dir: &Path) {
    if !agent_dir.join("tokenmunchers").is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            sweep_directory(&entry.path(), agent_dir);
        }
    }
}

fn sweep_directory(dir: &Path, agent_dir: &Path) {
    let marker = std::fs::read(dir.join(PENDING_FILE));
    let (pending, legacy) = match marker {
        Ok(bytes) => {
            let Ok(pending) = serde_json::from_slice::<Pending>(&bytes) else { return };
            if !pending.version.as_deref().is_some_and(super::usage_verified) {
                return;
            }
            (pending, false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Pending::default(), true),
        Err(_) => return,
    };
    let conversations = dir.join("gemini").join(super::SETTINGS_FOLDER).join("conversations");
    let Ok(databases) = std::fs::read_dir(conversations) else { return };
    let parent = pending.session_id.map(|session_id| UsageParent { session_id, session_file: pending.session_file });
    let mut state = State::new(dir.join(CURSOR_FILE));
    if legacy {
        state.load();
    }
    let earliest = omgui_util_api::time::now_ms() - SWEEP_MAX_AGE.as_millis() as i64;
    for database in databases.flatten() {
        let db = database.path();
        let Some(conversation) = db.file_stem().and_then(|name| name.to_str()).filter(|id| valid_conversation(id)) else { continue };
        if db.extension().is_none_or(|ext| ext != "db") || !database.file_type().is_ok_and(|kind| kind.is_file()) ||
            (legacy && !state.next.contains_key(conversation)) {
            continue;
        }
        let modified = database.metadata().and_then(|meta| meta.modified()).ok()
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .and_then(|time| i64::try_from(time.as_millis()).ok());
        let ts = modified.unwrap_or(0);
        if ts < earliest {
            continue;
        }
        let model = pending.model.clone().unwrap_or_else(|| "antigravity".to_owned());
        let turn = Turn { conversation: conversation.to_owned(), db, agent_dir: agent_dir.to_owned(), model, ts, parent: parent.clone(), earliest: Some(earliest) };
        state.report(&turn);
    }
}

struct State {
    cursor_path: PathBuf,
    next: HashMap<String, i64>,
    warned: HashSet<String>,
}

impl State {
    fn new(cursor_path: PathBuf) -> Self {
        Self { cursor_path, next: HashMap::new(), warned: HashSet::new() }
    }

    fn report(&mut self, turn: &Turn) -> Outcome {
        let _report = REPORT_LOCK.locked();
        self.load();
        let after = self.next.get(&turn.conversation).copied().unwrap_or(-1);
        if !turn.db.is_file() {
            return Outcome::Waiting(after);
        }
        let steps = match steps(&turn.db, after) {
            Ok(steps) => steps,
            Err(()) => {
                self.warn(&turn.conversation, "its conversation database isn't in the expected agy format, so its usage isn't reported");
                return Outcome::Done;
            }
        };
        let mut cursor = after;
        for step in steps {
            if step.status != TERMINAL_STATUS {
                self.persist(&turn.conversation, after, cursor);
                return Outcome::Waiting(cursor);
            }
            match step.usage {
                None | Some(Ok(None)) => cursor = step.idx,
                Some(Ok(Some(tokens))) if tokens.empty() => cursor = step.idx,
                Some(Ok(Some(tokens))) => {
                    let ts = step.completed.unwrap_or(turn.ts);
                    if turn.earliest.is_some_and(|earliest| ts < earliest) {
                        cursor = step.idx;
                        continue;
                    }
                    let call = Call {
                        source: "agy",
                        id: format!("{}:{}", turn.conversation, step.idx),
                        provider: "google-antigravity",
                        model: turn.model.clone(),
                        ts,
                        input: tokens.input,
                        output: tokens.output,
                        cache_read: tokens.cache_read,
                        session_id: turn.parent.as_ref().map(|parent| parent.session_id.clone()),
                        session_file: turn.parent.as_ref().and_then(|parent| parent.session_file.clone()),
                    };
                    if usage::append(&turn.agent_dir, &call).is_err() {
                        self.warn(&turn.conversation, "its usage couldn't be written to TokenMunchers' external usage file");
                        self.persist(&turn.conversation, after, cursor);
                        return Outcome::Done;
                    }
                    cursor = step.idx;
                }
                Some(Err(())) => {
                    self.warn(&turn.conversation, "its conversation database isn't in the expected agy format, so its usage isn't reported");
                    self.persist(&turn.conversation, after, cursor);
                    return Outcome::Done;
                }
            }
        }
        self.persist(&turn.conversation, after, cursor);
        Outcome::Done
    }

    fn load(&mut self) {
        let Ok(bytes) = std::fs::read(&self.cursor_path) else { return };
        if let Ok(cursor) = serde_json::from_slice::<HashMap<String, i64>>(&bytes) {
            for (id, idx) in cursor {
                self.next.entry(id).and_modify(|old| *old = (*old).max(idx)).or_insert(idx);
            }
        }
    }

    fn persist(&mut self, conversation: &str, after: i64, cursor: i64) {
        if cursor <= after {
            return;
        }
        self.next.insert(conversation.to_owned(), cursor);
        let Ok(bytes) = serde_json::to_vec(&self.next) else { return };
        if omgui_fs::write_atomic(&self.cursor_path, &bytes, None).is_err() {
            self.warn(conversation, "its usage cursor couldn't be saved, so calls may be reported again");
        }
    }

    fn warn(&mut self, conversation: &str, reason: &str) {
        if self.warned.insert(conversation.to_owned()) {
            tracing::warn!(conversation, "Antigravity usage: {reason}");
        }
    }
}

struct Step {
    idx: i64,
    status: i64,
    usage: Option<Result<Option<Tokens>, ()>>,
    completed: Option<i64>,
}

fn steps(path: &Path, after: i64) -> Result<Vec<Step>, ()> {
    let connection = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| ())?;
    connection.busy_timeout(BUSY_TIMEOUT).map_err(|_| ())?;
    let mut statement = connection.prepare("SELECT idx, status, metadata FROM steps WHERE idx > ?1 ORDER BY idx").map_err(|_| ())?;
    let rows = statement
        .query_map([after], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<Vec<u8>>>(2)?)))
        .map_err(|_| ())?;
    let mut found = Vec::new();
    for row in rows {
        let (idx, status, metadata) = row.map_err(|_| ())?;
        found.push(Step { idx, status, usage: metadata.as_deref().map(parse_usage), completed: metadata.as_deref().and_then(completed_ms) });
    }
    Ok(found)
}

fn parse_usage(metadata: &[u8]) -> Result<Option<Tokens>, ()> {
    let mut usage = None;
    let mut fields = Fields::new(metadata);
    while let Some((number, value)) = fields.next() {
        if number != 9 {
            continue;
        }
        let Value::Bytes(message) = value else { return Err(()) };
        usage = Some(tokens(message)?);
    }
    if fields.bad {
        return Err(());
    }
    Ok(usage)
}

fn completed_ms(metadata: &[u8]) -> Option<i64> {
    let mut fields = Fields::new(metadata);
    let mut completed = None;
    while let Some((number, value)) = fields.next() {
        if let (8, Value::Bytes(message)) = (number, value) {
            completed = timestamp_ms(message);
        }
    }
    completed.filter(|_| !fields.bad)
}

fn timestamp_ms(message: &[u8]) -> Option<i64> {
    let mut fields = Fields::new(message);
    let (mut seconds, mut nanos) = (None, 0u64);
    while let Some((number, value)) = fields.next() {
        match (number, value) {
            (1, Value::Varint(value)) => seconds = Some(value),
            (2, Value::Varint(value)) => nanos = value,
            _ => {}
        }
    }
    let seconds = i64::try_from(seconds.filter(|_| !fields.bad && nanos < 1_000_000_000)?).ok()?;
    seconds.checked_mul(1000)?.checked_add(i64::try_from(nanos / 1_000_000).ok()?)
}

fn tokens(message: &[u8]) -> Result<Tokens, ()> {
    let mut tokens = Tokens::default();
    let mut fields = Fields::new(message);
    while let Some((number, value)) = fields.next() {
        let known = matches!(number, 2 | 3 | 5 | 9);
        let Value::Varint(value) = value else {
            if known {
                return Err(());
            }
            continue;
        };
        match number {
            2 => tokens.input = value,
            3 => tokens.output = value,
            5 => tokens.cache_read = value,
            #[cfg(test)]
            9 => tokens.thinking = value,
            _ => {}
        }
    }
    if fields.bad {
        return Err(());
    }
    Ok(tokens)
}

enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

struct Fields<'a> {
    rest: &'a [u8],
    bad: bool,
}

impl<'a> Fields<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes, bad: false }
    }

    fn next(&mut self) -> Option<(u64, Value<'a>)> {
        if self.rest.is_empty() {
            return None;
        }
        match field(&mut self.rest) {
            Ok(field) => Some(field),
            Err(()) => {
                self.bad = true;
                self.rest = &[];
                None
            }
        }
    }
}

fn field<'a>(bytes: &mut &'a [u8]) -> Result<(u64, Value<'a>), ()> {
    let key = varint(bytes)?;
    let number = key >> 3;
    if number == 0 {
        return Err(());
    }
    match key & 7 {
        0 => Ok((number, Value::Varint(varint(bytes)?))),
        2 => {
            let length = usize::try_from(varint(bytes)?).map_err(|_| ())?;
            if length > bytes.len() {
                return Err(());
            }
            let (value, rest) = bytes.split_at(length);
            *bytes = rest;
            Ok((number, Value::Bytes(value)))
        }
        _ => Err(()),
    }
}

fn varint(bytes: &mut &[u8]) -> Result<u64, ()> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first().ok_or(())?;
        *bytes = rest;
        if shift == 63 && byte > 1 {
            return Err(());
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(())
}

const LIVE_USAGE_TIMEOUT: Duration = Duration::from_secs(15);

fn parse_live(json: &str) -> Option<Vec<QuotaLimit>> {
    let root = serde_json::from_str::<serde_json::Value>(json).ok()?;
    if root.get("status").is_some_and(|status| status.as_str() != Some("SUCCESS")) {
        return None;
    }
    let command = root.get("command")?.as_object()?;
    if command.get("name").is_some_and(|name| name.as_str() != Some("usage")) {
        return None;
    }
    let groups = command.get("data")?.get("groups")?.as_array()?;
    let mut limits = Vec::new();
    for group in groups {
        let group = group.as_object()?;
        let buckets = group.get("buckets")?.as_array()?;
        let group_name = group.get("name").and_then(serde_json::Value::as_str).and_then(clean_label);
        for bucket in buckets {
            let bucket = bucket.as_object()?;
            let Some(window) = map_window(bucket.get("window")?.as_str()?) else { continue };
            let remaining = bucket.get("remaining_fraction")?.as_f64().filter(|v| v.is_finite())?;
            let fraction = (1.0 - remaining).clamp(0.0, 1.0) as f32;
            let resets_at = bucket.get("reset_time").and_then(serde_json::Value::as_str).and_then(|s| omgui_time::parse_iso_ms(s.trim()));
            let label = match group_name {
                Some(name) => format!("{name} · {window}"),
                None => window.to_owned(),
            };
            limits.push(QuotaLimit { label, window, fraction, resets_at });
        }
    }
    Some(limits)
}

fn clean_label(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty() && !trimmed.contains('@') && !trimmed.chars().any(char::is_control)).then_some(trimmed)
}

fn map_window(raw: &str) -> Option<&'static str> {
    match raw.trim() {
        "5h" => Some("5h"),
        "weekly" => Some("7d"),
        _ => None,
    }
}

pub async fn fetch_live(program: &Path) -> Result<Vec<QuotaLimit>, LiveUsageError> {
    fetch_live_with_timeout(program, LIVE_USAGE_TIMEOUT).await
}

async fn fetch_live_with_timeout(program: &Path, timeout: Duration) -> Result<Vec<QuotaLimit>, LiveUsageError> {
    let args = ["usage".to_owned(), "--json".to_owned()];
    let env = [("AGY_CLI_DISABLE_AUTO_UPDATE".to_owned(), "true".to_owned())];
    let command = omgui_exec::exec::command(program, &args, &env, None);
    let mut command = omgui_workload::track_tokio(command, omgui_workload::Owner::Job("Antigravity usage".into()))
        .map_err(|err| LiveUsageError::Read(format!("could not track command ({})", err.kind())))?;
    let output = tokio::time::timeout(timeout, omgui_exec::exec::output(&mut command))
        .await
        .map_err(|_| LiveUsageError::Timeout)?
        .map_err(|err| LiveUsageError::Read(format!("command failed ({})", err.kind())))?;
    if !output.status.success() {
        return Err(LiveUsageError::Read(output.status.to_string()));
    }
    std::str::from_utf8(&output.stdout).ok().and_then(parse_live)
        .ok_or_else(|| LiveUsageError::Read("invalid usage response".into()))
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
