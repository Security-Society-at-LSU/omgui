use crate::platform::identity;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

const ATTEMPTS: usize = 3;

pub(crate) struct Call<'a> {
    pub id: String,
    pub model: &'a str,
    pub ts: i64,
    pub tokens: crate::usage::Tokens,
    pub parent: Option<&'a omgui_harness_api::UsageParent>,
}

pub(crate) fn agent_dir() -> Option<PathBuf> {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| omgui_exec::paths::home().map(|home| home.join(".omp").join("agent")))
}

pub(crate) fn append(agent_dir: &Path, call: &Call<'_>) -> std::io::Result<()> {
    append_with(agent_dir, call, || {})
}

pub(crate) fn append_with(agent_dir: &Path, call: &Call<'_>, mut before_write: impl FnMut()) -> std::io::Result<()> {
    if call.tokens.empty() {
        return Ok(());
    }
    let dir = agent_dir.join("tokenmunchers");
    if !dir.is_dir() {
        return Ok(());
    }
    let mut line = json!({
        "v": 1,
        "source": "agy",
        "id": call.id,
        "provider": "google-antigravity",
        "model": call.model,
        "ts": call.ts,
        "input_tokens": call.tokens.input,
        "output_tokens": call.tokens.output,
        "cache_read_tokens": call.tokens.cache_read,
    });
    if let Some(parent) = call.parent {
        line["session_id"] = Value::from(parent.session_id.as_str());
        if let Some(file) = &parent.session_file {
            line["session_file"] = Value::from(file.to_string_lossy().into_owned());
        }
    }
    let mut bytes = serde_json::to_vec(&line).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    let path = dir.join("external-usage.jsonl");
    for _ in 0..ATTEMPTS {
        let mut file = std::fs::OpenOptions::new().append(true).create(true).open(&path)?;
        before_write();
        file.write_all(&bytes)?;
        let written = identity(&file.metadata()?);
        drop(file);
        if std::fs::metadata(&path).ok().map(|meta| identity(&meta)) == Some(written) {
            return Ok(());
        }
    }
    Err(std::io::Error::other("the usage line was not in the live external usage file after writing it"))
}

#[cfg(test)]
#[path = "external_usage_tests.rs"]
mod tests;
