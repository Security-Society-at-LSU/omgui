use omgui_harness_runtime::usage_report::{self, CallTokens, ReportedCall};
use omgui_harness_api::quota::{LiveUsageError, QuotaLimit};
use omgui_harness_runtime::SessionConfig;
use omgui_harness_api::UsageParent;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, mpsc::{self, RecvTimeoutError, Sender}};
use std::time::{Duration, Instant, SystemTime};
use omgui_util_api::LockExt;

const BUSY_TIMEOUT: Duration = Duration::from_millis(250);
const RETRY_DELAYS: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(8), Duration::from_secs(49)];
const MAX_RETRIES: usize = 30;
const PENDING_FILE: &str = "usage-pending.json";
const CURSOR_FILE: &str = "usage-cursor.json";
const SWEEP_MAX_AGE: Duration = Duration::from_secs(13 * 12 * 60 * 60);
const SWEEP_QUIET: Duration = Duration::from_secs(60 * 60);
static REPORT_LOCK: Mutex<()> = Mutex::new(());

const DONE: i64 = 3;
const CANCELLED: i64 = 6;
const FAILED: i64 = 7;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    #[cfg(test)]
    pub thinking: u64,
}

impl Tokens {
    pub(super) fn empty(self) -> bool {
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
    worker: OnceLock<Option<Sender<Job>>>,
    #[cfg(test)]
    manual_retries: bool,
    warned: HashSet<String>,
}

impl Recorder {
    pub(crate) fn for_config(config: &SessionConfig) -> Option<Self> {
        let (app_data, cursor, parent) = match config.delegated_access {
            Some(_) => {
                let private = config.private_dir.as_ref()?;
                let conversations = private.join("gemini").join(super::SETTINGS_FOLDER).join("conversations");
                return Some(Self::at(conversations, private.join(CURSOR_FILE), usage_report::agent_dir(), config.usage_parent.clone())
                    .with_pending(private.join(PENDING_FILE)));
            }
            None => (
                omgui_exec::paths::home()?.join(".gemini").join("antigravity-cli"),
                omgui_exec::paths::data_dir("omgui")?.join("antigravity-usage-cursor.json"),
                None,
            ),
        };
        Some(Self::at(app_data.join("conversations"), cursor, usage_report::agent_dir(), parent))
    }

    pub(crate) fn at(conversations: PathBuf, cursor: PathBuf, agent_dir: Option<PathBuf>, parent: Option<UsageParent>) -> Self {
        Self {
            conversations, cursor, pending: None, seen: Pending::default(), agent_dir, parent, version: None,
            worker: OnceLock::new(), warned: HashSet::new(),
            #[cfg(test)]
            manual_retries: false,
        }
    }

