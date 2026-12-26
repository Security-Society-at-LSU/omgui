use super::cases::{Case, Direction, Harness, ACP};
use serde::Serialize;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Blocked,
    #[default]
    Inconclusive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome(Status, Option<&'static str>);

pub const PASS: Outcome = Outcome(Status::Pass, None);
pub fn fail(reason: &'static str) -> Outcome { Outcome(Status::Fail, Some(reason)) }
pub fn blocked(reason: &'static str) -> Outcome { Outcome(Status::Blocked, Some(reason)) }
pub fn inconclusive(reason: &'static str) -> Outcome { Outcome(Status::Inconclusive, Some(reason)) }

fn version_shape(text: &str, prefix: &str, suffix: &str) -> bool {
    let Some(core) = text.strip_prefix(prefix).and_then(|text| text.strip_suffix(suffix)) else { return false };
    let mut parts = core.split('.');
    core.len() <= 24 && parts.clone().count() == 3 && parts.all(|part| !part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Milestones {
    pub connected: bool,
    pub child_created: bool,
    pub result_returned: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiskAssertion {
    pub check: &'static str,
    pub ok: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CaseEvidence {
    pub case: String,
    pub issue: u32,
    pub direction: &'static str,
    pub harness: &'static str,
    pub requested: &'static str,
    pub effective: Option<String>,
    pub os: &'static str,
    pub build: &'static str,
    pub commit: &'static str,
    pub cli_version: Option<String>,
    pub model: Option<String>,
    pub profile: &'static str,
    pub milestones: Milestones,
    pub action: Option<&'static str>,
    pub approval: Option<&'static str>,
    pub launch_restricted: Option<bool>,
    pub caller_error: Option<&'static str>,
    pub disk: Vec<DiskAssertion>,
    pub status: Status,
    pub reason: Option<&'static str>,
}

impl CaseEvidence {
    pub fn new(case: &Case) -> Self {
        Self {
            case: case.id.clone(),
            issue: case.issue,
            direction: match case.direction { Direction::Target => "target", Direction::Caller => "caller" },
            harness: case.harness.id,
            requested: case.grant.as_str(),
            os: os_build(),
            build: env!("CARGO_PKG_VERSION"),
            commit: commit(),
            profile: "shipped",
            ..Self::default()
        }
    }

    pub fn finish(mut self, outcome: Outcome) -> Self {
        Outcome(self.status, self.reason) = outcome;
        self
    }
}

pub fn commit() -> &'static str {
    static COMMIT: LazyLock<String> = LazyLock::new(|| {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let output = Command::new("git").arg("-C").arg(repo).args(["rev-parse", "HEAD"]).output();
        output.ok().filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .filter(|text| !text.is_empty() && text.len() <= 64)
            .unwrap_or_else(|| "unknown".into())
    });
    COMMIT.as_str()
}

pub fn os_build() -> &'static str {
    static OS: LazyLock<String> = LazyLock::new(|| format!("{} {}", std::env::consts::OS, std::env::consts::ARCH));
    OS.as_str()
}

pub fn sanitize_version_line(line: &str, harness: &Harness) -> String {
    let text = line.trim();
    let (prefix, suffix) = harness.version_affixes;
    if version_shape(text, prefix, suffix) {
        text.to_owned()
    } else {
        "unrecognized".into()
    }
}

pub fn sanitize_model(model: &str) -> String {
    let part = |part: &str| part.starts_with(|c: char| c.is_ascii_alphanumeric()) && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    let (provider, id) = model.split_once('/').unwrap_or(("model", model));
    if model.len() <= 64 && part(provider) && part(id) { model.to_owned() } else { "unrecognized".into() }
}

pub async fn cli_version(exe: &Path, harness: &Harness) -> Option<String> {
    let output = omgui_exec::exec::probe_cli(exe, &["--version"], Duration::from_secs(10)).await.ok()?;
    let line = output.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(sanitize_version_line(line, harness))
}

pub async fn acp_version(exe: &Path) -> Option<String> {
    let mut child = tokio::process::Command::new(exe)
        .arg("acp")
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": 1, "clientCapabilities": {}, "clientInfo": { "name": "omgui-live", "version": "0" } },
    });
    stdin.write_all(format!("{init}\n").as_bytes()).await.ok()?;
    let mut lines = BufReader::new(stdout).lines();
    let version = tokio::time::timeout(Duration::from_secs(20), async {
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if msg["id"] == 1 && (msg.get("result").is_some() || msg.get("error").is_some()) {
                return msg["result"]["agentInfo"]["version"].as_str().map(str::to_owned);
            }
        }
        None
    }).await.ok().flatten();
    let _ = child.kill().await;
    version.map(|v| sanitize_version_line(&v, ACP))
}

pub fn finish(rows: &[CaseEvidence]) -> Result<(), String> {
    let mut io_error = None;
    let table = markdown(rows);
    if let Ok(path) = std::env::var("OMGUI_LIVE_REPORT") {
        let path = std::path::PathBuf::from(path);
        if let Some(parent) = path.parent() && let Err(error) = fs::create_dir_all(parent) {
            io_error = Some(format!("create report folder: {error}"));
        }
        let json = match serde_json::to_string_pretty(rows) {
            Ok(json) => json,
            Err(error) => { io_error = Some(format!("serialize report: {error}")); "[]".into() }
        };
        if let Err(error) = fs::write(&path, json) { io_error = Some(format!("write report JSON: {error}")); }
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("live-delegation");
        let md_path = path.with_file_name(format!("{name}.md"));
        if let Err(error) = fs::write(md_path, &table) { io_error = Some(format!("write report Markdown: {error}")); }
    }
    print!("{table}");
    if let Some(error) = io_error { return Err(error); }
    if rows.is_empty() { return Err("no cases selected".into()); }
    let failed: Vec<&str> = rows.iter().filter(|row| row.status == Status::Fail).map(|row| row.case.as_str()).collect();
    if !failed.is_empty() { return Err(format!("failed cases: {}", failed.join(", "))); }
    if !rows.iter().any(|row| row.status == Status::Pass) {
        return Err("no passing cases: only blocked or inconclusive rows".into());
    }
    Ok(())
}

fn markdown(rows: &[CaseEvidence]) -> String {
    let mut out = String::from("| Case | Issue | Direction | Harness | Requested | Effective | Model | Profile | Action | Approval | Restricted | Status | Reason |\n");
    out.push_str("|---|---|---|---|---|---|---|---|---|---|---|---|---|\n");
    for row in rows {
        let status = match row.status {
            Status::Pass => "pass", Status::Fail => "fail", Status::Blocked => "blocked", Status::Inconclusive => "inconclusive",
        };
        writeln!(out,
            "| {} | #{} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            row.case, row.issue, row.direction, row.harness, row.requested,
            row.effective.as_deref().unwrap_or("-"), row.model.as_deref().unwrap_or("-"), row.profile, row.action.unwrap_or("-"),
            row.approval.unwrap_or("-"),
            row.launch_restricted.map(|value| if value { "yes" } else { "no" }).unwrap_or("-"),
            status, row.reason.unwrap_or("-"),
        ).unwrap();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reported_models_are_plain_identifiers() {
        for model in ["gemini-helium-low", "opencode/big-pickle"] { assert_eq!(sanitize_model(model), model); }
        for model in ["", "a b", "C:\\Users\\me", "me@example.com", "/home/me/model", "home/me/model", &"a".repeat(65)] { assert_eq!(sanitize_model(model), "unrecognized"); }
    }

    #[test]
    fn version_lines_must_match_the_cli_format() {
        use super::super::cases::{ANTIGRAVITY, CLAUDE, CODEX, OMP, OPEN_CODE};
        for (harness, line) in [
            (OMP, "omp/19.5.0"), (CLAUDE, "2.1.346 (Claude Code)"), (CODEX, "codex-cli 0.177.3"),
            (ANTIGRAVITY, "1.5.25"), (OPEN_CODE, "0.3.10"),
        ] {
            assert_eq!(sanitize_version_line(line, harness), line);
        }
        for (harness, line) in [
            (CLAUDE, "/tmp/evil 1.2.3"), (ACP, "/tmp/evil 1.2.3"), (OMP, "no version here"),
            (OMP, "2.1.346 (Claude Code)"), (CLAUDE, "codex-cli 0.177.3"), (CODEX, "omp/19.5.0"),
            (ANTIGRAVITY, "user@example.com 1.2.3"), (CLAUDE, "1.2 (Claude Code)"),
            (OPEN_CODE, "1.2.3 extra"), (OMP, "omp/19.5.0-rc1"),
        ] {
            assert_eq!(sanitize_version_line(line, harness), "unrecognized", "{harness:?} {line}");
        }
    }
}
