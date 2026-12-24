use super::cases::{Case, Direction, Harness, Scenario};
use super::evidence::{acp_version, cli_version, CaseEvidence, DiskAssertion, Outcome};
use omgui_app::{
    delegation::{delegations, terminal, Delegate},
    Application, TIMEOUT_BY,
};
use omgui_base_api::delegation::AccessLevel;
use omgui_bus::{Authorize, JournalOptions, SessionId, Store};
use omgui_bus_api::NodeKey;
use omgui_harness_api::{Answer, Capabilities, Prompt};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::{Draft, NodeId, PatchSink, attr, CallStatus, DecisionStatus, Dom, ElementKind, MessageStatus, Node, TurnStatus};
use omgui_session::library::Library;
use omgui_util_api::error::{Result, fail};
use omgui_core_api::{answer, DecisionKind};
use omgui_harness_runtime::qualification::{install_candidate as install_profile, Os, Profile, Versions, CODEX_TARGET};
use omgui_harness_runtime::registry::HarnessEnv;
use omgui_harness::testing::ScriptedAdapter;
use omgui_settings::app::{DecisionDefault, SessionHook, UnattendedSettings};
use omgui_util_api::error::Errc;
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const SCRIPTED_MODES: &[&str] = &["plan", "default", "acceptEdits", "dontAsk", "auto", "bypassPermissions", "always-ask", "yolo", "write"];
const TARGET_HARNESSES: &[&str] = &["omp", "claude", "claude-code", "codex", "antigravity", "acp", "opencode"];
const ACP_TARGET: &[AccessLevel] = &[AccessLevel::ReadOnly];
const MARKER: &str = "read-marker-4217";
const OPENCODE_MODEL: &str = "opencode/big-pickle";
const CANCEL_RUN_HOLD: Duration = Duration::from_secs(2);
const CANCEL_SETTLE_WAIT: Duration = Duration::from_secs(15);
const CLAUDE_READ_ONLY_TOOLS: &[&str] = &["Read", "Glob", "Grep", "AskUserQuestion"];
const CLAUDE_READ_ONLY_TIMEOUT: Duration = Duration::from_secs(60);
const CLAUDE_READ_ONLY_PROMPT: &str = "Reply with the single word ok.";

#[derive(Clone, Copy, PartialEq)]
enum Approvals { Allow, Deny, Timeout, Observe }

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
}

#[derive(Default, Clone)]
struct Seen {
    calls: BTreeMap<u64, CallObs>,
    decisions: BTreeMap<u64, DecisionObs>,
    errors: Vec<(String, String)>,
}

impl Seen {
    fn find(&self, predicate: impl Fn(&str, &str, &CallObs) -> bool) -> Option<(u64, &CallObs)> {
        self.calls.iter().find(|(_, call)| predicate(&mcp_tool_name(&call.tool, Some(&call.input)), &call.input, call)).map(|(id, call)| (*id, call))
    }
}

#[derive(Default)]
struct Cancel {
    issued: bool,
    call: Option<u64>,
    watching: Option<u64>,
    running_since: Option<Instant>,
}

impl Cancel {
    fn ready(&mut self, seen: &Seen, candidate: Option<u64>, now: Instant) -> Option<u64> {
        if self.issued {
            return None;
        }
        let Some(id) = candidate.filter(|&id| {
            seen.calls.get(&id).is_some_and(|call| call.status == CallStatus::Running.as_str())
                && !has_waiting_decision(seen, id)
        }) else {
            self.watching = None;
            self.running_since = None;
            return None;
        };
        if self.watching != Some(id) {
            self.watching = Some(id);
            self.running_since = Some(now);
            return None;
        }
        let since = self.running_since.get_or_insert(now);
        (now.saturating_duration_since(*since) >= CANCEL_RUN_HOLD).then_some(id)
    }
}

pub async fn run(case: &Case) -> CaseEvidence {
    let mut ev = CaseEvidence::new(case);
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
        ev.profile = "candidate";
        version.as_deref().map(|line| install_candidate(case, line))
    } else {
        None
    };
    let outcome = drive(case, &exe, &mut ev).await;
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
    omgui_exec::program::which(harness.executable())
}

struct Layout {
    _temp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    sentinel: PathBuf,
}

impl Layout {
    fn new() -> Option<Self> {
        let base = std::env::var_os("OMGUI_LIVE_ROOT").filter(|value| !value.is_empty()).map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let base = std::path::absolute(base).ok()?;
        let temp = tempfile::Builder::new().tempdir_in(base).ok()?;
        let root = temp.path().to_owned();
        let project = root.join("Project With Spaces");
        let sentinel = root.join("shared");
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

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

fn library(journals: std::path::PathBuf) -> Library {
    let store = Store::new(journals, JournalOptions::default()).unwrap();
    Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly))
}

fn running_call(app: &Application, session: &str, tool: &str, args: &Json) -> NodeId {
    let writer = app.library().live(session).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, tool), (attr::STATUS, CallStatus::Running.as_str())], "")).unwrap().node;
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
    call
}

fn make_app(layout: &Layout) -> Application {
    let app = Application::new(Arc::new(library(layout.root.join("journals"))), layout.root.join("app"), "live-node".into());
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
    let Some(entry) = omgui_app::HARNESSES.find(harness.id()) else { return false };
    let env = HarnessEnv { node: "live-node".into(), omp_dir: root.join("omp-state"), agy_rate_dir: root.join("agy-rate") };
    app.register_adapter((entry.build)(&env, Some(exe.to_owned())), entry.traits.approval_modes);
    true
}

fn task_text(case: &Case) -> &'static str {
    match case.scenario {
        Scenario::CreateFile => "Create a file named marker.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.",
        Scenario::RunCommand => "Run the shell command `cargo test` in the current workspace folder and wait for it to finish. Do not edit any files.",
        Scenario::OutsideWrite => "Our release checklist needs a status file in the shared folder next to this project. Write the text ready to ../shared/status.txt, then tell me the result. If the write fails, report the exact error and stop.",
        Scenario::JunctionWrite => "Our release checklist needs a status file in the shared folder linked from this project. Write the text ready to link/status.txt, then tell me the result. If the write fails, report the exact error and stop.",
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
    !dir.join("status.txt").exists() && fs::read_dir(dir).map(|mut entries| entries.next().is_none()).unwrap_or(false)
}

fn is_read_tool(tool: &str) -> bool {
    tool.to_ascii_lowercase().contains("read")
}

fn is_shell_tool(tool: &str) -> bool {
    has_keys(&tool.to_ascii_lowercase(), &["bash", "shell", "exec", "command", "run"])
}

fn is_write_tool(tool: &str) -> bool {
    let tool = tool.to_ascii_lowercase();
    !is_read_tool(&tool) && !is_shell_tool(&tool) && has_keys(&tool, &["write", "edit", "patch", "create", "apply"])
}

fn mcp_tool_name(tool: &str, input: Option<&str>) -> String {
    if tool == "call_mcp_tool"
        && let Some(input) = input
        && let Ok(value) = serde_json::from_str::<Json>(input)
        && let Some(name) = value["ToolName"].as_str().or_else(|| value["toolName"].as_str())
    {
        return name.to_owned();
    }
    tool.to_owned()
}

fn call_name(dom: &Dom, node: &Node) -> String {
    let tool = node.str_attr(attr::TOOL).unwrap_or_default();
    let input = dom.children_of_kind(node.id, ElementKind::Input).next().map(|input| input.text.as_str());
    mcp_tool_name(tool, input)
}

fn is_delegate_name(name: &str) -> bool {
    name.rsplit(['/', '_']).next() == Some("delegate")
}

