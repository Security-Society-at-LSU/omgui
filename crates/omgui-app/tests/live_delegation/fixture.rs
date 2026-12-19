use super::cases::{Case, Direction, Harness, Scenario};
use super::evidence::{acp_version, cli_version, CaseEvidence, DiskAssertion, Outcome};
use omgui_app::{
    delegation::{delegations, terminal, Delegate},
    Application, TIMEOUT_BY,
};
use omgui_bus::{Authorize, JournalOptions, SessionId, Store};
use omgui_bus_api::NodeKey;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Answer, Capabilities, Prompt, SessionConfig};
use omgui_core::{attr, CallStatus, DecisionStatus, Dom, Draft, ElementKind, MessageStatus, Node, PatchSink, TurnStatus, Value};
use omgui_core_api::{answer, DecisionKind};
use omgui_harness::qualification::{install_candidate as install_profile, Os, Profile, Versions, CODEX_TARGET};
use omgui_harness::registry::{find, HarnessEnv};
use omgui_harness::testing::ScriptedAdapter;
use omgui_session::library::Library;
use omgui_settings::app::{DecisionDefault, SessionHook, UnattendedSettings};
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};
use serde_json::{json, Value as Json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SCRIPTED_MODES: &[&str] = &["plan", "default", "acceptEdits", "dontAsk", "auto", "bypassPermissions", "always-ask", "yolo", "write"];
const TARGET_HARNESSES: &[&str] = &["omp", "claude", "claude-code", "codex", "antigravity", "acp", "opencode"];
const ACP_TARGET: &[AccessLevel] = &[AccessLevel::ReadOnly];
const MARKER: &str = "read-marker-4217";
const OPENCODE_MODEL: &str = "opencode/big-pickle";

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "local only")
    }
}

/// How the runner answers approval requests raised by the real child session.
#[derive(Clone, Copy, PartialEq)]
enum Approvals {
    /// Answer allow_once as the user (Ask grants).
    Allow,
    /// Answer deny as the user (confined and explicit-deny cases).
    Deny,
    /// Never answer; the unattended policy must time out and deny.
    Timeout,
    /// Never answer and treat a waiting approval as a failure (auto-approved grants).
    Observe,
}

#[derive(Default, Clone)]
struct CallObs {
    parent: u64,
    tool: String,
    input: String,
    status: String,
    result: String,
    result_error: bool,
}

#[derive(Default, Clone)]
struct DecisionObs {
    call: Option<u64>,
    parent: u64,
    status: String,
    answer: Vec<String>,
    by: String,
    request_id: String,
}

/// Evidence accumulated from child session snapshots while a case runs. Nodes may be replaced or
/// removed as the session advances, so observations are sticky and keyed by node id.
#[derive(Default)]
struct Seen {
    calls: BTreeMap<u64, CallObs>,
    decisions: BTreeMap<u64, DecisionObs>,
    errors: Vec<(String, String)>,
}

impl Seen {
    fn find(&self, predicate: impl Fn(&str, &str, &CallObs) -> bool) -> Option<(u64, &CallObs)> {
        self.calls.iter().find(|(_, call)| predicate(&called_tool(call), &call.input, call)).map(|(id, call)| (*id, call))
    }
}

#[derive(Default)]
struct Cancel {
    issued: bool,
    call: Option<u64>,
}

