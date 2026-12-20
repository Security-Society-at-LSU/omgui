//! Cross-platform live delegation qualification runner (epic #1294).
//!
//! Exercises real installed CLIs (`claude-code`, `codex`, `antigravity`, `omp`) through the
//! application's delegation path against disposable app data and a disposable workspace.
//! Every test is ignored by default and returns immediately unless live runs are enabled:
//!
//! ```text
//! OMGUI_LIVE_DELEGATION=1 cargo test -p omgui-app --test live_delegation -- --ignored --test-threads=1
//! ```
//!
//! Environment:
//! - `OMGUI_LIVE_DELEGATION=1` enables the runner.
//! - `OMGUI_LIVE_CASES` is a comma separated list of case ids or prefixes to run.
//! - `OMGUI_LIVE_BIN_<HARNESS>` overrides a CLI path (for example `OMGUI_LIVE_BIN_CLAUDE_CODE`).
//! - `OMGUI_LIVE_MODEL_<HARNESS>` optionally selects a model for that harness.
//! - `OMGUI_LIVE_REPORT` writes JSON evidence to that path and a Markdown table next to it.
//! - `OMGUI_LIVE_ROOT` sets the parent of each case's disposable folder (default: the system temp
//!   directory). On Windows it must be outside the user profile, whose startup files would trigger
//!   the launch review, and must sit under a directory with a protected ACL so the delegated
//!   private-directory ancestry check accepts it.
//! - `OMGUI_LIVE_ALLOW_FULL=1` opts into Full access cases.
//! - `OMGUI_LIVE_CANDIDATE=1` installs a candidate qualification profile for the probed version.
//!
//! Evidence is allowlisted: commit, OS/build, CLI version line, direction, requested/effective
//! grant, milestones, approval outcome, disk assertions, status and reason. Prompts, paths,
//! ids, headers and raw logs are never recorded.

#[allow(dead_code)] // each test binary includes the shared fixtures it needs
mod common;
#[path = "live_delegation/cases.rs"]
mod cases;
#[path = "live_delegation/evidence.rs"]
mod evidence;
#[path = "live_delegation/fixture.rs"]
mod fixture;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "live installed CLIs; set OMGUI_LIVE_DELEGATION=1"]
async fn live_delegation_qualification() {
    if std::env::var("OMGUI_LIVE_DELEGATION").as_deref() != Ok("1") {
        return;
    }
    let selected = cases::selected();
    let mut report = evidence::Report::default();
    for case in &selected {
        report.push(fixture::run(case).await);
    }
    if let Err(error) = report.finish(selected.len()) {
        panic!("live delegation qualification failed: {error}");
    }
}
