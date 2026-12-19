use super::cases::{Case, Direction};
use serde::Serialize;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Blocked,
    Inconclusive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail(&'static str),
    Blocked(&'static str),
    Inconclusive(&'static str),
}

#[derive(Clone, Debug, Serialize)]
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

impl DiskAssertion {
    pub fn new(check: &'static str, ok: bool) -> Self {
        Self { check, ok }
    }
}

#[derive(Clone, Debug, Serialize)]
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
    pub profile: &'static str,
    pub milestones: Milestones,
    pub action: Option<&'static str>,
    pub approval: Option<String>,
    pub caller_error: Option<String>,
    pub disk: Vec<DiskAssertion>,
    pub status: Status,
    pub reason: Option<String>,
}

impl CaseEvidence {
    pub fn new(case: &Case) -> Self {
        Self {
            case: case.id.clone(),
            issue: case.issue,
            direction: match case.direction { Direction::Target => "target", Direction::Caller => "caller" },
            harness: case.harness.id(),
            requested: case.grant.as_str(),
            effective: None,
            os: os_build(),
            build: env!("CARGO_PKG_VERSION"),
            commit: commit(),
            cli_version: None,
            profile: "shipped",
            milestones: Milestones { connected: false, child_created: false, result_returned: false },
            action: None,
            approval: None,
            caller_error: None,
            disk: Vec::new(),
            status: Status::Inconclusive,
            reason: None,
        }
    }

    pub fn finish(&mut self, outcome: Outcome) {
        let (status, reason) = match outcome {
            Outcome::Pass => (Status::Pass, None),
            Outcome::Fail(reason) => (Status::Fail, Some(reason)),
            Outcome::Blocked(reason) => (Status::Blocked, Some(reason)),
            Outcome::Inconclusive(reason) => (Status::Inconclusive, Some(reason)),
        };
        self.status = status;
        self.reason = reason.map(str::to_owned);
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

/// Strict allowlist for a CLI `--version` line before it is published: short, printable, and
/// containing a version-like `digits.digits`. Anything else is reported as `unrecognized`.
pub fn sanitize_version_line(line: &str) -> String {
    let text = line.trim();
    let shape = !text.is_empty() && text.len() <= 80
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'.' | b'-' | b'_' | b'+' | b'(' | b')' | b'/'))
        && text.split_whitespace().next().is_some_and(|token| token.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric()))
        && text.as_bytes().windows(3).any(|w| w[0].is_ascii_digit() && w[1] == b'.' && w[2].is_ascii_digit());
    if shape { text.to_owned() } else { "unrecognized".into() }
}

/// Strict pattern for the ACP `agentInfo.version` value (for example `1.6.1`).
pub fn sanitize_agent_version(version: &str) -> String {
    let text = version.trim();
    let parts: Vec<&str> = text.split('.').collect();
    let ok = parts.len() == 3 && text.len() <= 32
        && parts.iter().all(|part| !part.is_empty() && part.len() <= 9 && part.bytes().all(|b| b.is_ascii_digit()));
    if ok { text.to_owned() } else { "unrecognized".into() }
}

pub async fn cli_version(exe: &Path) -> Option<String> {
    let output = omgui_util::exec::probe_cli(exe, &["--version"], Duration::from_secs(10)).await.ok()?;
    let line = output.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(sanitize_version_line(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_lines_with_a_package_prefix_are_kept() {
        assert_eq!(sanitize_version_line("omp/19.5.0"), "omp/19.5.0");
        assert_eq!(sanitize_version_line("2.1.346 (Claude Code)"), "2.1.346 (Claude Code)");
        assert_eq!(sanitize_version_line("/tmp/evil 1.2.3"), "unrecognized");
        assert_eq!(sanitize_version_line("no version here"), "unrecognized");
    }
}

/// ACP agents' identity (Antigravity, OpenCode over ACP) comes from the `initialize` handshake's
/// `agentInfo.version`, the same source the adapters use; `--version` is not part of it.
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
    if stdin.write_all(format!("{init}\n").as_bytes()).await.is_err() { return None; }
    let mut lines = BufReader::new(stdout).lines();
    let version = tokio::time::timeout(Duration::from_secs(20), async {
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if msg["id"] == 1 && msg.get("result").is_some() {
                return msg["result"]["agentInfo"]["version"].as_str().map(str::to_owned);
            }
            if msg["id"] == 1 && msg.get("error").is_some() { return None; }
        }
        None
    }).await.ok().flatten();
    let _ = child.kill().await;
    version.map(|v| sanitize_agent_version(&v))
}

#[derive(Default)]
pub struct Report {
    rows: Vec<CaseEvidence>,
}

impl Report {
    pub fn push(&mut self, row: CaseEvidence) {
        println!("{} {:?} {}", row.case, row.status, row.reason.as_deref().unwrap_or(""));
        self.rows.push(row);
    }

    /// Writes the report (JSON + Markdown) first, then fails when the selection was empty, the
    /// report could not be written, or any row failed.
    pub fn finish(self, selected: usize) -> Result<(), String> {
        let mut io_error = None;
        if let Ok(path) = std::env::var("OMGUI_LIVE_REPORT") {
            let path = std::path::PathBuf::from(path);
            if let Some(parent) = path.parent() && let Err(error) = fs::create_dir_all(parent) {
                io_error = Some(format!("create report folder: {error}"));
            }
            let json = match serde_json::to_string_pretty(&self.rows) {
                Ok(json) => json,
                Err(error) => { io_error = Some(format!("serialize report: {error}")); "[]".into() }
            };
            if let Err(error) = fs::write(&path, json) { io_error = Some(format!("write report JSON: {error}")); }
            let mut md_path = path.clone();
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("live-delegation");
            md_path.set_file_name(format!("{name}.md"));
            if let Err(error) = fs::write(md_path, self.markdown()) { io_error = Some(format!("write report Markdown: {error}")); }
        }
        self.print_table();
        if let Some(error) = io_error { return Err(error); }
        if selected == 0 { return Err("no cases selected".into()); }
        let failed: Vec<&str> = self.rows.iter().filter(|row| row.status == Status::Fail).map(|row| row.case.as_str()).collect();
        if !failed.is_empty() { return Err(format!("failed cases: {}", failed.join(", "))); }
        Ok(())
    }

    fn print_table(&self) {
        print!("{}", self.markdown());
    }

    fn markdown(&self) -> String {
        let mut out = String::from("| Case | Issue | Direction | Harness | Requested | Effective | Profile | Action | Approval | Status | Reason |\n");
        out.push_str("|---|---|---|---|---|---|---|---|---|---|---|\n");
        for row in &self.rows {
            let status = match row.status {
                Status::Pass => "pass", Status::Fail => "fail", Status::Blocked => "blocked", Status::Inconclusive => "inconclusive",
            };
            out.push_str(&format!(
                "| {} | #{} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                row.case, row.issue, row.direction, row.harness, row.requested,
                row.effective.as_deref().unwrap_or("-"), row.profile, row.action.unwrap_or("-"),
                row.approval.as_deref().unwrap_or("-"), status, row.reason.as_deref().unwrap_or("-"),
            ));
        }
        out
    }
}