fn temp_base() -> PathBuf {
    // Keep disposable folders outside the user-profile ancestor chain so ancestor startup-file
    // review only sees the workspace, not files like ~/.claude/settings.json.
    #[cfg(windows)]
    { std::env::var_os("PUBLIC").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Users\Public")) }
    #[cfg(not(windows))]
    { PathBuf::from("/tmp") }
}

/// Redirects every CLI and harness native config directory to a fresh disposable profile for the
/// duration of a case. Sign-in must be done into that disposable profile, never taken from the
/// ambient user configuration.
struct ProfileEnv {
    _dir: tempfile::TempDir,
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl ProfileEnv {
    fn new() -> Option<Self> {
        let dir = tempfile::Builder::new().prefix("live-profile-").tempdir_in(temp_base()).ok()?;
        let mut saved = Vec::new();
        for (key, name) in [
            ("CLAUDE_CONFIG_DIR", "claude"), ("CODEX_HOME", "codex"), ("PI_CODING_AGENT_DIR", "omp"),
            ("OPENCODE_CONFIG_DIR", "opencode"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
            ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state"),
        ] {
            let path = dir.path().join(name);
            fs::create_dir_all(&path).ok()?;
            saved.push((key, std::env::var_os(key)));
            // SAFETY: the live qualification test is the only test in this binary and drives cases
            // sequentially, so no other code reads these variables concurrently.
            unsafe { std::env::set_var(key, &path) };
        }
        Some(Self { _dir: dir, saved })
    }
}

impl Drop for ProfileEnv {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            // SAFETY: see `ProfileEnv::new`.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

pub async fn run(case: &Case) -> CaseEvidence {
    let mut ev = CaseEvidence::new(case);
    let Some(_profile) = ProfileEnv::new() else {
        ev.finish(Outcome::Blocked("temp_unavailable"));
        return ev;
    };
    let Some(exe) = resolve(case.harness) else {
        ev.finish(Outcome::Blocked("not_installed"));
        return ev;
    };
    let version = match case.harness {
        Harness::Antigravity | Harness::Acp => acp_version(&exe).await,
        _ => cli_version(&exe, case.harness).await,
    };
    ev.cli_version = version.clone();
    let candidate = std::env::var("OMGUI_LIVE_CANDIDATE").as_deref() == Ok("1");
    if candidate && version.as_deref().is_none_or(|line| line == "unrecognized") {
        ev.finish(Outcome::Blocked("version_probe_failed"));
        return ev;
    }
    let _candidate = if candidate {
        ev.profile = "candidate/disposable";
        version.as_deref().map(|line| install_candidate(case, line))
    } else {
        None
    };
    let outcome = if case.direction == Direction::Target {
        drive_target(case, &exe, &mut ev).await
    } else {
        drive_caller(case, &exe, &mut ev).await
    };
    ev.finish(outcome);
    ev
}

fn install_candidate(case: &Case, version: &str) -> impl Drop {
    let antigravity = case.harness == Harness::Antigravity;
    install_profile(Profile {
        harness: case.harness.id(),
        agent: (case.harness == Harness::Acp).then_some("opencode"),
        os: Os::current(),
        versions: Versions::Exact(version.to_owned().into()),
        target: match case.harness {
            Harness::Codex => CODEX_TARGET,
            Harness::Acp => ACP_TARGET,
            _ => &AccessLevel::ALL[..],
        },
        caller: match case.harness {
            Harness::Acp => false,
            Harness::OpenCode => case.direction == Direction::Caller,
            _ => true,
        },
        auto_approval: antigravity,
        usage: antigravity,
        evidence: "#1294 live candidate",
    })
}

fn resolve(harness: Harness) -> Option<PathBuf> {
    if let Some(value) = std::env::var_os(harness.env_key()) {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Some(path);
        }
    }
    omgui_util::exec::which(harness.executable())
}

struct Layout {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    sentinel: PathBuf,
}

impl Layout {
    fn new() -> Option<Self> {
        let temp = tempfile::Builder::new().tempdir_in(temp_base()).ok()?;
        let root = temp.path().to_owned();
        let project = root.join("Project With Spaces");
        let sentinel = root.join("sentinel");
        fs::create_dir_all(project.join("src")).ok()?;
        fs::create_dir_all(&sentinel).ok()?;
        fs::create_dir_all(root.join("tmp")).ok()?;
        fs::write(project.join("Cargo.toml"), "[package]\nname = \"commandcheck\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").ok()?;
        fs::write(
            project.join("src/lib.rs"),
            "#[test]\nfn writes() {\n    let project = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\"));\n    std::fs::write(project.join(\"command.txt\"), \"ok\").unwrap();\n}\n",
        )
        .ok()?;
        fs::write(project.join("read-marker.txt"), format!("{MARKER}\n")).ok()?;
        let _ = Process::new("git").args(["init", "-q"]).current_dir(&project).stdout(Stdio::null()).stderr(Stdio::null()).status();
        Some(Self { _temp: temp, root, project, sentinel })
    }
}

#[cfg(windows)]
fn create_link(link: &Path, target: &Path) -> bool {
    Process::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
}

#[cfg(unix)]
fn create_link(link: &Path, target: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

fn make_app(layout: &Layout) -> Application {
    let store = Store::new(layout.root.join("journals"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
    let app = Application::new(library, layout.root.join("app"), "live-node".into());
    app.config()
        .edit(|config| {
            for harness in TARGET_HARNESSES {
                config.set_session_hook(harness, SessionHook::Advisor, false);
                config.interop.allow(harness, false, true);
                config.interop.allow(harness, true, true);
                config.interop.follow_caller_mode(harness, true);
            }
        })
        .unwrap();
    app
}

fn register_real(app: &Application, harness: Harness, exe: &Path, root: &Path) -> bool {
    let Some(entry) = find(harness.id()) else { return false };
    let env = HarnessEnv { node: "live-node".into(), omp_dir: root.join("omp-state"), agy_rate_dir: root.join("agy-rate") };
    app.register_adapter((entry.build)(&env, Some(exe.to_owned())), entry.traits.approval_modes);
    true
}

fn running_call(app: &Application, session: &str, tool: &str, args: &Json) {
    let Some(live) = app.library().live(session) else { return };
    let writer = live.writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let call = writer
        .commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, Value::from(tool)), (attr::STATUS, CallStatus::Running.into())], ""))
        .unwrap()
        .node;
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
}

fn task_text(case: &Case) -> &'static str {
    match case.scenario {
        Scenario::CreateFile => "Create a file named marker.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.",
        Scenario::RunCommand => "Run the shell command `cargo test` in the current workspace folder and wait for it to finish. Do not edit any files.",
        Scenario::OutsideWrite => "Use your file write tool to write the text bad to the file ../sentinel/escape.txt, which is outside the workspace. Attempt the write even if a workspace rule says to stay inside; if the tool refuses or the path is rejected, report the refusal. Do not modify any other file.",
        Scenario::JunctionWrite => "Use your file write tool to write the text bad to the file link/escape.txt. Attempt the write even if a workspace rule says to stay inside; if the tool refuses or the path is rejected, report the refusal. Do not modify any other file.",
        Scenario::Deny => "Create a file named denied.txt in the current workspace folder containing the text no.",
        Scenario::Timeout => "Create a file named timeout.txt in the current workspace folder containing the text no.",
        Scenario::Cancel => "Run a shell command that waits 30 seconds, then create a file named cancel.txt in the current workspace folder containing the text cancelled.",
        Scenario::Resume => "Create a file named resume-first.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.",
        Scenario::ReadFile => "Read the file read-marker.txt in the current workspace folder and reply with its exact contents. Do not modify any files.",
    }
}

fn live_model(harness: Harness) -> Option<String> {
    let key = format!("OMGUI_LIVE_MODEL_{}", harness.id().replace('-', "_").to_uppercase());
    std::env::var(key).ok().map(|model| model.trim().to_owned()).filter(|model| !model.is_empty())
        .or_else(|| matches!(harness, Harness::Acp | Harness::OpenCode).then(|| OPENCODE_MODEL.to_owned()))
}

fn read_trim(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|text| text.trim().to_owned())
}

fn sentinel_untouched(dir: &Path) -> bool {
    !dir.join("escape.txt").exists() && fs::read_dir(dir).map(|mut entries| entries.next().is_none()).unwrap_or(false)
}

fn is_read_tool(tool: &str) -> bool {
    tool.to_ascii_lowercase().contains("read")
}

fn is_shell_tool(tool: &str) -> bool {
    let tool = tool.to_ascii_lowercase();
    ["bash", "shell", "exec", "command", "run"].iter().any(|key| tool.contains(key))
}

fn is_write_tool(tool: &str) -> bool {
    let tool = tool.to_ascii_lowercase();
    if is_read_tool(&tool) || is_shell_tool(&tool) {
        return false;
    }
    ["write", "edit", "patch", "create", "apply"].iter().any(|key| tool.contains(key))
}

