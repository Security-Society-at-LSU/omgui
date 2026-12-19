use super::cases::{Case, Direction};
use serde::Serialize;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Blocked,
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
    pub approval: Option<String>,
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
            approval: None,
            disk: Vec::new(),
            status: Status::Blocked,
            reason: None,
        }
    }

    pub fn pass(&mut self) {
        self.status = Status::Pass;
        self.reason = None;
    }

    pub fn fail(&mut self, reason: impl Into<String>) {
        self.status = Status::Fail;
        self.reason = Some(reason.into());
    }

    pub fn blocked(&mut self, reason: impl Into<String>) {
        self.status = Status::Blocked;
        self.reason = Some(reason.into());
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

pub async fn cli_version(exe: &Path) -> Option<String> {
    let output = omgui_util::exec::probe_cli(exe, &["--version"], std::time::Duration::from_secs(10)).await.ok()?;
    let line = output.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(80).collect())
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

    pub fn finish(self) {
        let Ok(path) = std::env::var("OMGUI_LIVE_REPORT") else {
            self.print_table();
            return;
        };
        let path = std::path::PathBuf::from(path);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(&self.rows).unwrap_or_else(|_| "[]".into());
        let _ = fs::write(&path, json);
        let markdown = self.markdown();
        let mut md_path = path.clone();
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("live-delegation");
        md_path.set_file_name(format!("{name}.md"));
        let _ = fs::write(md_path, markdown);
    }

    fn print_table(&self) {
        print!("{}", self.markdown());
    }

    fn markdown(&self) -> String {
        let mut out = String::from("| Case | Issue | Direction | Harness | Requested | Effective | Status | Reason |\n");
        out.push_str("|---|---|---|---|---|---|---|---|\n");
        for row in &self.rows {
            let status = match row.status { Status::Pass => "pass", Status::Fail => "fail", Status::Blocked => "blocked" };
            out.push_str(&format!(
                "| {} | #{} | {} | {} | {} | {} | {} | {} |\n",
                row.case, row.issue, row.direction, row.harness, row.requested,
                row.effective.as_deref().unwrap_or("-"), status, row.reason.as_deref().unwrap_or("-"),
            ));
        }
        out
    }
}