    pub(crate) fn with_pending(mut self, path: PathBuf) -> Self {
        self.seen = omgui_fs::read_json(&path).ok().flatten().unwrap_or_default();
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

    fn verified(&self) -> bool { self.version.as_deref().is_some_and(super::usage_verified) }

    pub(crate) fn turn_end(&mut self, conversation: Option<&str>, model: Option<&str>) {
        let Some(conversation) = conversation.filter(|id| valid_conversation(id)) else { return };
        self.remember(model);
        if !self.verified() {
            if self.warned.insert(conversation.to_owned()) {
                tracing::warn!(conversation, "Antigravity usage: the running agy version's token counters aren't verified, so its usage isn't reported");
            }
            return;
        }
        let Some(agent_dir) = self.agent_dir.as_ref().filter(|dir| dir.join("tokenmunchers").is_dir()) else { return };
        let db = self.conversations.join(format!("{conversation}.db"));
        let model = model.unwrap_or("antigravity").to_owned();
        let job = Job::Turn(Turn { conversation: conversation.to_owned(), db, model, ts: omgui_util_api::time::now_ms() });
        let worker = self.worker.get_or_init(|| {
            start_worker(
                State::new(self.cursor.clone(), agent_dir.clone(), self.parent.clone(), None),
                #[cfg(test)]
                self.manual_retries,
            )
        });
        if worker.as_ref().is_some_and(|tx| tx.send(job).is_err()) {
            self.worker.take();
        }
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        let Some(Some(tx)) = self.worker.get() else { return };
        let (done, waited) = mpsc::channel();
        tx.send(Job::Flush(done)).unwrap();
        waited.recv().unwrap();
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.worker.get().is_none_or(Option::is_none) && self.verified()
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
    #[cfg(test)]
    Retry,
}

#[derive(Clone)]
struct Turn {
    conversation: String,
    db: PathBuf,
    model: String,
    ts: i64,
}

struct Retry {
    turn: Turn,
    attempt: usize,
    due: Instant,
    cursor: i64,
}

fn start_worker(mut state: State, #[cfg(test)] manual_retries: bool) -> Option<Sender<Job>> {
    let (tx, jobs) = mpsc::channel();
    std::thread::Builder::new().name("omgui-antigravity-usage".into()).spawn(move || {
        let mut retries: HashMap<String, Retry> = HashMap::new();
        let mut latest = HashMap::new();
        loop {
            let deadline = retries.values().map(|retry| retry.due).min();
            #[cfg(test)]
            let timer = deadline.filter(|_| !manual_retries);
            #[cfg(not(test))]
            let timer = deadline;
            let job = match timer {
                Some(due) => jobs.recv_timeout(due.saturating_duration_since(Instant::now())),
                None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let now = match job {
                Ok(Job::Turn(turn)) => {
                    retries.remove(&turn.conversation);
                    latest.insert(turn.conversation.clone(), turn.clone());
                    let outcome = state.report(&turn);
                    schedule(&mut retries, turn, outcome, 0, -1);
                    continue;
                }
                #[cfg(test)]
                Ok(Job::Flush(done)) => {
                    let _ = done.send(());
                    continue;
                }
                #[cfg(test)]
                Ok(Job::Retry) => deadline.expect("no pending retry"),
                Err(RecvTimeoutError::Timeout) => Instant::now(),
                Err(RecvTimeoutError::Disconnected) => {
                    state.closed = true;
                    for turn in latest.values() { state.report(turn); }
                    break;
                }
            };
            let due: Vec<_> = retries.extract_if(|_, retry| retry.due <= now).collect();
            for (_, retry) in due {
                let outcome = state.report(&retry.turn);
                schedule(&mut retries, retry.turn, outcome, retry.attempt + 1, retry.cursor);
            }
        }
    }).inspect_err(|_| tracing::warn!("Antigravity usage: couldn't start the usage worker, so its usage isn't reported")).ok()?;
    Some(tx)
}

fn schedule(retries: &mut HashMap<String, Retry>, turn: Turn, outcome: Outcome, attempt: usize, previous: i64) {
    let cursor = match outcome {
        Outcome::Waiting(cursor) => cursor,
        Outcome::Done => previous,
    };
    let delay = match RETRY_DELAYS.get(attempt) {
        Some(delay) => *delay,
        None if attempt < MAX_RETRIES && cursor > previous => RETRY_DELAYS[RETRY_DELAYS.len() - 1],
        None => return,
    };
    retries.insert(turn.conversation.clone(), Retry { turn, attempt, due: Instant::now() + delay, cursor });
}

enum Outcome {
    Done,
    Waiting(i64),
}

#[derive(Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Pending {
    version: Option<String>,
    model: Option<String>,
    session_id: Option<String>,
    session_file: Option<PathBuf>,
}

fn valid_conversation(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

pub fn sweep_delegated(root: &Path) {
    let Some(agent_dir) = usage_report::agent_dir() else { return };
    sweep_delegated_into(root, &agent_dir);
}

fn sweep_delegated_into(root: &Path, agent_dir: &Path) {
    if !agent_dir.join("tokenmunchers").is_dir() {
        return;
    }
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            sweep_directory(&entry.path(), agent_dir);
        }
    }
}

fn sweep_directory(dir: &Path, agent_dir: &Path) {
    let Ok(pending) = omgui_fs::read_json::<Pending>(&dir.join(PENDING_FILE)) else { return };
    let legacy = pending.is_none();
    let pending = pending.unwrap_or_default();
    if !legacy && !pending.version.as_deref().is_some_and(super::usage_verified) {
        return;
    }
    let conversations = dir.join("gemini").join(super::SETTINGS_FOLDER).join("conversations");
    let Ok(databases) = std::fs::read_dir(conversations) else { return };
    let parent = pending.session_id.map(|session_id| UsageParent { session_id, session_file: pending.session_file });
    let now = omgui_util_api::time::now_ms();
    let earliest = now - SWEEP_MAX_AGE.as_millis() as i64;
    let mut state = State::new(dir.join(CURSOR_FILE), agent_dir.to_owned(), parent, Some(earliest));
    if legacy {
        state.load();
    }
    let model = pending.model.unwrap_or_else(|| "antigravity".to_owned());
    for database in databases.flatten() {
        let db = database.path();
        let Some(conversation) = db.file_stem().and_then(|name| name.to_str()).filter(|id| valid_conversation(id)) else { continue };
        if db.extension().is_none_or(|ext| ext != "db") || !database.file_type().is_ok_and(|kind| kind.is_file())
            || (legacy && !state.next.contains_key(conversation)) {
            continue;
        }
        let ts = database.metadata().and_then(|meta| meta.modified()).ok()
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .and_then(|time| i64::try_from(time.as_millis()).ok())
            .unwrap_or(0);
        if ts >= earliest {
            state.closed = ts <= now - SWEEP_QUIET.as_millis() as i64;
            state.report(&Turn { conversation: conversation.to_owned(), db, model: model.clone(), ts });
        }
    }
}

struct State {
    cursor_path: PathBuf,
    agent_dir: PathBuf,
    parent: Option<UsageParent>,
    earliest: Option<i64>,
    closed: bool,
    next: HashMap<String, i64>,
    warned: HashSet<String>,
}

impl State {
    fn new(cursor_path: PathBuf, agent_dir: PathBuf, parent: Option<UsageParent>, earliest: Option<i64>) -> Self {
        Self { cursor_path, agent_dir, parent, earliest, closed: false, next: HashMap::new(), warned: HashSet::new() }
    }