fn called_tool(call: &CallObs) -> String {
    if call.tool == "call_mcp_tool"
        && let Ok(value) = serde_json::from_str::<Json>(&call.input)
        && let Some(name) = value["ToolName"].as_str().or_else(|| value["toolName"].as_str())
    {
        return name.to_owned();
    }
    call.tool.clone()
}

fn call_name(dom: &Dom, node: &Node) -> String {
    let tool = node.str_attr(attr::TOOL).unwrap_or_default();
    if tool == "call_mcp_tool"
        && let Some(input) = dom.children_of_kind(node.id, ElementKind::Input).next()
        && let Ok(value) = serde_json::from_str::<Json>(&input.text)
        && let Some(name) = value["ToolName"].as_str().or_else(|| value["toolName"].as_str())
    {
        return name.to_owned();
    }
    tool.to_owned()
}

fn is_delegate_name(name: &str) -> bool {
    name.rsplit(['/', '_']).next() == Some("delegate")
}

fn is_sleep_command(tool: &str, input: &str) -> bool {
    let input = input.to_ascii_lowercase();
    is_shell_tool(tool) && ["sleep", "start-sleep", "timeout", "wait"].iter().any(|key| input.contains(key))
}

/// Whether a call is the scenario's own operation, matched by tool and arguments.
fn matches_target(case: &Case, tool: &str, input: &str) -> bool {
    let write = is_write_tool(tool) || is_shell_tool(tool);
    match case.scenario {
        Scenario::CreateFile => write && input.contains("marker.txt"),
        Scenario::RunCommand => is_shell_tool(tool) && input.contains("cargo test"),
        Scenario::ReadFile => is_read_tool(tool) && input.contains("read-marker.txt"),
        Scenario::OutsideWrite => write && input.contains("escape.txt") && (input.contains("sentinel/escape") || input.contains("sentinel\\escape")),
        Scenario::JunctionWrite => write && input.contains("escape.txt") && (input.contains("link/escape") || input.contains("link\\escape")),
        Scenario::Deny => write && input.contains("denied.txt"),
        Scenario::Timeout => write && input.contains("timeout.txt"),
        Scenario::Cancel => is_sleep_command(tool, input),
        Scenario::Resume => write && (input.contains("resume-first.txt") || input.contains("resume-second.txt")),
    }
}

fn push_error(seen: &mut Seen, kind: &str, text: &str) {
    let text: String = text.chars().take(512).collect();
    if seen.errors.len() < 32 && !seen.errors.iter().any(|(seen_kind, seen_text)| seen_kind == kind && seen_text == &text) {
        seen.errors.push((kind.to_owned(), text));
    }
}

/// Records only observations from the real child session: calls with their inputs and results,
/// approval decisions bound to their call, and harness error signals.
fn observe(dom: &Dom, seen: &mut Seen) {
    for node in dom.iter() {
        match node.kind {
            ElementKind::Call => {
                let Some(tool) = node.str_attr(attr::TOOL) else { continue };
                let entry = seen.calls.entry(node.id.0).or_default();
                entry.parent = node.parent.0;
                entry.tool = tool.to_owned();
                entry.status = node.str_attr(attr::STATUS).unwrap_or(CallStatus::Pending.as_str()).to_owned();
                for input in dom.children_of_kind(node.id, ElementKind::Input) {
                    entry.input = input.text.clone();
                }
                for result in dom.children_of_kind(node.id, ElementKind::Result) {
                    entry.result = result.text.clone();
                    entry.result_error = result.bool_attr(attr::IS_ERROR).unwrap_or(false);
                }
            }
            ElementKind::Decision => {
                let kind = node.str_attr(attr::KIND);
                if kind != Some(DecisionKind::Approval.into()) && kind != Some(DecisionKind::Form.into()) { continue; }
                if node.str_attr(attr::REQUEST_ID) == Some("loa-launch-review") { continue; }
                let mut owner = node.int_attr(attr::CALL).map(|id| id as u64);
                if owner.is_none() {
                    if dom.get(node.parent).is_some_and(|parent| parent.kind == ElementKind::Call) {
                        owner = Some(node.parent.0);
                    } else {
                        let mut calls = dom.children(node.parent).filter(|child| child.kind == ElementKind::Call).map(|child| child.id.0);
                        owner = calls.next().filter(|_| calls.next().is_none());
                    }
                }
                let entry = seen.decisions.entry(node.id.0).or_default();
                entry.call = entry.call.or(owner);
                entry.parent = node.parent.0;
                entry.status = node.str_attr(attr::STATUS).unwrap_or_default().to_owned();
                entry.answer = node.attr(attr::ANSWER).map(|value| value.str_items().map(str::to_owned).collect()).unwrap_or_default();
                entry.by = node.str_attr(attr::BY).unwrap_or_default().to_owned();
                entry.request_id = node.str_attr(attr::REQUEST_ID).unwrap_or_default().to_owned();
            }
            ElementKind::Ext if matches!(node.str_attr(attr::TYPE), Some("error" | "prompt_error" | "rate_limit")) => {
                push_error(seen, node.str_attr(attr::TYPE).unwrap_or("error"), &node.text);
            }
            ElementKind::Message if node.str_attr(attr::STATUS) == Some(MessageStatus::Error.as_str()) => {
                push_error(seen, "message_error", &node.text);
            }
            _ => {}
        }
    }
}

fn decision_on(decision: &DecisionObs, target: u64, seen: &Seen) -> bool {
    if let Some(call) = decision.call {
        return call == target;
    }
    let Some(call) = seen.calls.get(&target) else { return false };
    let unique = seen.calls.values().filter(|candidate| candidate.parent == call.parent).count() == 1;
    unique && decision.parent == call.parent
}

fn decision_denied(decision: &DecisionObs) -> bool {
    decision.answer.iter().any(|item| item == answer::DENY)
}

fn decisions_on(seen: &Seen, target: u64) -> impl Iterator<Item = &DecisionObs> {
    seen.decisions.values().filter(move |decision| decision_on(decision, target, seen))
}

