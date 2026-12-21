use crate::external_usage::{self as usage, Call};
use omgui_harness_api::quota::{LiveUsageError, QuotaLimit};
use omgui_harness_runtime::SessionConfig;
use omgui_harness_api::UsageParent;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, mpsc::{self, Sender}};
use std::time::Duration;

const BUSY_TIMEOUT: Duration = Duration::from_millis(250);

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
    pub(super) fn empty(self) -> bool {
        self.input == 0 && self.output == 0 && self.cache_read == 0
    }
}

pub(crate) struct Recorder {
    conversations: PathBuf,
    cursor: PathBuf,
    agent_dir: Option<PathBuf>,
    parent: Option<UsageParent>,
    version: Option<String>,
    worker: OnceLock<Option<Sender<Job>>>,
    warned: HashSet<String>,
}

impl Recorder {
    pub(crate) fn for_config(config: &SessionConfig) -> Option<Self> {
        let (app_data, cursor, parent) = match config.delegated_access {
            Some(_) => {
                let private = config.private_dir.as_ref()?;
                (private.join("gemini").join(super::SETTINGS_FOLDER), private.join("usage-cursor.json"), config.usage_parent.clone())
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
        Self { conversations, cursor, agent_dir, parent, version: None, worker: OnceLock::new(), warned: HashSet::new() }
    }

    pub(crate) fn set_version(&mut self, version: Option<&str>) {
        self.version = version.map(str::to_owned);
    }

    pub(crate) fn turn_end(&mut self, conversation: Option<&str>, model: Option<&str>) {
        let Some(conversation) = conversation.filter(|id| !id.is_empty()) else { return };
        if !self.version.as_deref().is_some_and(super::usage_verified) {
            if self.warned.insert(conversation.to_owned()) {
                tracing::warn!(conversation, "Antigravity usage: the running agy version's token counters aren't verified, so its usage isn't reported");
            }
            return;
        }
        let Some(agent_dir) = self.agent_dir.clone() else { return };
        if !agent_dir.join("tokenmunchers").is_dir() {
            return;
        }
        let db = self.conversations.join(format!("{conversation}.db"));
        if !db.is_file() {
            return;
        }
        let parent = self.parent.clone();
        let model = model.unwrap_or("antigravity").to_owned();
        let job = Job::Turn(Turn { conversation: conversation.to_owned(), db, agent_dir, model, ts: omgui_util_api::time::now_ms(), parent });
        let worker = self.worker.get_or_init(|| start_worker(self.cursor.clone()));
        if worker.as_ref().is_some_and(|tx| tx.send(job).is_err()) {
            self.worker.take();
        }
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        let Some(Some(tx)) = self.worker.get() else { return };
        let (done, waited) = mpsc::channel();
        if tx.send(Job::Flush(done)).is_ok() {
            let _ = waited.recv();
        }
    }
}

enum Job {
    Turn(Turn),
    #[cfg(test)]
    Flush(Sender<()>),
}

struct Turn {
    conversation: String,
    db: PathBuf,
    agent_dir: PathBuf,
    model: String,
    ts: i64,
    parent: Option<UsageParent>,
}

fn start_worker(cursor_path: PathBuf) -> Option<Sender<Job>> {
    let (tx, jobs) = mpsc::channel();
    std::thread::Builder::new().name("omgui-antigravity-usage".into()).spawn(move || {
        let next = std::fs::read(&cursor_path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        let mut state = State { cursor_path, next, warned: HashSet::new() };
        for job in jobs {
            match job {
                Job::Turn(turn) => state.report(turn),
                #[cfg(test)]
                Job::Flush(done) => {
                    let _ = done.send(());
                }
            }
        }
    }).inspect_err(|_| tracing::warn!("Antigravity usage: couldn't start the usage worker, so its usage isn't reported")).ok()?;
    Some(tx)
}

struct State {
    cursor_path: PathBuf,
    next: HashMap<String, i64>,
    warned: HashSet<String>,
}

impl State {
    fn report(&mut self, turn: Turn) {
        let conversation = &turn.conversation;
        let after = self.next.get(conversation).copied().unwrap_or(-1);
        let bad_format = "its conversation database isn't in the expected agy format, so its usage isn't reported";
        let Ok(steps) = steps(&turn.db, after) else {
            self.warn(conversation, bad_format);
            return;
        };
        let mut cursor = after;
        for step in steps {
            if step.status != TERMINAL_STATUS {
                break;
            }
            match step.usage {
                Some(Err(())) => {
                    self.warn(conversation, bad_format);
                    break;
                }
                Some(Ok(Some(tokens))) if !tokens.empty() => {
                    let call = Call {
                        id: format!("{conversation}:{}", step.idx),
                        model: &turn.model,
                        ts: turn.ts,
                        tokens,
                        parent: turn.parent.as_ref(),
                    };
                    if usage::append(&turn.agent_dir, &call).is_err() {
                        self.warn(conversation, "its usage couldn't be written to TokenMunchers' external usage file");
                        break;
                    }
                }
                _ => {}
            }
            cursor = step.idx;
        }
        if cursor <= after {
            return;
        }
        self.next.insert(conversation.clone(), cursor);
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
}

fn steps(path: &Path, after: i64) -> Result<Vec<Step>, ()> {
    let connection = rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|_| ())?;
    connection.busy_timeout(BUSY_TIMEOUT).map_err(|_| ())?;
    let mut statement = connection.prepare("SELECT idx, status, metadata FROM steps WHERE idx > ?1 ORDER BY idx").map_err(|_| ())?;
    statement.query_map([after], |row| {
        let metadata: Option<&[u8]> = row.get_ref(2)?.as_blob_or_null()?;
        Ok(Step { idx: row.get(0)?, status: row.get(1)?, usage: metadata.map(parse_usage) })
    }).and_then(Iterator::collect).map_err(|_| ())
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
pub(super) mod tests;