    fn load(&mut self) {
        let Ok(Some(saved)) = omgui_fs::read_json::<HashMap<String, i64>>(&self.cursor_path) else { return };
        for (id, idx) in saved {
            self.next.entry(id).and_modify(|old| *old = (*old).max(idx)).or_insert(idx);
        }
    }

    fn report(&mut self, turn: &Turn) -> Outcome {
        let _report = REPORT_LOCK.locked();
        self.load();
        let conversation = turn.conversation.as_str();
        let after = self.next.get(conversation).copied().unwrap_or(-1);
        if !turn.db.is_file() {
            return Outcome::Waiting(after);
        }
        let bad_format = "its conversation database isn't in the expected agy format, so its usage isn't reported";
        let Ok(steps) = steps(&turn.db, after) else {
            self.warn(conversation, bad_format);
            return Outcome::Done;
        };
        let mut cursor = after;
        let mut outcome = Outcome::Done;
        for step in steps {
            if !matches!(step.status, DONE | CANCELLED | FAILED) && !(self.closed && step.completed.is_some()) {
                outcome = Outcome::Waiting(cursor);
                break;
            }
            let Ok(counters) = step.usage else {
                self.warn(conversation, bad_format);
                break;
            };
            let ts = step.completed.unwrap_or(turn.ts);
            if let Some(tokens) = counters.filter(|tokens| !tokens.empty())
                && self.earliest.is_none_or(|earliest| ts >= earliest) {
                let call = ReportedCall {
                    source: "agy",
                    harness: None,
                    id: format!("{conversation}:{}", step.idx),
                    provider: "google-antigravity",
                    model: &turn.model,
                    ts,
                    tokens: CallTokens { input: tokens.input, output: tokens.output, cache_read: tokens.cache_read, cache_write: 0 },
                    session_id: None,
                    parent: self.parent.as_ref(),
                };
                if usage_report::append(&self.agent_dir, &call).is_err() {
                    self.warn(conversation, "its usage couldn't be written to TokenMunchers' external usage file");
                    break;
                }
            }
            cursor = step.idx;
        }
        if cursor > after {
            self.next.insert(conversation.to_owned(), cursor);
            if serde_json::to_vec(&self.next).is_ok_and(|bytes| omgui_fs::write_atomic(&self.cursor_path, &bytes, None).is_err()) {
                self.warn(conversation, "its usage cursor couldn't be saved, so calls may be reported again");
            }
        }
        outcome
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
    usage: Result<Option<Tokens>, ()>,
    completed: Option<i64>,
}

fn steps(path: &Path, after: i64) -> rusqlite::Result<Vec<Step>> {
    let connection = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    let mut statement = connection.prepare("SELECT idx, status, metadata FROM steps WHERE idx > ?1 ORDER BY idx")?;
    statement.query_map([after], |row| {
        let metadata: Option<&[u8]> = row.get_ref(2)?.as_blob_or_null()?;
        Ok(Step { idx: row.get(0)?, status: row.get(1)?, usage: metadata.map_or(Ok(None), parse_usage), completed: metadata.and_then(completed_ms) })
    })?.collect()
}

fn parse_usage(mut metadata: &[u8]) -> Result<Option<Tokens>, ()> {
    let mut usage = None;
    while !metadata.is_empty() {
        match field(&mut metadata)? {
            (9, Value::Bytes(message)) => usage = Some(tokens(message)?),
            (9, _) => return Err(()),
            _ => {}
        }
    }
    Ok(usage)
}

fn completed_ms(mut metadata: &[u8]) -> Option<i64> {
    let mut completed = None;
    while !metadata.is_empty() {
        if let (8, Value::Bytes(message)) = field(&mut metadata).ok()? { completed = timestamp_ms(message); }
    }
    completed
}

fn timestamp_ms(mut message: &[u8]) -> Option<i64> {
    let (mut seconds, mut nanos) = (None, 0);
    while !message.is_empty() {
        match field(&mut message).ok()? {
            (1, Value::Varint(value)) => seconds = Some(value),
            (2, Value::Varint(value)) => nanos = value,
            _ => {}
        }
    }
    let seconds = i64::try_from(seconds.filter(|_| nanos < 1_000_000_000)?).ok()?;
    seconds.checked_mul(1000)?.checked_add(i64::try_from(nanos / 1_000_000).ok()?)
}

fn tokens(mut message: &[u8]) -> Result<Tokens, ()> {
    let mut tokens = Tokens::default();
    while !message.is_empty() {
        match field(&mut message)? {
            (2, Value::Varint(value)) => tokens.input = value,
            (3, Value::Varint(value)) => tokens.output = value,
            (5, Value::Varint(value)) => tokens.cache_read = value,
            #[cfg(test)]
            (9, Value::Varint(value)) => tokens.thinking = value,
            (2 | 3 | 5 | 9, Value::Bytes(_)) => return Err(()),
            _ => {}
        }
    }
    Ok(tokens)
}

enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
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
            Ok((number, Value::Bytes(bytes.split_off(..length).ok_or(())?)))
        }
        _ => Err(()),
    }
}