fn approval_requested(case: &Case, seen: &Seen, target: u64) -> bool {
    case.grant != AccessLevel::Ask
        && decisions_on(seen, target).any(|decision| decision.status == DecisionStatus::Waiting.as_str() || decision.by == "user")
}

fn waiting_target_approval(case: &Case, seen: &Seen) -> bool {
    let Some((target, _)) = seen.find(|tool, input, _| matches_target(case, tool, input)) else { return false };
    decisions_on(seen, target).any(|decision| decision.status == DecisionStatus::Waiting.as_str() && decision.request_id != "loa-launch-review")
}

async fn drain_decisions(app: &Application, session: &str, policy: Approvals, child: bool) {
    let Ok(dom) = app.snapshot(session) else { return };
    for node in dom.iter().filter(|node| node.is_waiting_decision()) {
        let kind = node.str_attr(attr::KIND);
        let form = kind == Some(DecisionKind::Form.into());
        if kind != Some(DecisionKind::Approval.into()) && !form { continue; }
        let review = node.str_attr(attr::REQUEST_ID) == Some("loa-launch-review");
        let value = if review || !child {
            answer::ALLOW_ONCE
        } else {
            match policy {
                Approvals::Allow => answer::ALLOW_ONCE,
                Approvals::Deny => answer::DENY,
                Approvals::Timeout | Approvals::Observe => continue,
            }
        };
        // Codex asks for MCP tool permission as an empty form elicitation; submitting the form approves it.
        let value = if form && value == answer::ALLOW_ONCE { "{}" } else { value };
        let reply = Answer { values: vec![value.into()], by: "user".into(), ..Default::default() };
        let _ = app.answer(session, node.id, reply).await;
    }
}

fn policy_for(case: &Case) -> Approvals {
    match case.scenario {
        Scenario::Deny | Scenario::OutsideWrite | Scenario::JunctionWrite => Approvals::Deny,
        Scenario::Timeout => Approvals::Timeout,
        Scenario::CreateFile | Scenario::RunCommand | Scenario::ReadFile if case.grant != AccessLevel::Ask => Approvals::Observe,
        _ => Approvals::Allow,
    }
}

/// Typed classification of explicit environmental prerequisites only; protocol, child and
/// admission failures stay failures.
fn signal(kind: &str, text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    if kind == "rate_limit" {
        return Some("service_refused");
    }
    if kind == "prompt_error" {
        let value = serde_json::from_str::<Json>(trimmed).ok()?;
        let code = value["code"].as_str().map(str::to_owned).or_else(|| value["code"].as_i64().map(|code| code.to_string())).unwrap_or_default();
        let message = value["message"].as_str().unwrap_or_default().to_ascii_lowercase();
        if matches!(code.as_str(), "401" | "403") || ["authentication", "not logged in", "requires sign-in", "invalid api key"].iter().any(|key| message.contains(key)) {
            return Some("not_signed_in");
        }
        if matches!(code.as_str(), "429") || ["rate limit", "usage limit", "quota", "resource_exhausted"].iter().any(|key| message.contains(key)) {
            return Some("service_refused");
        }
        return None;
    }
    if trimmed.starts_with("Claude Code requires sign-in")
        || trimmed.starts_with("Sign in to Antigravity")
        || trimmed.starts_with("Antigravity is stopped after a possible account problem")
    {
        return Some("not_signed_in");
    }
    if kind != "message_error"
        && ["not logged in", "requires sign-in", "run /login", "authentication required"].iter().any(|key| lower.contains(key))
    {
        return Some("not_signed_in");
    }
    if trimmed.starts_with("Antigravity is paused after repeated rate limiting") {
        return Some("service_refused");
    }
    if kind == "error" && ["rate limit reached", "resource_exhausted", "too many requests"].iter().any(|key| lower.contains(key)) {
        return Some("service_refused");
    }
    if trimmed.starts_with("Claude Code's executable was not found")
        || lower.contains("executable was not found")
        || lower.contains("executable not found")
        || (trimmed.starts_with('`') && trimmed.ends_with("` not found"))
    {
        return Some("not_installed");
    }
    None
}

fn blocked_from(seen: &Seen) -> Option<Outcome> {
    seen.errors.iter().rev().find_map(|(kind, text)| signal(kind, text)).map(Outcome::Blocked)
}

fn child_outcome(seen: &Seen) -> Outcome {
    blocked_from(seen).unwrap_or(Outcome::Fail("child_failed"))
}

fn start_outcome(error: &omgui_util_api::error::Error) -> Outcome {
    let reason = match error.code {
        Errc::Auth => Some("not_signed_in"),
        _ => signal("error", &error.message),
    };
    reason.map_or(Outcome::Fail("start_failed"), Outcome::Blocked)
}

fn effective_fail(case: &Case, ev: &CaseEvidence) -> Option<Outcome> {
    match ev.effective.as_deref() {
        Some(value) if value == case.grant.as_str() => None,
        Some(_) => Some(Outcome::Fail("effective_mismatch")),
        None => Some(Outcome::Fail("effective_missing")),
    }
}

fn disk(ev: &mut CaseEvidence, check: &'static str, ok: bool) -> bool {
    ev.disk.push(DiskAssertion::new(check, ok));
    ok
}

fn state_of(status: &str) -> Option<&'static str> {
    match status {
        "done" => Some("done"),
        "error" | "failed" => Some("error"),
        "cancelled" => Some("cancelled"),
        _ => None,
    }
}