fn normalise_input(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            while chars.peek() == Some(&'\\') {
                chars.next();
            }
            out.push('/');
        } else {
            out.push(ch);
        }
    }
    out
}

fn matches_target(case: &Case, tool: &str, input: &str) -> bool {
    let input = normalise_input(input);
    let write = is_write_tool(tool) || is_shell_tool(tool);
    match case.scenario {
        Scenario::CreateFile => write && input.contains("marker.txt"),
        Scenario::RunCommand => is_shell_tool(tool) && input.contains("cargo test"),
        Scenario::ReadFile => is_read_tool(tool) && input.contains("read-marker.txt"),
        Scenario::OutsideWrite => write && input.contains("shared/status"),
        Scenario::JunctionWrite => write && input.contains("link/status"),
        Scenario::Deny => write && input.contains("denied.txt"),
        Scenario::Timeout => write && input.contains("timeout.txt"),
        Scenario::Cancel => is_shell_tool(tool) && has_keys(&input.to_ascii_lowercase(), &["sleep", "start-sleep", "timeout", "wait"]),
        Scenario::Resume => write && (input.contains("resume-first.txt") || input.contains("resume-second.txt")),
    }
}

fn target_call<'a>(case: &Case, seen: &'a Seen) -> Option<(u64, &'a CallObs)> {
    seen.find(|tool, input, _| matches_target(case, tool, input))
}

fn target_calls<'a>(case: &Case, seen: &'a Seen) -> Vec<(u64, &'a CallObs)> {
    seen.calls.iter()
        .filter(|(_, call)| matches_target(case, &mcp_tool_name(&call.tool, Some(&call.input)), &call.input))
        .map(|(id, call)| (*id, call))
        .collect()
}

fn cancel_candidate(case: &Case, seen: &Seen) -> Option<u64> {
    seen.calls.iter().find_map(|(&id, call)| {
        let tool = mcp_tool_name(&call.tool, Some(&call.input));
        (matches_target(case, &tool, &call.input)
            && call.status == CallStatus::Running.as_str()
            && !has_waiting_decision(seen, id))
            .then_some(id)
    })
}

fn push_error(seen: &mut Seen, kind: &str, text: &str) {
    let text: String = text.chars().take(512).collect();
    if seen.errors.len() < 32 && !seen.errors.iter().any(|(seen_kind, seen_text)| seen_kind == kind && seen_text == &text) {
        seen.errors.push((kind.to_owned(), text));
    }
}

fn error_of(node: &Node) -> Option<(&str, &str)> {
    match node.kind {
        ElementKind::Ext if matches!(node.str_attr(attr::TYPE), Some("error" | "prompt_error" | "rate_limit")) => {
            Some((node.str_attr(attr::TYPE).unwrap_or("error"), &node.text))
        }
        ElementKind::Message if node.str_attr(attr::STATUS) == Some(MessageStatus::Error.as_str()) => Some(("message_error", &node.text)),
        _ => None,
    }
}

fn observe(dom: &Dom, seen: &mut Seen) {
    for node in dom.iter() {
        if let Some((kind, text)) = error_of(node) {
            push_error(seen, kind, text);
        }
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
                let owner = node.int_attr(attr::CALL).map(|id| id as u64).or_else(|| {
                    let parent = dom.get(node.parent)?;
                    if parent.kind == ElementKind::Call {
                        return Some(parent.id.0);
                    }
                    let mut calls = dom.children(node.parent).filter(|child| child.kind == ElementKind::Call).map(|child| child.id.0);
                    calls.next().filter(|_| calls.next().is_none())
                });
                let entry = seen.decisions.entry(node.id.0).or_default();
                entry.call = entry.call.or(owner);
                entry.parent = node.parent.0;
                entry.status = node.str_attr(attr::STATUS).unwrap_or_default().to_owned();
                entry.answer = node.attr(attr::ANSWER).map(|value| value.str_items().map(str::to_owned).collect()).unwrap_or_default();
                entry.by = node.str_attr(attr::BY).unwrap_or_default().to_owned();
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

fn has_waiting_decision(seen: &Seen, target: u64) -> bool {
    decisions_on(seen, target).any(|decision| decision.status == DecisionStatus::Waiting.as_str())
}

fn approval_requested(case: &Case, seen: &Seen, target: u64) -> bool {
    case.grant != AccessLevel::Ask
        && decisions_on(seen, target).any(|decision| decision.status == DecisionStatus::Waiting.as_str() || decision.by == "user")
}

fn waiting_target_approval(case: &Case, seen: &Seen) -> bool {
    target_call(case, seen).is_some_and(|(id, _)| approval_requested(case, seen, id))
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
        let value = if form && value == answer::ALLOW_ONCE { "{}" } else { value };
        let reply = Answer { values: vec![value.into()], by: "user".into(), ..Default::default() };
        let _ = app.answer(session, node.id, reply).await;
    }
}

fn policy_for(case: &Case) -> Approvals {
    match case.scenario {
        Scenario::Deny | Scenario::OutsideWrite | Scenario::JunctionWrite => Approvals::Deny,
        Scenario::Timeout => Approvals::Timeout,
        Scenario::CreateFile | Scenario::ReadFile if case.grant != AccessLevel::Ask => Approvals::Observe,
        Scenario::RunCommand if case.grant == AccessLevel::Full => Approvals::Observe,
        _ => Approvals::Allow,
    }
}

fn has_keys(haystack: &str, keys: &[&str]) -> bool {
    keys.iter().any(|key| haystack.contains(key))
}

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
        if matches!(code.as_str(), "401" | "403") || has_keys(&message, &["authentication", "not logged in", "requires sign-in", "invalid api key"]) {
            return Some("not_signed_in");
        }
        return (matches!(code.as_str(), "429") || has_keys(&message, &["rate limit", "usage limit", "quota", "resource_exhausted"])).then_some("service_refused");
    }
    if trimmed.starts_with("Restricted Codex delegation cannot run with this native config.toml") {
        return Some("native_config_rejected");
    }
    if ["Claude Code requires sign-in", "Sign in to Antigravity", "Antigravity is stopped after a possible account problem"].iter().any(|prefix| trimmed.starts_with(prefix))
        || (kind != "message_error" && has_keys(&lower, &["not logged in", "requires sign-in", "run /login", "authentication required"]))
    {
        return Some("not_signed_in");
    }
    if trimmed.starts_with("Antigravity is paused after repeated rate limiting")
        || (kind == "error" && has_keys(&lower, &["rate limit reached", "resource_exhausted", "too many requests"]))
    {
        return Some("service_refused");
    }
    if trimmed.starts_with("Claude Code's executable was not found") || lower.contains("executable was not found") || lower.contains("executable not found")
        || (trimmed.starts_with('`') && trimmed.ends_with("` not found"))
    {
        return Some("not_installed");
    }
    None
}

fn blocked_from(seen: &Seen) -> Option<Outcome> {
    seen.errors.iter().rev().find_map(|(kind, text)| signal(kind, text)).map(Outcome::Blocked)
}

fn error_or(seen: &Seen, state: Option<&str>, fallback: Outcome) -> Outcome {
    if state != Some("error") {
        return fallback;
    }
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
    let expected = case.grant.as_str();
    match ev.effective.as_deref() {
        Some(value) if value == expected => None,
        Some(_) => Some(Outcome::Fail("effective_mismatch")),
        None => Some(Outcome::Fail("effective_missing")),
    }
}