fn varint(bytes: &mut &[u8]) -> Result<u64, ()> {
    let input = *bytes;
    prost::encoding::decode_varint(bytes).map_err(|_| *bytes = &input[input.len().min(10)..])
}

const LIVE_USAGE_TIMEOUT: Duration = Duration::from_secs(15);

fn parse_live(json: &str) -> Option<Vec<QuotaLimit>> {
    let root = serde_json::from_str::<serde_json::Value>(json).ok()?;
    let command = root.get("command")?;
    if root.get("status").is_some_and(|status| status != "SUCCESS") || command.get("name").is_some_and(|name| name != "usage") {
        return None;
    }
    let groups = command.get("data")?.get("groups")?.as_array()?;
    let mut limits = Vec::new();
    for group in groups {
        let buckets = group.get("buckets")?.as_array()?;
        let group_name = group.get("name").and_then(serde_json::Value::as_str).and_then(clean_label);
        for bucket in buckets {
            let window = match bucket.get("window")?.as_str()?.trim() {
                "5h" => "5h",
                "weekly" => "7d",
                _ => continue,
            };
            let remaining = bucket.get("remaining_fraction")?.as_f64().filter(|v| v.is_finite())?;
            let fraction = (1.0 - remaining).clamp(0.0, 1.0) as f32;
            let resets_at = bucket.get("reset_time").and_then(serde_json::Value::as_str).and_then(|s| omgui_time::parse_iso_ms(s.trim()));
            let label = group_name.map_or_else(|| window.to_owned(), |name| format!("{name}: {window}"));
            limits.push(QuotaLimit { label, window, fraction, resets_at });
        }
    }
    Some(limits)
}

fn clean_label(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty() && !trimmed.contains('@') && !trimmed.chars().any(char::is_control)).then_some(trimmed)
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
pub(super) mod tests;
