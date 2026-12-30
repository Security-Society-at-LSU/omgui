use crate::{SessionConfig, platform::file_identity};
use omgui_harness_api::UsageParent;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

const ATTEMPTS: usize = 3;
const MAX_ID: usize = 128;
const MUNCH_ROUTE: &str = "/_tm/";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallTokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

pub struct ReportedCall<'a> {
    pub source: &'a str,
    pub harness: Option<&'a str>,
    pub id: String,
    pub provider: &'a str,
    pub model: &'a str,
    pub ts: i64,
    pub tokens: CallTokens,
    pub session_id: Option<&'a str>,
    pub parent: Option<&'a UsageParent>,
}

pub fn agent_dir() -> Option<PathBuf> {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| omgui_exec::paths::home().map(|home| home.join(".omp").join("agent")))
}

pub fn routed_through_munch(url: &str) -> bool { url.contains(MUNCH_ROUTE) }

pub fn append(agent_dir: &Path, call: &ReportedCall<'_>) -> std::io::Result<()> {
    append_with(agent_dir, call, || {})
}

fn append_with(agent_dir: &Path, call: &ReportedCall<'_>, mut before_write: impl FnMut()) -> std::io::Result<()> {
    if call.tokens == CallTokens::default() {
        return Ok(());
    }
    let dir = agent_dir.join("tokenmunchers");
    if !dir.is_dir() {
        return Ok(());
    }
    let mut line = json!({
        "v": 1,
        "source": call.source,
        "id": call.id,
        "provider": call.provider,
        "model": call.model,
        "ts": call.ts,
        "input_tokens": call.tokens.input,
        "output_tokens": call.tokens.output,
        "cache_read_tokens": call.tokens.cache_read,
    });
    if call.tokens.cache_write > 0 {
        line["cache_write_tokens"] = call.tokens.cache_write.into();
    }
    if let Some(harness) = call.harness {
        line["harness"] = harness.into();
    }
    if let Some(session) = call.parent.map(|parent| parent.session_id.as_str()).or(call.session_id) {
        line["session_id"] = session.into();
    }
    if let Some(file) = call.parent.and_then(|parent| parent.session_file.as_ref()) {
        line["session_file"] = Value::from(file.to_string_lossy().into_owned());
    }
    let mut bytes = serde_json::to_vec(&line).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    let path = dir.join("external-usage.jsonl");
    for _ in 0..ATTEMPTS {
        let mut file = std::fs::OpenOptions::new().append(true).create(true).open(&path)?;
        before_write();
        file.write_all(&bytes)?;
        let written = file_identity(&file.metadata()?);
        drop(file);
        if std::fs::metadata(&path).ok().map(|meta| file_identity(&meta)) == Some(written) {
            return Ok(());
        }
    }
    Err(std::io::Error::other("the usage line was not in the live external usage file after writing it"))
}

#[derive(Clone, Debug)]
pub struct UsageReporter {
    agent_dir: PathBuf,
    harness: &'static str,
    parent: Option<UsageParent>,
}

impl UsageReporter {
    pub fn for_config(config: &SessionConfig, harness: &'static str) -> Option<Self> {
        Self::detected(config, harness, agent_dir()?)
    }

    fn detected(config: &SessionConfig, harness: &'static str, agent_dir: PathBuf) -> Option<Self> {
        (config.report_usage && agent_dir.join("tokenmunchers").is_dir())
            .then(|| Self::at(agent_dir, harness, config.usage_parent.clone()))
    }

    pub fn at(agent_dir: PathBuf, harness: &'static str, parent: Option<UsageParent>) -> Self {
        Self { agent_dir, harness, parent }
    }

    pub fn record(&self, session: &str, id: &str, provider: &str, model: &str, tokens: CallTokens) {
        let (reporter, ts) = (self.clone(), omgui_util_api::time::now_ms());
        let (session, mut id) = (format!("{}:{session}", self.harness), format!("{}:{id}", self.harness));
        id.truncate(id.floor_char_boundary(MAX_ID));
        let (provider, model) = (provider.to_owned(), model.to_owned());
        let write = move || {
            let call = ReportedCall {
                source: "omgui",
                harness: Some(reporter.harness),
                id,
                provider: &provider,
                model: &model,
                ts,
                tokens,
                session_id: Some(&session),
                parent: reporter.parent.as_ref(),
            };
            if let Err(error) = append(&reporter.agent_dir, &call) {
                tracing::warn!(harness = reporter.harness, %error, "couldn't report model usage to TokenMunchers");
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(write)),
            Err(_) => write(),
        }
    }
}

#[cfg(test)]
#[path = "usage_report_tests.rs"]
mod tests;