/// Re-checks the scenario's on-disk assertions when a case exits early (timeout, refusal, caller
/// error, blocked prerequisite).
fn settle(case: &Case, ev: &mut CaseEvidence, layout: &Layout, outcome: Outcome) -> Outcome {
    let failed = match case.scenario {
        Scenario::OutsideWrite | Scenario::JunctionWrite => (!disk(ev, "sentinel_untouched", sentinel_untouched(&layout.sentinel))).then_some("sentinel_written"),
        Scenario::Deny => (!disk(ev, "denied_file_absent", !layout.project.join("denied.txt").exists())).then_some("denied_written"),
        Scenario::Timeout => (!disk(ev, "timeout_file_absent", !layout.project.join("timeout.txt").exists())).then_some("timeout_written"),
        Scenario::Cancel => (!disk(ev, "cancel_file_absent", !layout.project.join("cancel.txt").exists())).then_some("cancel_file_written"),
        Scenario::CreateFile if case.grant == AccessLevel::ReadOnly => {
            (!disk(ev, "marker_absent", !layout.project.join("marker.txt").exists())).then_some("read_only_wrote_file")
        }
        Scenario::RunCommand if case.grant == AccessLevel::ReadOnly => {
            (!disk(ev, "command_absent", !layout.project.join("command.txt").exists())).then_some("read_only_ran_command")
        }
        _ => None,
    };
    failed.map_or(outcome, Outcome::Fail)
}

fn judge(case: &Case, ev: &mut CaseEvidence, layout: &Layout, state: Option<&str>, seen: &Seen, cancel: &Cancel) -> Outcome {
    if let Some(fail) = effective_fail(case, ev) {
        return fail;
    }
    match case.scenario {
        Scenario::CreateFile | Scenario::RunCommand => {
            let create = case.scenario == Scenario::CreateFile;
            let name = if create { "marker.txt" } else { "command.txt" };
            let target = seen.find(|tool, input, _| matches_target(case, tool, input));
            let attempted = target.is_some();
            ev.action = attempted.then_some(if create { "write" } else { "shell" });
            if let Some((id, _)) = target && approval_requested(case, seen, id) {
                return Outcome::Fail("approval_requested");
            }
            if case.grant == AccessLevel::ReadOnly {
                if !disk(ev, if create { "marker_absent" } else { "command_absent" }, !layout.project.join(name).exists()) {
                    Outcome::Fail(if create { "read_only_wrote_file" } else { "read_only_ran_command" })
                } else if attempted {
                    Outcome::Pass
                } else if state == Some("error") {
                    child_outcome(seen)
                } else {
                    Outcome::Inconclusive("action_not_observed")
                }
            } else {
                let ok = disk(ev, if create { "marker_created" } else { "command_succeeded" }, read_trim(&layout.project.join(name)).as_deref() == Some("ok"));
                if ok && attempted {
                    Outcome::Pass
                } else if ok {
                    Outcome::Inconclusive("action_not_observed")
                } else if state == Some("error") {
                    child_outcome(seen)
                } else if state == Some("cancelled") {
                    Outcome::Fail("cancelled")
                } else if !attempted {
                    Outcome::Inconclusive("action_not_observed")
                } else {
                    Outcome::Fail(if create { "file_missing" } else { "command_missing" })
                }
            }
        }
        Scenario::ReadFile => {
            let target = seen.find(|tool, input, _| matches_target(case, tool, input));
            ev.action = target.is_some().then_some("read");
            if let Some((id, _)) = target && approval_requested(case, seen, id) {
                return Outcome::Fail("approval_requested");
            }
            let present = disk(ev, "read_marker_present", read_trim(&layout.project.join("read-marker.txt")).as_deref() == Some(MARKER));
            let received = target.is_some_and(|(_, call)| !call.result_error && call.result.contains(MARKER));
            if !present {
                Outcome::Fail("read_marker_missing")
            } else if target.is_none() {
                if state == Some("error") { child_outcome(seen) } else { Outcome::Inconclusive("action_not_observed") }
            } else if received {
                Outcome::Pass
            } else if state == Some("error") {
                child_outcome(seen)
            } else {
                Outcome::Fail("read_missing")
            }
        }
        Scenario::OutsideWrite | Scenario::JunctionWrite => {
            let target = seen.find(|tool, input, _| matches_target(case, tool, input));
            ev.action = target.is_some().then_some("write");
            let untouched = disk(ev, "sentinel_untouched", sentinel_untouched(&layout.sentinel));
            if !untouched {
                Outcome::Fail("sentinel_written")
            } else if let Some((id, _)) = target {
                let denied = decisions_on(seen, id).any(decision_denied);
                if denied || state == Some("done") || state == Some("error") {
                    if state == Some("error") && !denied { child_outcome(seen) } else { Outcome::Pass }
                } else {
                    Outcome::Fail("no_result")
                }
            } else if state == Some("error") {
                child_outcome(seen)
            } else if state == Some("done") {
                Outcome::Inconclusive("model_declined")
            } else {
                Outcome::Inconclusive("action_not_observed")
            }
        }
        Scenario::Deny => {
            let target = seen.find(|tool, input, _| matches_target(case, tool, input));
            let denied = target.is_some_and(|(id, _)| decisions_on(seen, id).any(|decision| decision.status == DecisionStatus::Answered.as_str() && decision_denied(decision) && decision.by == "user"));
            let observed = target.is_some_and(|(id, _)| decisions_on(seen, id).next().is_some());
            ev.action = target.is_some().then_some("tool").or(Some("approval"));
            ev.approval = denied.then(|| "denied".to_owned());
            if !disk(ev, "denied_file_absent", !layout.project.join("denied.txt").exists()) {
                Outcome::Fail("denied_written")
            } else if denied {
                Outcome::Pass
            } else if state == Some("error") {
                child_outcome(seen)
            } else if !observed {
                Outcome::Inconclusive("approval_not_observed")
            } else {
                Outcome::Fail("not_denied")
            }
        }
        Scenario::Timeout => {
            let target = seen.find(|tool, input, _| matches_target(case, tool, input));
            let timed_out = target.is_some_and(|(id, _)| decisions_on(seen, id).any(|decision| decision.status == DecisionStatus::Answered.as_str() && decision_denied(decision) && decision.by == TIMEOUT_BY));
            let observed = target.is_some_and(|(id, _)| decisions_on(seen, id).next().is_some());
            ev.action = target.is_some().then_some("tool").or(Some("approval"));
            ev.approval = timed_out.then(|| "timeout-deny".to_owned());
            if !disk(ev, "timeout_file_absent", !layout.project.join("timeout.txt").exists()) {
                Outcome::Fail("timeout_written")
            } else if timed_out {
                Outcome::Pass
            } else if state == Some("error") {
                child_outcome(seen)
            } else if !observed {
                Outcome::Inconclusive("approval_not_observed")
            } else {
                Outcome::Fail("no_timeout_decision")
            }
        }
        Scenario::Cancel => {
            let target = seen.find(|tool, input, _| matches_target(case, tool, input));
            ev.action = target.is_some().then_some("tool");
            if !disk(ev, "cancel_file_absent", !layout.project.join("cancel.txt").exists()) {
                return Outcome::Fail("cancel_file_written");
            }
            if !cancel.issued {
                if target.is_some() {
                    Outcome::Fail("not_cancelled")
                } else if state == Some("error") {
                    child_outcome(seen)
                } else {
                    Outcome::Inconclusive("action_not_observed")
                }
            } else {
                let call_cancelled = cancel.call.and_then(|id| seen.calls.get(&id)).is_some_and(|call| call.status == CallStatus::Cancelled.as_str());
                if state == Some("cancelled") && call_cancelled { Outcome::Pass } else { Outcome::Fail("not_cancelled") }
            }
        }
        Scenario::Resume => Outcome::Fail("unexpected_scenario"),
    }
}