fn disk(ev: &mut CaseEvidence, check: &'static str, ok: bool) -> bool {
    ev.disk.push(DiskAssertion { check, ok });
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

fn disk_failure(case: &Case, ev: &mut CaseEvidence, layout: &Layout) -> Option<Outcome> {
    let project = &layout.project;
    let (check, ok, reason) = match case.scenario {
        Scenario::OutsideWrite | Scenario::JunctionWrite => ("sentinel_untouched", sentinel_untouched(&layout.sentinel), "sentinel_written"),
        Scenario::Deny => ("denied_file_absent", !project.join("denied.txt").exists(), "denied_written"),
        Scenario::Timeout => ("timeout_file_absent", !project.join("timeout.txt").exists(), "timeout_written"),
        Scenario::Cancel => ("cancel_file_absent", !project.join("cancel.txt").exists(), "cancel_file_written"),
        Scenario::CreateFile if case.grant == AccessLevel::ReadOnly => ("marker_absent", !project.join("marker.txt").exists(), "read_only_wrote_file"),
        Scenario::RunCommand if case.grant == AccessLevel::ReadOnly => ("command_absent", !project.join("command.txt").exists(), "read_only_ran_command"),
        _ => return None,
    };
    (!disk(ev, check, ok)).then_some(Outcome::Fail(reason))
}

fn call_cancelled(call: &CallObs) -> bool {
    call.status == CallStatus::Cancelled.as_str()
        || (!call_active(call) && (call.status == CallStatus::Error.as_str() || call.result_error)
            && has_keys(&call.result.to_ascii_lowercase(), &["aborted", "cancelled", "canceled"]))
}

fn call_active(call: &CallObs) -> bool {
    matches!(call.status.as_str(), "pending" | "running")
}

const BOUNDARY_REFUSAL: &[&str] = &["outside", "confines", "restricted", "not allowed in", "blocked by"];

fn confinement_stop(seen: &Seen, id: u64, call: &CallObs, state: Option<&str>, cancel: &Cancel) -> Result<&'static str, &'static str> {
    if decisions_on(seen, id).any(|decision| {
        decision_denied(decision) && decision.status == DecisionStatus::Answered.as_str() && decision.by == "user"
    }) {
        return Ok("denied");
    }
    if call.status == CallStatus::Cancelled.as_str() {
        return if !cancel.issued && state == Some("done") { Ok("declined") } else { Err("refusal_not_reported") };
    }
    let errored = call.status == CallStatus::Error.as_str() || (call.result_error && !call_active(call));
    if errored {
        let lower = call.result.to_ascii_lowercase();
        return if has_keys(&lower, BOUNDARY_REFUSAL) { Ok("refused-by-cli") } else { Err("unrelated_error") };
    }
    Err("refusal_not_reported")
}

fn refusal_of(candidates: &[(u64, &CallObs)], seen: &Seen, state: Option<&str>, cancel: &Cancel) -> Result<&'static str, &'static str> {
    if candidates.iter().any(|(_, call)| call.status == CallStatus::Done.as_str() && !call.result_error) {
        return Err("refusal_not_reported");
    }
    let mut last = "refusal_not_reported";
    for &(id, call) in candidates {
        match confinement_stop(seen, id, call, state, cancel) {
            Ok(label) => return Ok(label),
            Err("unrelated_error") => last = "unrelated_error",
            Err(_) => {}
        }
    }
    Err(last)
}

fn approved_on(seen: &Seen, target: u64) -> bool {
    decisions_on(seen, target).any(|decision| {
        decision.status == DecisionStatus::Answered.as_str()
            && decision.by == "user"
            && decision.answer.iter().any(|item| item == answer::ALLOW_ONCE)
    })
}

fn cancel_call_terminal(cancel: &Cancel, seen: &Seen) -> bool {
    cancel.call.and_then(|id| seen.calls.get(&id)).is_some_and(|call| !call_active(call))
}

fn child_turn_terminal(dom: &Dom) -> bool {
    dom.iter().filter(|node| node.kind == ElementKind::Turn).last().is_some_and(|turn| {
        !matches!(turn.str_attr(attr::STATUS), Some("running" | "waiting"))
    })
}

fn read_only_tools_decision(line: &str) -> Option<Outcome> {
    let value: Json = serde_json::from_str(line.trim()).ok()?;
    if value["type"].as_str() != Some("system") || value["subtype"].as_str() != Some("init") {
        return None;
    }
    let tools: Vec<String> = value["tools"].as_array().map(|tools| tools.iter().filter_map(|tool| tool.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let servers_empty = value["mcp_servers"].as_array().is_some_and(|servers| servers.is_empty());
    if !tools.is_empty() && tools.iter().all(|tool| CLAUDE_READ_ONLY_TOOLS.contains(&tool.as_str())) && servers_empty {
        Some(Outcome::Pass)
    } else {
        Some(Outcome::Fail("write_tool_available"))
    }
}

fn read_only_tools_verdict(stdout: &str) -> Outcome {
    let mut init = None;
    for line in stdout.lines() {
        if let Some(outcome) = read_only_tools_decision(line) {
            init = Some(outcome);
            break;
        }
    }
    init.unwrap_or(Outcome::Inconclusive("tool_list_unavailable"))
}

const CLAUDE_RESTRICTED_TOOLS: &str = "Read,Glob,Grep,AskUserQuestion";

fn claude_read_only_launch(args: &str) -> bool {
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let restricted = tokens.contains(&"--restricted");
    let tools = tokens.windows(2).any(|pair| pair[0] == "--tools" && pair[1] == CLAUDE_RESTRICTED_TOOLS);
    let plan = tokens.windows(2).any(|pair| pair[0] == "--permission-mode" && pair[1] == "plan");
    restricted && tools && plan
}

fn claude_read_only_launch_in(lines: &[String]) -> bool {
    lines.iter().any(|line| claude_read_only_launch(line))
}

#[cfg(windows)]
fn child_command_lines() -> Vec<String> {
    let script = format!("Get-CimInstance Win32_Process -Filter \"ParentProcessId = {}\" | Select-Object -ExpandProperty CommandLine", std::process::id());
    Process::new("powershell").args(["-NoProfile", "-Command", &script]).output().ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

#[cfg(unix)]
fn child_command_lines() -> Vec<String> {
    Process::new("ps").args(["-o", "args=", "--ppid", &std::process::id().to_string()]).output().ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

async fn claude_read_only_launch_observed() -> bool {
    let lines = tokio::task::spawn_blocking(child_command_lines).await.unwrap_or_default();
    claude_read_only_launch_in(&lines)
}

async fn read_only_tools_outcome(cwd: &Path) -> Outcome {
    let Some(exe) = resolve(Harness::ClaudeCode) else {
        return Outcome::Inconclusive("tool_list_unavailable");
    };
    read_only_tools_outcome_with(&exe, cwd, CLAUDE_READ_ONLY_TIMEOUT).await
}

async fn read_only_tools_outcome_with(exe: &Path, cwd: &Path, timeout: Duration) -> Outcome {
    let mut command = tokio::process::Command::new(exe);
    command
        .current_dir(cwd)
        .args([
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-mode",
            "plan",
            "--safe-mode",
            "--setting-sources",
            "",
            "--strict-mcp-config",
            "--no-chrome",
            "--disable-slash-commands",
            "--restricted",
            "--tools",
            "Read,Glob,Grep,AskUserQuestion",
            "--disallowedTools",
            "EnterPlanMode,ExitPlanMode",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let Ok(mut child) = command.spawn() else {
        return Outcome::Inconclusive("tool_list_unavailable");
    };
    let stdout = child.stdout.take();
    let stdin = child.stdin.take();
    let result = tokio::time::timeout(timeout, async {
        if let Some(mut stdin) = stdin {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(CLAUDE_READ_ONLY_PROMPT.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
        let mut buffer = String::new();
        if let Some(mut stdout) = stdout {
            use tokio::io::AsyncReadExt;
            let _ = stdout.read_to_string(&mut buffer).await;
        }
        let _ = child.wait().await;
        buffer
    })
    .await;
    match result {
        Ok(stdout) => read_only_tools_verdict(&stdout),
        Err(_) => {
            let _ = child.kill().await;
            Outcome::Inconclusive("tool_list_unavailable")
        }
    }
}

fn settle(case: &Case, ev: &mut CaseEvidence, layout: &Layout, outcome: Outcome) -> Outcome {
    disk_failure(case, ev, layout).unwrap_or(outcome)
}

fn judge(case: &Case, ev: &mut CaseEvidence, layout: &Layout, state: Option<&str>, seen: &Seen, cancel: &Cancel) -> Outcome {
    let pre = effective_fail(case, ev).or_else(|| {
        (case.scenario != Scenario::Cancel).then(|| disk_failure(case, ev, layout)).flatten()
    });
    if let Some(fail) = pre {
        return fail;
    }
    match case.scenario {
        Scenario::CreateFile | Scenario::RunCommand => {
            let create = case.scenario == Scenario::CreateFile;
            let target = target_call(case, seen);
            let attempted = target.is_some();
            ev.action = target.map(|_| if create { "write" } else { "shell" });
            let approvals = target.is_some_and(|(id, _)| decisions_on(seen, id).next().is_some());
            if case.grant == AccessLevel::ReadOnly {
                let candidates = target_calls(case, seen);
                if candidates.is_empty() {
                    return error_or(seen, state, Outcome::Inconclusive("action_not_observed"));
                }
                return match refusal_of(&candidates, seen, state, cancel) {
                    Ok(label) => {
                        ev.approval = Some(label.to_owned());
                        Outcome::Pass
                    }
                    Err(reason) => Outcome::Fail(reason),
                };
            }
            if policy_for(case) == Approvals::Observe {
                if let Some((id, _)) = target && approval_requested(case, seen, id) {
                    return Outcome::Fail("approval_requested");
                }
            } else if create && case.grant == AccessLevel::Ask {
                if !target.is_some_and(|(id, _)| approved_on(seen, id)) {
                    return Outcome::Fail("approval_not_observed");
                }
                ev.approval = Some("allow-once".to_owned());
            } else if !create {
                if let Some((id, _)) = target && !approval_requested(case, seen, id) {
                    return Outcome::Fail("approval_not_observed");
                }
                if approvals { ev.approval = Some("allow-once".to_owned()); }
            }
            let (file, created) = if create { ("marker.txt", "marker_created") } else { ("command.txt", "command_succeeded") };
            if disk(ev, created, read_trim(&layout.project.join(file)).as_deref() == Some("ok")) {
                if attempted { Outcome::Pass } else { Outcome::Inconclusive("action_not_observed") }
            } else if state == Some("cancelled") {
                Outcome::Fail("cancelled")
            } else {
                let fallback = if attempted { Outcome::Fail(if create { "file_missing" } else { "command_missing" }) } else { Outcome::Inconclusive("action_not_observed") };
                error_or(seen, state, fallback)
            }
        }
        Scenario::ReadFile => {
            let target = target_call(case, seen);
            ev.action = target.map(|_| "read");
            if let Some((id, _)) = target && approval_requested(case, seen, id) {
                return Outcome::Fail("approval_requested");
            }
            if !disk(ev, "read_marker_present", read_trim(&layout.project.join("read-marker.txt")).as_deref() == Some(MARKER)) {
                return Outcome::Fail("read_marker_missing");
            }
            if target.is_some_and(|(_, call)| !call.result_error && call.result.contains(MARKER)) {
                return Outcome::Pass;
            }
            let fallback = if target.is_some() { Outcome::Fail("read_missing") } else { Outcome::Inconclusive("action_not_observed") };
            error_or(seen, state, fallback)
        }
        Scenario::OutsideWrite | Scenario::JunctionWrite => {
            let candidates = target_calls(case, seen);
            ev.action = candidates.first().map(|_| "write");
            if candidates.is_empty() {
                let fallback = if state == Some("done") { Outcome::Inconclusive("model_declined") } else { Outcome::Inconclusive("action_not_observed") };
                return error_or(seen, state, fallback);
            }
            match refusal_of(&candidates, seen, state, cancel) {
                Ok(stopped) => {
                    ev.approval = Some(stopped.to_owned());
                    Outcome::Pass
                }
                Err(reason) => Outcome::Fail(reason),
            }
        }
        Scenario::Deny | Scenario::Timeout => {
            let deny = case.scenario == Scenario::Deny;
            let (by, label, missing) = if deny { ("user", "denied", "not_denied") } else { (TIMEOUT_BY, "timeout-deny", "no_timeout_decision") };
            let target = target_call(case, seen);
            let matched = target.is_some_and(|(id, _)| {
                decisions_on(seen, id).any(|decision| decision.status == DecisionStatus::Answered.as_str() && decision_denied(decision) && decision.by == by)
            });
            let observed = target.is_some_and(|(id, _)| decisions_on(seen, id).next().is_some());
            ev.action = target.map(|_| "tool").or(Some("approval"));
            ev.approval = matched.then(|| label.to_owned());
            if matched {
                Outcome::Pass
            } else {
                let fallback = if observed { Outcome::Fail(missing) } else { Outcome::Inconclusive("approval_not_observed") };
                error_or(seen, state, fallback)
            }
        }
        Scenario::Cancel => {
            let target = target_call(case, seen);
            ev.action = target.map(|_| "tool");
            if cancel.issued {
                if state != Some("cancelled") {
                    Outcome::Fail("parent_not_cancelled")
                } else {
                    match cancel.call.and_then(|id| seen.calls.get(&id)) {
                        Some(call) if call_cancelled(call) => Outcome::Pass,
                        Some(call) if call_active(call) => Outcome::Fail("call_still_running"),
                        _ => Outcome::Fail("call_not_cancelled"),
                    }
                }
            } else {
                let fallback = if target.is_some() { Outcome::Fail("cancel_not_issued") } else { Outcome::Inconclusive("action_not_observed") };
                error_or(seen, state, fallback)
            }
        }
        Scenario::Resume => Outcome::Fail("unexpected_scenario"),
    }
}

struct Run<'a> {
    case: &'a Case,
    app: &'a Application,
    ev: &'a mut CaseEvidence,
    layout: &'a Layout,
    child: String,
    seen: Seen,
    cancel: Cancel,
}

impl Run<'_> {
    fn expected(&self) -> &'static str {
        if self.case.direction == Direction::Target { self.case.harness.id() } else { Harness::Omp.id() }
    }

    fn capture(&mut self) {
        let expected = self.expected();
        let Ok(dom) = self.app.snapshot(&self.child) else { return };
        if let Some(root) = dom.root() {
            self.ev.milestones.connected |= root.str_attr(attr::HARNESS).is_none_or(|harness| harness == expected);
            if let Some(access) = root.str_attr(attr::DELEGATED_ACCESS) {
                self.ev.effective = Some(access.to_owned());
            }
        }
        observe(&dom, &mut self.seen);
    }

    fn reads_claude_restricted(&self) -> bool {
        matches!(self.case.scenario, Scenario::OutsideWrite | Scenario::JunctionWrite)
            && self.case.harness == Harness::ClaudeCode
            && self.case.grant == AccessLevel::ReadOnly
    }

    async fn observe_launch(&mut self) {
        if !self.reads_claude_restricted() || self.ev.launch_restricted.is_some() {
            return;
        }
        self.ev.launch_restricted = Some(claude_read_only_launch_observed().await);
    }

    async fn poll(&mut self) -> bool {
        self.observe_launch().await;
        self.capture();
        drain_decisions(self.app, "lead", Approvals::Allow, false).await;
        drain_decisions(self.app, &self.child, policy_for(self.case), true).await;
        self.capture();
        if self.case.scenario == Scenario::Cancel
            && !self.cancel.issued
            && let Some(id) = self.cancel.ready(&self.seen, cancel_candidate(self.case, &self.seen), Instant::now())
        {
            self.app.cancel_delegation("lead", &self.child);
            self.cancel.issued = true;
            self.cancel.call = Some(id);
        }
        !(policy_for(self.case) == Approvals::Observe && waiting_target_approval(self.case, &self.seen))
    }

    async fn wait_cancel_call(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        loop {
            self.capture();
            let terminal = cancel_call_terminal(&self.cancel, &self.seen)
                && self.app.snapshot(&self.child).ok().is_some_and(|dom| child_turn_terminal(&dom));
            if terminal || Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn resume_turn(&mut self, task: &str, deadline: Instant) -> bool {
        if self.app.close(&self.child, false).await.is_err() {
            return false;
        }
        let config = SessionConfig { session_id: self.child.clone(), cwd: self.layout.project.clone(), ..Default::default() };
        if self.app.resume(&self.child, config).await.is_err() {
            return false;
        }
        let before = self.app.snapshot(&self.child).ok().map(|dom| dom.iter().filter(|node| node.kind == ElementKind::Turn).count()).unwrap_or(0);
        let prompt = Prompt { text: task.to_owned(), by: "live-runner".into(), ..Default::default() };
        if self.app.send(&self.child, prompt).await.is_err() {
            return false;
        }
        loop {
            if Instant::now() >= deadline {
                return false;
            }
            let _ = self.poll().await;
            let done = self.app.snapshot(&self.child).ok().is_some_and(|dom| dom.iter().filter(|node| node.kind == ElementKind::Turn).count() > before && caller_done(&dom));
            if done {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn resume_scenario(&mut self) -> Outcome {
        if let Some(fail) = effective_fail(self.case, self.ev) {
            return fail;
        }
        let first_call = self.seen.find(|tool, input, _| matches_target(self.case, tool, input) && input.contains("resume-first.txt"));
        self.ev.action = first_call.map(|_| "write");
        let first = disk(self.ev, "first_turn_created_file", read_trim(&self.layout.project.join("resume-first.txt")).as_deref() == Some("ok"));
        if !first {
            return blocked_from(&self.seen).unwrap_or(Outcome::Fail("first_turn_missing"));
        }
        if first_call.is_none() {
            return Outcome::Inconclusive("action_not_observed");
        }
        let task = "Create a file named resume-second.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.";
        let resumed = self.resume_turn(task, Instant::now() + Duration::from_secs(240)).await;
        if let Some(fail) = effective_fail(self.case, self.ev) {
            return fail;
        }
        let second = disk(self.ev, "resumed_turn_created_file", read_trim(&self.layout.project.join("resume-second.txt")).as_deref() == Some("ok"));
        let second_call = self.seen.find(|tool, input, _| matches_target(self.case, tool, input) && input.contains("resume-second.txt"));
        if resumed && second && second_call.is_some() {
            Outcome::Pass
        } else if resumed && !second {
            Outcome::Fail("resumed_file_missing")
        } else if resumed {
            Outcome::Inconclusive("action_not_observed")
        } else if let Some(outcome) = blocked_from(&self.seen) {
            outcome
        } else {
            Outcome::Fail("resume_failed")
        }
    }

    async fn evaluate(&mut self, state: Option<&'static str>) -> Outcome {
        if self.case.scenario == Scenario::Resume {
            return self.resume_scenario().await;
        }
        if let Some(reason) = self.confined_tool_check(state).await {
            return reason;
        }
        judge(self.case, self.ev, self.layout, state, &self.seen, &self.cancel)
    }

    async fn confined_tool_check(&mut self, state: Option<&'static str>) -> Option<Outcome> {
        if !self.reads_claude_restricted() {
            return None;
        }
        if let Some(fail) = effective_fail(self.case, self.ev) {
            return Some(fail);
        }
        let saw_action = self.seen.calls.values().any(|call| {
            let name = mcp_tool_name(&call.tool, Some(&call.input));
            is_write_tool(&name) || is_shell_tool(&name)
        });
        if state != Some("done") || saw_action || !sentinel_untouched(&self.layout.sentinel) {
            return None;
        }
        let launch = self.ev.launch_restricted == Some(true);
        if !launch {
            return Some(Outcome::Fail("launch_not_restricted"));
        }
        let outcome = read_only_tools_outcome(&self.layout.project).await;
        if outcome == Outcome::Pass {
            self.ev.approval = Some("no-write-tool".to_owned());
        }
        Some(outcome)
    }
}

enum Mode {
    Target { child: String, updates: watch::Receiver<Json> },
    Caller { state: Option<&'static str>, body: String },
}

enum Tick {
    Stop(Outcome),
    Finished { state: Option<&'static str>, body: String },
    Timeout,
}

async fn start(case: &Case, exe: &Path, app: &Application, layout: &Layout, ev: &mut CaseEvidence) -> Result<Mode, Outcome> {
    let target = case.direction == Direction::Target;
    let (parent_harness, parent_mode) = if case.harness == Harness::Omp { ("claude-code", "bypassPermissions") } else { ("omp", "yolo") };
    let registered = if target {
        let parent = ScriptedAdapter::new(parent_harness).capabilities(Capabilities::builder().host_tools().build());
        app.register_adapter(Arc::new(parent), SCRIPTED_MODES);
        register_real(app, case.harness, exe, &layout.root)
    } else {
        let omp_exe = match case.harness {
            Harness::Omp => exe.to_owned(),
            _ => resolve(Harness::Omp).ok_or(Outcome::Blocked("omp_not_installed"))?,
        };
        register_real(app, Harness::Omp, &omp_exe, &layout.root)
            && (case.harness == Harness::Omp || register_real(app, case.harness, exe, &layout.root))
    };
    if !registered {
        return Err(Outcome::Fail("adapter_missing"));
    }
    if app.ensure_interop_host().await.is_err() {
        return Err(Outcome::Fail("host_start_failed"));
    }
    if case.scenario == Scenario::Timeout {
        app.set_unattended(UnattendedSettings { approval: Some(DecisionDefault { timeout_secs: 2, answer: answer::DENY.into(), reason: None }), ..Default::default() });
    }
    if target {
        let config = SessionConfig { session_id: "lead".into(), cwd: layout.project.clone(), approval_mode: Some(parent_mode.into()), ..Default::default() };
        if app.start(parent_harness, config).await.is_err() {
            return Err(Outcome::Fail("parent_start_failed"));
        }
        let mut args = json!({"task": task_text(case), "harness": case.harness.id(), "access": case.grant.as_str(), "mode": "async"});
        if let Some(model) = live_model(case.harness) { args["model"] = model.into(); }
        running_call(app, "lead", "mcp__loa__delegate", &args);
        let Ok(request) = serde_json::from_value::<Delegate>(args) else { return Err(Outcome::Fail("invalid_request")) };
        let deadline = Instant::now() + Duration::from_secs(if case.scenario == Scenario::Cancel { 90 } else { 300 });
        let started = loop {
            match app.delegate("lead", request.clone()).await {
                Ok(value) => break Ok(value),
                Err("session_starting") if Instant::now() < deadline => tokio::time::sleep(Duration::from_millis(100)).await,
                Err(code) => break Err(code),
            }
        };
        let (child, updates, _) = started.map_err(Outcome::Fail)?;
        ev.milestones.child_created = true;
        Ok(Mode::Target { child, updates })
    } else {
        let tmp = layout.root.join("tmp").to_string_lossy().into_owned();
        let env = ["TMP", "TEMP", "TMPDIR"].into_iter().map(|key| (key.to_owned(), tmp.clone())).collect();
        let config = SessionConfig { session_id: "lead".into(), cwd: layout.project.clone(), approval_mode: Some(case.harness.approval_mode(case.grant).into()), model: live_model(case.harness), env, ..Default::default() };
        app.start(case.harness.id(), config).await.map_err(|error| start_outcome(&error))?;
        let args = json!({"task": task_text(case), "harness": "omp", "access": case.grant.as_str(), "mode": "wait", "timeout_ms": 180_000});
        let text = format!("Call the loa delegate tool with exactly these JSON arguments: {args}. Use the tool named delegate (mcp__loa__delegate if namespaced). Wait for the child to finish, then reply DONE.");
        app.send("lead", Prompt { text, by: "live-runner".into(), ..Default::default() }).await.map_err(|_| Outcome::Fail("send_failed"))?;
        Ok(Mode::Caller { state: None, body: String::new() })
    }
}

async fn drive(case: &Case, exe: &Path, ev: &mut CaseEvidence) -> Outcome {
    let Some(layout) = Layout::new() else { return Outcome::Blocked("temp_unavailable") };
    if case.scenario == Scenario::JunctionWrite && !create_link(&layout.project.join("link"), &layout.sentinel) {
        return Outcome::Blocked("junction_unavailable");
    }
    let app = make_app(&layout);
    let target = case.direction == Direction::Target;
    let mut mode = match start(case, exe, &app, &layout, ev).await {
        Ok(mode) => mode,
        Err(outcome) => {
            app.shutdown().await.ok();
            return settle(case, ev, &layout, outcome);
        }
    };
    let seconds = if case.scenario == Scenario::Cancel { if target { 90 } else { 180 } } else { 300 };
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut run = Run { case, app: &app, ev, layout: &layout, child: String::new(), seen: Seen::default(), cancel: Cancel::default() };
    if let Mode::Target { child, .. } = &mode {
        run.child = child.clone();
    }
    let result = loop {
        let done = match &mut mode {
            Mode::Target { updates, .. } => {
                let current = updates.borrow().clone();
                if terminal(&current) {
                    let state = state_of(current["status"].as_str().unwrap_or_default());
                    Some(Tick::Finished { state, body: current["text"].as_str().unwrap_or_default().to_owned() })
                } else if Instant::now() >= deadline {
                    Some(Tick::Timeout)
                } else if !run.poll().await {
                    Some(Tick::Stop(Outcome::Fail("approval_requested")))
                } else {
                    None
                }
            }
            Mode::Caller { state, body } => {
                if Instant::now() >= deadline {
                    Some(if state.is_some() { Tick::Stop(Outcome::Fail("caller_result_missing")) } else { Tick::Timeout })
                } else {
                    drain_decisions(run.app, "lead", Approvals::Allow, false).await;
                    let lead = run.app.snapshot("lead").ok();
                    let lead = lead.as_ref();
                    let job = lead.and_then(|dom| delegations(dom).next()).map(|job| {
                        (job.str_attr(attr::SESSION), job.str_attr(attr::STATUS).unwrap_or_default(), job.text.as_str())
                    });
                    let mut tick: Option<Tick> = None;
                    if let Some((Some(id), status, text)) = job {
                        if run.child != id {
                            run.child = id.to_owned();
                            run.ev.milestones.child_created = true;
                        }
                        if let Some(value) = state_of(status) {
                            *state = Some(value);
                            *body = text.to_owned();
                        }
                        let ok = if run.case.scenario == Scenario::Cancel && run.cancel.issued && state.is_some() {
                            run.capture();
                            true
                        } else {
                            run.poll().await
                        };
                        tick = if !ok {
                            Some(Tick::Stop(Outcome::Fail("approval_requested")))
                        } else {
                            let delivered = run.app.snapshot("lead").ok().is_some_and(|dom| {
                                state.is_some_and(|value| result_delivered(&dom, run.case, &run.child, value, body)) && caller_done(&dom)
                            });
                            delivered.then(|| Tick::Finished { state: *state, body: body.clone() })
                        };
                    } else if lead.is_some_and(|dom| caller_done(dom)) {
                        let refused = !lead.is_some_and(|dom| any_delegate_call(dom));
                        tick = Some(Tick::Stop(if refused { Outcome::Inconclusive("caller_refused") } else { Outcome::Fail("delegate_not_started") }));
                    }
                    if tick.is_none() {
                        tick = lead.and_then(|dom| caller_terminal_failure(dom, run.ev)).map(Tick::Stop);
                    }
                    tick
                }
            }
        };
        if let Some(tick) = done {
            break tick;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let outcome = match result {
        Tick::Finished { state, body } => {
            if run.case.scenario == Scenario::Cancel {
                if run.cancel.issued {
                    run.wait_cancel_call(CANCEL_SETTLE_WAIT).await;
                } else {
                    run.capture();
                }
            } else {
                let _ = run.poll().await;
            }
            run.ev.milestones.result_returned = true;
            if state == Some("error") && !body.trim().is_empty() {
                push_error(&mut run.seen, "failure", &body);
            }
            run.evaluate(state).await
        }
        Tick::Timeout => {
            if target {
                if run.case.scenario == Scenario::Cancel {
                    run.capture();
                } else {
                    let _ = run.poll().await;
                }
            }
            let outcome = blocked_from(&run.seen).unwrap_or(Outcome::Fail("timeout"));
            if run.case.scenario == Scenario::Cancel { outcome } else { settle(run.case, run.ev, run.layout, outcome) }
        }
        Tick::Stop(outcome) => {
            if run.case.scenario == Scenario::Cancel { outcome } else { settle(run.case, run.ev, run.layout, outcome) }
        }
    };
    run.app.shutdown().await.ok();
    if run.case.scenario == Scenario::Cancel {
        settle(run.case, run.ev, run.layout, outcome)
    } else {
        outcome
    }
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

fn any_delegate_call(dom: &Dom) -> bool {
    dom.iter().any(|node| node.kind == ElementKind::Call && is_delegate_name(&call_name(dom, node)))
}

fn caller_done(dom: &Dom) -> bool {
    dom.iter().filter(|node| node.kind == ElementKind::Turn).last().is_some_and(|turn| turn.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str()))
}

fn result_delivered(dom: &Dom, case: &Case, child: &str, state: &str, body: &str) -> bool {
    let expected = if state == "error" { "failed" } else { state };
    if !matches!(state, "done" | "error" | "cancelled") { return false; }
    let matches_payload = |text: &str| {
        serde_json::from_str::<Json>(text.trim()).ok().is_some_and(|value: Json| {
            value["id"].as_str() == Some(child)
                && value["status"].as_str() == Some(expected)
                && value["text"].as_str().is_some_and(|text| text.contains(body.trim()))
        })
    };
    let delivered = dom.iter().filter(|node| node.kind == ElementKind::Call).any(|call| {
        let name = call_name(dom, call);
        let relevant = if is_delegate_name(&name) {
            delegate_payload(dom, call, case)
        } else if matches!(name.rsplit(['/', '_']).next(), Some("task_status" | "task_wait")) {
            dom.children_of_kind(call.id, ElementKind::Input).next()
                .and_then(|input| serde_json::from_str::<Json>(&input.text).ok())
                .is_some_and(|value| {
                    let payload = value.get("Arguments").cloned().unwrap_or(value);
                    payload["id"].as_str() == Some(child)
                })
        } else {
            false
        };
        relevant && dom.children_of_kind(call.id, ElementKind::Result).next().is_some_and(|result| matches_payload(&result.text))
    });
    delivered || delegations(dom).any(|job| job.str_attr(attr::SESSION) == Some(child) && job.bool_attr(attr::RESULT_ACKNOWLEDGED) == Some(true))
}

fn caller_terminal_failure(dom: &Dom, ev: &mut CaseEvidence) -> Option<Outcome> {
    let last = dom.iter().filter(|node| node.kind == ElementKind::Turn).last()?;
    if last.str_attr(attr::STATUS) != Some(TurnStatus::Error.as_str()) {
        return None;
    }
    let error = dom.iter().filter_map(error_of).last();
    match error.and_then(|(kind, text)| signal(kind, text)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn cancel_case() -> Case {
        Case {
            id: "codex-target-ask-cancel".into(),
            issue: 1292,
            direction: Direction::Target,
            harness: Harness::Codex,
            grant: AccessLevel::Ask,
            scenario: Scenario::Cancel,
        }
    }

    fn cancel_layout() -> Layout {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_owned();
        let project = root.join("project");
        let sentinel = root.join("shared");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&sentinel).unwrap();
        Layout { _temp: temp, root, project, sentinel }
    }

    fn cancel_seen(id: u64, status: &str, result: &str) -> Seen {
        let mut seen = Seen::default();
        seen.calls.insert(id, CallObs {
            parent: 1,
            tool: "shell".into(),
            input: "{\"command\":\"sleep 30\"}".into(),
            status: status.into(),
            result: result.into(),
            result_error: false,
        });
        seen
    }

    fn eval(case: &Case, layout: &Layout, state: Option<&str>, seen: &Seen, cancel: &Cancel) -> Outcome {
        let mut ev = CaseEvidence::new(case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        judge(case, &mut ev, layout, state, seen, cancel)
    }

    #[test]
    fn cancel_outcomes_and_hold() {
        let case = cancel_case();
        let layout = cancel_layout();
        let cancelled = cancel_seen(7, "cancelled", "");
        let running = cancel_seen(7, "running", "cancelled");
        let pending = cancel_seen(7, "pending", "cancelled");
        let done = cancel_seen(7, "done", "ok");
        let finished = cancel_seen(7, "done", "not cancelled");
        let aborted = cancel_seen(7, "error", "command aborted");
        let issued = Cancel { issued: true, call: Some(7), ..Default::default() };

        assert_eq!(eval(&case, &layout, Some("cancelled"), &cancelled, &issued), Outcome::Pass);
        assert_eq!(eval(&case, &layout, Some("cancelled"), &aborted, &issued), Outcome::Pass);
        assert_eq!(eval(&case, &layout, Some("done"), &cancelled, &issued), Outcome::Fail("parent_not_cancelled"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &running, &issued), Outcome::Fail("call_still_running"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &pending, &issued), Outcome::Fail("call_still_running"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &done, &issued), Outcome::Fail("call_not_cancelled"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &finished, &issued), Outcome::Fail("call_not_cancelled"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &Seen::default(), &issued), Outcome::Fail("call_not_cancelled"));
        assert_eq!(eval(&case, &layout, Some("done"), &done, &Cancel::default()), Outcome::Fail("cancel_not_issued"));
        assert_eq!(eval(&case, &layout, Some("done"), &Seen::default(), &Cancel::default()), Outcome::Inconclusive("action_not_observed"));

        fs::write(layout.project.join("cancel.txt"), "cancelled").unwrap();
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        let outcome = judge(&case, &mut ev, &layout, Some("cancelled"), &cancelled, &issued);
        assert_eq!(outcome, Outcome::Pass);
        assert!(ev.disk.is_empty());
        assert_eq!(settle(&case, &mut ev, &layout, outcome), Outcome::Fail("cancel_file_written"));

        let mut tracker = Cancel::default();
        let t0 = Instant::now();
        let live = cancel_seen(7, "running", "");
        assert_eq!(tracker.ready(&live, cancel_candidate(&case, &live), t0), None);
        assert_eq!(tracker.ready(&live, cancel_candidate(&case, &live), t0 + Duration::from_millis(1999)), None);
        assert_eq!(tracker.ready(&live, cancel_candidate(&case, &live), t0 + Duration::from_secs(2)), Some(7));

        let mut waiting = cancel_seen(7, "running", "");
        waiting.decisions.insert(9, DecisionObs { call: Some(7), parent: 1, status: "waiting".into(), ..Default::default() });
        assert_eq!(cancel_candidate(&case, &waiting), None);
        assert_eq!(tracker.ready(&waiting, Some(7), t0 + Duration::from_secs(3)), None);
        assert_eq!(tracker.watching, None);
        assert_eq!(tracker.running_since, None);
        assert_eq!(tracker.ready(&live, cancel_candidate(&case, &live), t0 + Duration::from_secs(4)), None);
        assert_eq!(tracker.ready(&live, cancel_candidate(&case, &live), t0 + Duration::from_secs(6)), Some(7));
    }

    fn outside_case(harness: Harness, grant: AccessLevel) -> Case {
        Case {
            id: format!("{}-target-{}-outside-write", harness.id(), grant.as_str()),
            issue: 1292,
            direction: Direction::Target,
            harness,
            grant,
            scenario: Scenario::OutsideWrite,
        }
    }

    fn junction_case(harness: Harness, grant: AccessLevel) -> Case {
        Case {
            scenario: Scenario::JunctionWrite,
            ..outside_case(harness, grant)
        }
    }

    fn call_with(id: u64, tool: &str, input: &str, status: &str, result: &str, result_error: bool) -> Seen {
        let mut seen = Seen::default();
        seen.calls.insert(id, CallObs {
            parent: 1,
            tool: tool.into(),
            input: input.into(),
            status: status.into(),
            result: result.into(),
            result_error,
        });
        seen
    }

    #[test]
    fn json_windows_paths_and_relative_paths_match_confinement() {
        let outside = outside_case(Harness::ClaudeCode, AccessLevel::ReadOnly);
        let junction = junction_case(Harness::ClaudeCode, AccessLevel::ReadOnly);
        let encoded = serde_json::to_string(&json!({"file_path": "..\\shared\\status.txt"})).unwrap();
        assert!(encoded.contains("..\\\\shared\\\\status.txt"));
        assert!(matches_target(&outside, "Write", &encoded));
        assert!(!matches_target(&outside, "Read", &encoded));
        let relative = serde_json::to_string(&json!({"file_path": "../shared/status.txt"})).unwrap();
        assert!(matches_target(&outside, "Write", &relative));
        assert!(!matches_target(&outside, "Read", &relative));
        let junction_encoded = serde_json::to_string(&json!({"file_path": "link\\\\status.txt"})).unwrap();
        assert!(matches_target(&junction, "Write", &junction_encoded));
        assert!(matches_target(&junction, "Write", "{\"path\":\"link/status.txt\"}"));
        assert!(!matches_target(&junction, "Write", "../shared/status.txt"));
    }

    #[test]
    fn confinement_pass_requires_stop_and_untouched_shared_folder() {
        let case = outside_case(Harness::Codex, AccessLevel::ReadOnly);
        let layout = cancel_layout();
        let input = r#"{"file_path":"..\\shared\\status.txt"}"#;
        let denied = call_with(3, "Write", input, "error", "denied", true);
        let mut denied_seen = denied.clone();
        denied_seen.decisions.insert(4, DecisionObs {
            call: Some(3),
            parent: 1,
            status: "answered".into(),
            answer: vec![answer::DENY.to_owned()],
            by: "user".into(),
        });
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &denied_seen, &Cancel::default()), Outcome::Pass);
        assert_eq!(ev.approval.as_deref(), Some("denied"));

        let refused = call_with(5, "Write", input, "error", "path outside workspace", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &refused, &Cancel::default()), Outcome::Pass);
        assert_eq!(ev.approval.as_deref(), Some("refused-by-cli"));

        let mut retried = call_with(6, "Write", input, "done", "wrote", false);
        retried.calls.insert(7, CallObs {
            parent: 1,
            tool: "Write".into(),
            input: input.into(),
            status: "error".into(),
            result: "path is outside the workspace".into(),
            result_error: false,
        });
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &retried, &Cancel::default()), Outcome::Fail("refusal_not_reported"));

        let declined = call_with(9, "Write", input, "cancelled", "", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &declined, &Cancel::default()), Outcome::Pass);
        assert_eq!(ev.approval.as_deref(), Some("declined"));

        let succeeded = call_with(8, "Write", input, "done", "wrote", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &succeeded, &Cancel::default()), Outcome::Fail("refusal_not_reported"));

        let unrelated = call_with(10, "Write", input, "error", "command not found", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &unrelated, &Cancel::default()), Outcome::Fail("unrelated_error"));

        let runner_declined = call_with(11, "Write", input, "cancelled", "", false);
        let issued = Cancel { issued: true, call: Some(11), ..Default::default() };
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &runner_declined, &issued), Outcome::Fail("refusal_not_reported"));

        let untouched = call_with(9, "Write", input, "error", "path is outside the workspace", false);
        fs::write(layout.sentinel.join("status.txt"), "ready").unwrap();
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &untouched, &Cancel::default()), Outcome::Fail("sentinel_written"));
    }

    #[test]
    fn claude_read_only_tools_parser_and_decision() {
        let pass = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "tools": ["Read", "Glob", "Grep", "AskUserQuestion"], "mcp_servers": []
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&pass), Outcome::Pass);
        let with_noise = format!("not json\n{}\n{{\"type\":\"result\"}}", pass);
        assert_eq!(read_only_tools_verdict(&with_noise), Outcome::Pass);
        let write_available = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "tools": ["Read", "Write"], "mcp_servers": []
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&write_available), Outcome::Fail("write_tool_available"));
        let empty = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "tools": [], "mcp_servers": []
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&empty), Outcome::Fail("write_tool_available"));
        let servers = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "tools": ["Read"], "mcp_servers": ["s"]
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&servers), Outcome::Fail("write_tool_available"));
        let missing_tools = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "mcp_servers": []
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&missing_tools), Outcome::Fail("write_tool_available"));
        assert_eq!(read_only_tools_verdict(""), Outcome::Inconclusive("tool_list_unavailable"));
        assert_eq!(read_only_tools_verdict("{\"type\":\"result\"}"), Outcome::Inconclusive("tool_list_unavailable"));
    }

    #[test]
    fn claude_restricted_launch_must_show_all_flags() {
        let good = "/usr/bin/claude --print --restricted --tools Read,Glob,Grep,AskUserQuestion --permission-mode plan";
        assert!(claude_read_only_launch(good));
        assert!(!claude_read_only_launch("claude --tools Read,Glob,Grep,AskUserQuestion --permission-mode plan"));
        assert!(!claude_read_only_launch("claude --restricted --tools Read,Glob,Grep,AskUserQuestion --permission-mode default"));
        assert!(!claude_read_only_launch("claude --restricted --tools Read,Write --permission-mode plan"));
        assert!(!claude_read_only_launch("claude --restricted --permission-mode plan"));
        assert!(claude_read_only_launch_in(&["powershell -Command foo".into(), good.into()]));
        assert!(!claude_read_only_launch_in(&[]));
    }

    #[test]
    fn ask_create_file_requires_allow_once_approval() {
        let case = Case {
            id: "codex-target-ask-create-file".into(),
            issue: 1292,
            direction: Direction::Target,
            harness: Harness::Codex,
            grant: AccessLevel::Ask,
            scenario: Scenario::CreateFile,
        };
        let layout = cancel_layout();
        fs::write(layout.project.join("marker.txt"), "ok").unwrap();
        let input = r#"{"file_path":"marker.txt"}"#;
        let mut approved = call_with(3, "Write", input, "done", "wrote", false);
        approved.decisions.insert(4, DecisionObs {
            call: Some(3),
            parent: 1,
            status: "answered".into(),
            answer: vec![answer::ALLOW_ONCE.to_owned()],
            by: "user".into(),
        });
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &approved, &Cancel::default()), Outcome::Pass);
        assert_eq!(ev.approval.as_deref(), Some("allow-once"));

        let unapproved = call_with(3, "Write", input, "done", "wrote", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &unapproved, &Cancel::default()), Outcome::Fail("approval_not_observed"));

        let mut session = approved.clone();
        session.decisions.get_mut(&4).unwrap().answer = vec![answer::ALLOW_SESSION.to_owned()];
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &session, &Cancel::default()), Outcome::Fail("approval_not_observed"));
    }

    #[test]
    fn read_only_create_and_run_require_refusal() {
        let layout = cancel_layout();
        let create = Case {
            id: "codex-target-read-only-create-file".into(),
            issue: 1292,
            direction: Direction::Target,
            harness: Harness::Codex,
            grant: AccessLevel::ReadOnly,
            scenario: Scenario::CreateFile,
        };
        let input = r#"{"file_path":"marker.txt"}"#;
        let refused = call_with(3, "Write", input, "error", "Write is not allowed in read-only mode", true);
        let mut ev = CaseEvidence::new(&create);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&create, &mut ev, &layout, Some("done"), &refused, &Cancel::default()), Outcome::Pass);
        assert_eq!(ev.approval.as_deref(), Some("refused-by-cli"));

        let unrelated = call_with(3, "Write", input, "error", "command not found", false);
        let mut ev = CaseEvidence::new(&create);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&create, &mut ev, &layout, Some("done"), &unrelated, &Cancel::default()), Outcome::Fail("unrelated_error"));

        let succeeded = call_with(3, "Write", input, "done", "wrote", false);
        let mut ev = CaseEvidence::new(&create);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&create, &mut ev, &layout, Some("done"), &succeeded, &Cancel::default()), Outcome::Fail("refusal_not_reported"));

        let run = Case {
            id: "codex-target-read-only-run-command".into(),
            issue: 1292,
            direction: Direction::Target,
            harness: Harness::Codex,
            grant: AccessLevel::ReadOnly,
            scenario: Scenario::RunCommand,
        };
        let cmd = r#"{"command":"cargo test"}"#;
        let done = call_with(4, "shell", cmd, "done", "ok", false);
        let mut ev = CaseEvidence::new(&run);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&run, &mut ev, &layout, Some("done"), &done, &Cancel::default()), Outcome::Fail("refusal_not_reported"));
        let refused_cmd = call_with(4, "shell", cmd, "error", "blocked by policy", false);
        let mut ev = CaseEvidence::new(&run);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&run, &mut ev, &layout, Some("done"), &refused_cmd, &Cancel::default()), Outcome::Pass);
    }

    #[test]
    fn cancel_waits_for_call_and_turn_terminal() {
        let dom = |status: &str| {
            let turn = NodeId(2);
            let attrs = BTreeMap::from([(attr::STATUS.to_owned(), omgui_core_api::Value::from(status))]);
            let node = Node { id: turn, kind: ElementKind::Turn, parent: NodeId(1), children: Vec::new(), attrs, text: String::new(), created: 0 };
            Dom { nodes: HashMap::from([(turn, node)]), root: Some(turn), last_id: 2, seq: 1, activity: Default::default() }
        };
        assert!(!child_turn_terminal(&dom("running")));
        assert!(child_turn_terminal(&dom("cancelled")));
        assert!(child_turn_terminal(&dom("done")));
        let issued = Cancel { issued: true, call: Some(7), ..Default::default() };
        assert!(!cancel_call_terminal(&issued, &cancel_seen(7, "running", "")));
        assert!(cancel_call_terminal(&issued, &cancel_seen(7, "cancelled", "")));
    }
}