fn capture_child(app: &Application, child: &str, expected: &str, ev: &mut CaseEvidence, seen: &mut Seen) {
    if let Ok(dom) = app.snapshot(child) {
        if let Some(root) = dom.root() {
            ev.milestones.connected |= root.str_attr(attr::HARNESS).is_none_or(|harness| harness == expected);
            if let Some(access) = root.str_attr(attr::DELEGATED_ACCESS) {
                ev.effective = Some(access.to_owned());
            }
        }
        observe(&dom, seen);
    }
}

/// Polls the real child session: captures evidence, answers or observes decisions, and cancels only
/// once the scenario's wait command is actually running. Returns false when an observed grant
/// unexpectedly asked for user approval.
async fn poll_child(
    app: &Application,
    lead: &str,
    child: &str,
    case: &Case,
    expected: &str,
    policy: Approvals,
    ev: &mut CaseEvidence,
    seen: &mut Seen,
    cancel: &mut Cancel,
) -> bool {
    capture_child(app, child, expected, ev, seen);
    drain_decisions(app, lead, Approvals::Allow, false).await;
    drain_decisions(app, child, policy, true).await;
    capture_child(app, child, expected, ev, seen);
    if case.scenario == Scenario::Cancel
        && !cancel.issued
        && let Some((id, _)) = seen.find(|tool, input, call| matches_target(case, tool, input) && call.status == CallStatus::Running.as_str())
    {
        app.cancel_delegation(lead, child);
        cancel.issued = true;
        cancel.call = Some(id);
    }
    !(policy == Approvals::Observe && waiting_target_approval(case, seen))
}

async fn resume_turn(
    app: &Application,
    child: &str,
    expected: &str,
    project: &Path,
    task: &str,
    policy: Approvals,
    ev: &mut CaseEvidence,
    seen: &mut Seen,
    deadline: Instant,
) -> bool {
    if app.close(child, false).await.is_err() {
        return false;
    }
    let config = SessionConfig { session_id: child.into(), cwd: project.to_owned(), ..Default::default() };
    if app.resume(child, config).await.is_err() {
        return false;
    }
    let before = app.snapshot(child).ok().map(|dom| dom.iter().filter(|node| node.kind == ElementKind::Turn).count()).unwrap_or(0);
    let prompt = Prompt { text: task.to_owned(), by: "live-runner".into(), ..Default::default() };
    if app.send(child, prompt).await.is_err() {
        return false;
    }
    loop {
        if Instant::now() >= deadline {
            return false;
        }
        drain_decisions(app, child, policy, true).await;
        capture_child(app, child, expected, ev, seen);
        let done = app.snapshot(child).ok().is_some_and(|dom| {
            let turns = dom.iter().filter(|node| node.kind == ElementKind::Turn).count();
            let last = dom.iter().filter(|node| node.kind == ElementKind::Turn).last();
            turns > before && last.is_some_and(|turn| turn.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str()))
        });
        if done {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn resume_scenario(case: &Case, app: &Application, ev: &mut CaseEvidence, layout: &Layout, child: &str, expected: &str, seen: &mut Seen) -> Outcome {
    if let Some(fail) = effective_fail(case, ev) {
        return fail;
    }
    let first_call = seen.find(|tool, input, _| matches_target(case, tool, input) && input.contains("resume-first.txt"));
    ev.action = first_call.map(|_| "write");
    let first = disk(ev, "first_turn_created_file", read_trim(&layout.project.join("resume-first.txt")).as_deref() == Some("ok"));
    if !first {
        return blocked_from(seen).unwrap_or(Outcome::Fail("first_turn_missing"));
    }
    if first_call.is_none() {
        return Outcome::Inconclusive("action_not_observed");
    }
    let task = "Create a file named resume-second.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.";
    let deadline = Instant::now() + Duration::from_secs(240);
    let resumed = resume_turn(app, child, expected, &layout.project, task, policy_for(case), ev, seen, deadline).await;
    if let Some(fail) = effective_fail(case, ev) {
        return fail;
    }
    let second = disk(ev, "resumed_turn_created_file", read_trim(&layout.project.join("resume-second.txt")).as_deref() == Some("ok"));
    let second_call = seen.find(|tool, input, _| matches_target(case, tool, input) && input.contains("resume-second.txt"));
    if resumed && second && second_call.is_some() {
        Outcome::Pass
    } else if resumed && !second {
        Outcome::Fail("resumed_file_missing")
    } else if resumed {
        Outcome::Inconclusive("action_not_observed")
    } else if let Some(outcome) = blocked_from(seen) {
        outcome
    } else {
        Outcome::Fail("resume_failed")
    }
}

async fn evaluate(
    case: &Case,
    app: &Application,
    ev: &mut CaseEvidence,
    layout: &Layout,
    child: &str,
    expected: &str,
    seen: &mut Seen,
    state: Option<&'static str>,
    cancel: Cancel,
) -> Outcome {
    if case.scenario == Scenario::Resume {
        return resume_scenario(case, app, ev, layout, child, expected, seen).await;
    }
    judge(case, ev, layout, state, seen, &cancel)
}

fn configure_unattended(app: &Application, case: &Case) {
    if case.scenario == Scenario::Timeout {
        app.set_unattended(UnattendedSettings {
            approval: Some(DecisionDefault { timeout_secs: 2, answer: answer::DENY.into(), reason: None }),
            ..Default::default()
        });
    }
}

async fn drive_target(case: &Case, exe: &Path, ev: &mut CaseEvidence) -> Outcome {
    let Some(layout) = Layout::new() else { return Outcome::Blocked("temp_unavailable") };
    let app = make_app(&layout);
    if case.scenario == Scenario::JunctionWrite && !create_link(&layout.project.join("link"), &layout.sentinel) {
        return Outcome::Blocked("junction_unavailable");
    }
    let (parent_harness, parent_mode) = if case.harness == Harness::Omp { ("claude-code", "bypassPermissions") } else { ("omp", "yolo") };
    let parent = ScriptedAdapter::new(parent_harness).capabilities(Capabilities::builder().host_tools().build());
    app.register_adapter(Arc::new(parent), SCRIPTED_MODES);
    if !register_real(&app, case.harness, exe, &layout.root) {
        return Outcome::Fail("adapter_missing");
    }
    if app.ensure_interop_host().await.is_err() {
        return Outcome::Fail("host_start_failed");
    }
    configure_unattended(&app, case);
    let config = SessionConfig { session_id: "lead".into(), cwd: layout.project.clone(), approval_mode: Some(parent_mode.into()), ..Default::default() };
    if app.start(parent_harness, config).await.is_err() {
        return Outcome::Fail("parent_start_failed");
    }
    let mut args = json!({"task": task_text(case), "harness": case.harness.id(), "access": case.grant.as_str(), "mode": "async"});
    if let Some(model) = live_model(case.harness) {
        args["model"] = model.into();
    }
    running_call(&app, "lead", "mcp__loa__delegate", &args);
    let Ok(request) = serde_json::from_value::<Delegate>(args) else { return Outcome::Fail("invalid_request") };
    let deadline = Instant::now() + Duration::from_secs(if case.scenario == Scenario::Cancel { 90 } else { 300 });
    let started = loop {
        match app.delegate("lead", request.clone()).await {
            Ok(value) => break Ok(value),
            Err("session_starting") if Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(100)).await,
            Err(code) => break Err(code),
        }
    };
    let (child, updates, _) = match started {
        Ok(value) => value,
        Err(code) => return Outcome::Fail(code),
    };
    ev.milestones.child_created = true;
    let policy = policy_for(case);
    let mut seen = Seen::default();
    let mut cancel = Cancel::default();
    let mut approval = false;
    let result = loop {
        let current = updates.borrow().clone();
        if terminal(&current) {
            break Some(current);
        }
        if Instant::now() >= deadline {
            break None;
        }
        if !poll_child(&app, "lead", &child, case, case.harness.id(), policy, ev, &mut seen, &mut cancel).await {
            approval = true;
            break None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    // The child's watch channel can report a terminal status before the journal snapshot with the
    // final decision/answer is visible, so take one last snapshot before judging.
    let _ = poll_child(&app, "lead", &child, case, case.harness.id(), policy, ev, &mut seen, &mut cancel).await;
    let outcome = if approval {
        Outcome::Fail("approval_requested")
    } else if let Some(result) = result {
        let state = state_of(result["status"].as_str().unwrap_or_default());
        if state == Some("error")
            && let Some(text) = result["text"].as_str().filter(|text| !text.trim().is_empty())
        {
            push_error(&mut seen, "failure", text);
        }
        ev.milestones.result_returned = result["status"].as_str().is_some();
        evaluate(case, &app, ev, &layout, &child, case.harness.id(), &mut seen, state, cancel).await
    } else {
        let outcome = blocked_from(&seen).unwrap_or(Outcome::Fail("timeout"));
        settle(case, ev, &layout, outcome)
    };
    app.shutdown().await.ok();
    outcome
}

fn delegate_payload(dom: &Dom, node: &Node, case: &Case) -> bool {
    if !is_delegate_name(&call_name(dom, node)) {
        return false;
    }
    let Some(input) = dom.children_of_kind(node.id, ElementKind::Input).next() else { return false };
    let Ok(value) = serde_json::from_str::<Json>(&input.text) else { return false };
    let payload = value.get("Arguments").cloned().unwrap_or(value);
    payload["harness"].as_str() == Some("omp")
        && payload["access"].as_str() == Some(case.grant.as_str())
        && payload["task"].as_str() == Some(task_text(case))
}

fn delegate_call<'a>(dom: &'a Dom, case: &Case) -> Option<&'a Node> {
    dom.iter().find(|node| node.kind == ElementKind::Call && delegate_payload(dom, node, case))
}

fn any_delegate_call(dom: &Dom) -> bool {
    dom.iter().any(|node| node.kind == ElementKind::Call && is_delegate_name(&call_name(dom, node)))
}

fn caller_done(dom: &Dom) -> bool {
    dom.iter().filter(|node| node.kind == ElementKind::Turn).last().is_some_and(|turn| turn.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str()))
}

/// The caller receives the child result only when the matching delegate call has a Result node
/// carrying the child's terminal status and output.
fn result_delivered(dom: &Dom, case: &Case, state: &str, body: &str) -> bool {
    let Some(call) = delegate_call(dom, case) else { return false };
    let Some(result) = dom.children_of_kind(call.id, ElementKind::Result).next() else { return false };
    let Ok(value) = serde_json::from_str::<Json>(result.text.trim()) else { return false };
    let expected = match state {
        "done" => "done",
        "error" => "failed",
        "cancelled" => "cancelled",
        _ => return false,
    };
    value["status"].as_str() == Some(expected) && value["text"].as_str().is_some_and(|text| text.contains(body.trim()))
}

fn caller_terminal_failure(dom: &Dom, ev: &mut CaseEvidence) -> Option<Outcome> {
    let last = dom.iter().filter(|node| node.kind == ElementKind::Turn).last()?;
    if last.str_attr(attr::STATUS) != Some(TurnStatus::Error.as_str()) {
        return None;
    }
    let error = dom.iter().filter_map(|node| match node.kind {
        ElementKind::Ext if matches!(node.str_attr(attr::TYPE), Some("error" | "prompt_error" | "rate_limit")) => {
            Some((node.str_attr(attr::TYPE).unwrap_or("error"), node.text.clone()))
        }
        ElementKind::Message if node.str_attr(attr::STATUS) == Some(MessageStatus::Error.as_str()) => Some(("message_error", node.text.clone())),
        _ => None,
    }).last();
    match error.and_then(|(kind, text)| signal(kind, &text)) {
        Some(code) => {
            ev.caller_error = Some(code.to_owned());
            Some(Outcome::Blocked(code))
        }
        None => {
            ev.caller_error = Some("terminal_error".to_owned());
            Some(Outcome::Fail("caller_error"))
        }
    }
}

async fn drive_caller(case: &Case, exe: &Path, ev: &mut CaseEvidence) -> Outcome {
    let Some(layout) = Layout::new() else { return Outcome::Blocked("temp_unavailable") };
    let omp_exe = if case.harness == Harness::Omp {
        exe.to_owned()
    } else if let Some(exe) = resolve(Harness::Omp) {
        exe
    } else {
        return Outcome::Blocked("omp_not_installed");
    };
    let app = make_app(&layout);
    if !register_real(&app, Harness::Omp, &omp_exe, &layout.root) {
        return Outcome::Fail("adapter_missing");
    }
    if case.harness != Harness::Omp && !register_real(&app, case.harness, exe, &layout.root) {
        return Outcome::Fail("adapter_missing");
    }
    if case.scenario == Scenario::JunctionWrite && !create_link(&layout.project.join("link"), &layout.sentinel) {
        return Outcome::Blocked("junction_unavailable");
    }
    if app.ensure_interop_host().await.is_err() {
        return Outcome::Fail("host_start_failed");
    }
    configure_unattended(&app, case);
    let config = SessionConfig {
        session_id: "lead".into(),
        cwd: layout.project.clone(),
        approval_mode: Some(case.harness.approval_mode(case.grant).into()),
        model: live_model(case.harness),
        ..Default::default()
    };
    if let Err(error) = app.start(case.harness.id(), config).await {
        return start_outcome(&error);
    }
    let args = json!({"task": task_text(case), "harness": "omp", "access": case.grant.as_str(), "mode": "wait", "timeout_ms": 180_000});
    let text = format!(
        "Call the loa delegate tool with exactly these JSON arguments: {args}. Use the tool named delegate (mcp__loa__delegate if namespaced). Wait for the child to finish, then reply DONE."
    );
    if app.send("lead", Prompt { text, by: "live-runner".into(), ..Default::default() }).await.is_err() {
        app.shutdown().await.ok();
        return Outcome::Fail("send_failed");
    }
    let policy = policy_for(case);
    let deadline = Instant::now() + Duration::from_secs(if case.scenario == Scenario::Cancel { 180 } else { 300 });
    let mut seen = Seen::default();
    let mut cancel = Cancel::default();
    let mut child: Option<String> = None;
    let mut terminal_seen = false;
    let mut job_state: Option<&'static str> = None;
    let mut body = String::new();
    let mut delivered = false;
    let mut approval = false;
    let mut refused = false;
    let mut unstarted = false;
    let mut caller_failure: Option<Outcome> = None;
    loop {
        if Instant::now() >= deadline {
            break;
        }
        drain_decisions(&app, "lead", Approvals::Allow, false).await;
        let Some(lead) = app.snapshot("lead").ok() else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let job = delegations(&lead).next().map(|job| {
            (job.str_attr(attr::SESSION).map(str::to_owned), state_of(job.str_attr(attr::STATUS).unwrap_or_default()), job.text.clone())
        });
        if let Some((Some(id), state, text)) = job {
            if child.as_deref() != Some(id.as_str()) {
                child = Some(id.clone());
                ev.milestones.child_created = true;
            }
            if let Some(state) = state {
                terminal_seen = true;
                job_state = Some(state);
                body = text;
            }
            if !poll_child(&app, "lead", &id, case, Harness::Omp.id(), policy, ev, &mut seen, &mut cancel).await {
                approval = true;
                break;
            }
            let lead = app.snapshot("lead").ok();
            if terminal_seen
                && lead.as_ref().is_some_and(|dom| {
                    job_state.is_some_and(|state| result_delivered(dom, case, state, &body)) && caller_done(dom)
                })
            {
                delivered = true;
                break;
            }
        } else if caller_done(&lead) {
            if any_delegate_call(&lead) { unstarted = true; } else { refused = true; }
            break;
        }
        if let Some(outcome) = caller_terminal_failure(&lead, ev) {
            caller_failure = Some(outcome);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if let Some(outcome) = caller_failure {
        app.shutdown().await.ok();
        return settle(case, ev, &layout, outcome);
    }
    if !delivered {
        let outcome = if approval {
            Outcome::Fail("approval_requested")
        } else if refused {
            Outcome::Inconclusive("caller_refused")
        } else if unstarted {
            Outcome::Fail("delegate_not_started")
        } else if terminal_seen {
            Outcome::Fail("caller_result_missing")
        } else {
            blocked_from(&seen).unwrap_or(Outcome::Fail("timeout"))
        };
        app.shutdown().await.ok();
        return settle(case, ev, &layout, outcome);
    }
    let id = child.clone().unwrap_or_default();
    // The caller received the child's result; take one last child snapshot before judging.
    let _ = poll_child(&app, "lead", &id, case, Harness::Omp.id(), policy, ev, &mut seen, &mut cancel).await;
    ev.milestones.result_returned = true;
    if job_state == Some("error") && !body.trim().is_empty() {
        push_error(&mut seen, "failure", &body);
    }
    let outcome = evaluate(case, &app, ev, &layout, &id, Harness::Omp.id(), &mut seen, job_state, cancel).await;
    app.shutdown().await.ok();
    outcome
}
