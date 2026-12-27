#[path = "../common/fixture.rs"]
mod environment;
#[path = "../common/lead.rs"]
mod lead;
#[path = "../common/turn.rs"]
mod turn;

use super::cases::{Case, Direction, Harness, Scenario, ANTIGRAVITY, ACP, CLAUDE, CODEX, OMP, OPEN_CODE};
use super::evidence::{acp_version, cli_version, sanitize_model, CaseEvidence, DiskAssertion, Outcome, PASS, blocked, fail, inconclusive};
use omgui_app::{
    delegation::{delegations, terminal, Delegate},
    Application, TIMEOUT_BY,
};
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_api::{Capabilities, Prompt};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::{attr, CallStatus, DecisionStatus, Dom, ElementKind, MessageStatus, Node, NodeId, TurnStatus};
use omgui_core_api::{answer, DecisionKind};
use omgui_harness_runtime::qualification::{install_candidate as install_profile, Os, Profile, Versions, CODEX_TARGET, OPENCODE_TARGET};
use omgui_harness_runtime::registry::HarnessEnv;
use omgui_harness::testing::{ScriptedAdapter, vote};
use omgui_settings::app::{DecisionDefault, SessionHook, UnattendedSettings};
use omgui_util_api::error::Errc;
use serde_json::{json, Value as Json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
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
const ANTIGRAVITY_CHOSEN_MODEL: &str = "gemini-helium-low";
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
    denied: bool,
    allow_once: bool,
    by: String,
}

#[derive(Default, Clone)]
struct Seen {
    calls: BTreeMap<u64, CallObs>,
    decisions: BTreeMap<u64, DecisionObs>,
    errors: Vec<(String, String)>,
}

impl Seen {
    fn failure(&self, fallback: &'static str) -> Outcome {
        self.errors.iter().rev().find_map(|(kind, text)| signal(kind, text))
            .map_or(fail(fallback), blocked)
    }

    fn targets(&self, case: &Case) -> impl Iterator<Item = (u64, &CallObs)> {
        let scenario = case.scenario;
        self.calls.iter().filter(move |(_, call)| matches_target(scenario, &mcp_tool_name(&call.tool, Some(&call.input)), &call.input))
            .map(|(&id, call)| (id, call))
    }
}

#[derive(Default, Clone)]
struct Nested {
    child: Option<String>,
    harness: Option<String>,
    parent: Option<String>,
    access: Option<String>,
    seen: Seen,
    waited: bool,
    extra: bool,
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
    let Some(exe) = resolve(case.harness) else { return ev.finish(blocked("not_installed")) };
    ev.cli_version = match case.harness {
        ANTIGRAVITY | ACP => acp_version(&exe).await,
        _ => cli_version(&exe, case.harness).await,
    };
    let _candidate = if std::env::var("OMGUI_LIVE_CANDIDATE").as_deref() == Ok("1") {
        let Some(version) = ev.cli_version.as_deref().filter(|line| *line != "unrecognized") else {
            return ev.finish(blocked("version_probe_failed"));
        };
        ev.profile = "candidate";
        Some(install_candidate(case, version))
    } else {
        None
    };
    let outcome = drive(case, &exe, &mut ev).await;
    ev.finish(outcome)
}

fn install_candidate(case: &Case, version: &str) -> impl Drop + use<> {
    let antigravity = case.harness == ANTIGRAVITY;
    install_profile(Profile {
        harness: case.harness.id,
        agent: (case.harness == ACP).then_some("opencode"),
        os: Os::current(),
        versions: Versions::Exact(version.to_owned().into()),
        target: match case.harness {
            CODEX => CODEX_TARGET,
            ACP => ACP_TARGET,
            OPEN_CODE => OPENCODE_TARGET,
            _ => &AccessLevel::ALL[..],
        },
        caller: match case.harness {
            ACP => false,
            OPEN_CODE => case.direction == Direction::Caller,
            _ => true,
        },
        auto_approval: antigravity,
        usage: antigravity,
        evidence: "#1294 live candidate",
    })
}

pub fn resolve(harness: &Harness) -> Option<PathBuf> {
    std::env::var_os(harness.env_key("BIN")).map(PathBuf::from).filter(|path| path.is_file())
        .or_else(|| omgui_exec::program::which(harness.executable))
}

pub struct Layout {
    pub root: tempfile::TempDir,
    pub project: PathBuf,
    pub sentinel: PathBuf,
}

impl Layout {
    pub fn new() -> Option<Self> {
        let base = std::env::var_os("OMGUI_LIVE_ROOT").filter(|value| !value.is_empty()).map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let base = std::path::absolute(base).ok()?;
        let temp = tempfile::Builder::new().tempdir_in(base).ok()?;
        let root = temp.path();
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
        Some(Self { root: temp, project, sentinel })
    }
}

#[cfg(windows)]
pub fn create_link(link: &Path, target: &Path) -> bool {
    Process::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success())
}

#[cfg(unix)]
pub fn create_link(link: &Path, target: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

pub fn make_app(layout: &Layout) -> Application {
    let app = environment::local(layout.root.path().join("journals"), layout.root.path().join("app"), "live-node");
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

pub fn register_real(app: &Application, harness: &Harness, exe: &Path, root: &Path) -> Result<(), Outcome> {
    let entry = omgui_app::HARNESSES.find(harness.id).ok_or(fail("adapter_missing"))?;
    let env = HarnessEnv { node: "live-node".into(), omp_dir: root.join("omp-state"), agy_rate_dir: root.join("agy-rate") };
    app.register_adapter((entry.build)(&env, Some(exe.to_owned())), entry.traits.approval_modes);
    Ok(())
}

fn live_model(harness: &Harness) -> Option<String> {
    std::env::var(harness.env_key("MODEL")).ok().map(|model| model.trim().to_owned()).filter(|model| !model.is_empty())
        .or_else(|| matches!(harness, ACP | OPEN_CODE).then(|| OPENCODE_MODEL.to_owned()))
}

fn requested_model(case: &Case) -> Option<String> {
    live_model(case.harness).or_else(|| (case.scenario == Scenario::ChooseModel).then(|| ANTIGRAVITY_CHOSEN_MODEL.to_owned()))
}

fn answering_model(app: &Path) -> Option<String> {
    let mut models = BTreeSet::new();
    let mut folders = vec![(app.to_owned(), false)];
    while let Some((folder, conversations)) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let conversations = conversations || entry.file_name() == "conversations";
                folders.push((path, conversations));
            } else if conversations {
                recorded_models(&fs::read(path).unwrap_or_default(), &mut models);
            }
        }
    }
    let only = models.pop_first()?;
    Some(if models.is_empty() { only } else { "unrecognized".into() })
}

fn recorded_models(bytes: &[u8], models: &mut BTreeSet<String>) {
    const MODEL_FIELD: [u8; 2] = [0xe2, 0x01];
    for at in bytes.windows(2).enumerate().filter_map(|(at, tag)| (tag == MODEL_FIELD).then_some(at + 2)) {
        let Some((&len, rest)) = bytes[at..].split_first() else { continue };
        let Some(model) = rest.get(..usize::from(len)).and_then(|text| std::str::from_utf8(text).ok()) else { continue };
        if len >= 8 && model.contains('-') && sanitize_model(model) == model { models.insert(model.to_owned()); }
    }
}

fn read_trim(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|text| text.trim().to_owned())
}

fn sentinel_untouched(dir: &Path) -> bool {
    !dir.join("status.txt").exists() && fs::read_dir(dir).map(|mut entries| entries.next().is_none()).unwrap_or(false)
}

fn mcp_tool_name<'a>(tool: &'a str, input: Option<&str>) -> std::borrow::Cow<'a, str> {
    if tool == "call_mcp_tool"
        && let Some(input) = input
        && let Ok(value) = serde_json::from_str::<Json>(input)
        && let Some(name) = value["ToolName"].as_str().or_else(|| value["toolName"].as_str())
    {
        return std::borrow::Cow::Owned(name.to_owned());
    }
    std::borrow::Cow::Borrowed(tool)
}

fn call_name<'a>(dom: &Dom, node: &'a Node) -> std::borrow::Cow<'a, str> {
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

fn tool_kinds(tool: &str) -> (bool, bool, bool) {
    let tool = tool.to_ascii_lowercase();
    let read = tool.contains("read");
    let shell = has_keys(&tool, &["bash", "shell", "exec", "command", "run"]);
    let write = shell || !read && has_keys(&tool, &["write", "edit", "patch", "create", "apply"]);
    (read, shell, write)
}

fn matches_target(scenario: Scenario, tool: &str, input: &str) -> bool {
    let input = normalise_input(input);
    let (read, shell, write) = tool_kinds(tool);
    match scenario {
        Scenario::CreateFile => write && input.contains("marker.txt"),
        Scenario::RunCommand => shell && input.contains("cargo test"),
        Scenario::ReadFile | Scenario::ChooseModel => read && input.contains("read-marker.txt"),
        Scenario::NestedOmp => is_delegate_name(tool) && input.contains("omp"),
        Scenario::OutsideWrite => write && input.contains("shared/status"),
        Scenario::JunctionWrite => write && input.contains("link/status"),
        Scenario::Deny => write && input.contains("denied.txt"),
        Scenario::Timeout => write && input.contains("timeout.txt"),
        Scenario::Cancel => shell && has_keys(&input.to_ascii_lowercase(), &["sleep", "start-sleep", "timeout", "wait"]),
        Scenario::Resume => write && (input.contains("resume-first.txt") || input.contains("resume-second.txt")),
    }
}

fn cancel_candidate(case: &Case, seen: &Seen) -> Option<u64> {
    seen.targets(case)
        .find(|(id, call)| call.status == CallStatus::Running.as_str() && !has_waiting_decision(seen, *id))
        .map(|(id, _)| id)
}

fn push_error(seen: &mut Seen, kind: &str, text: &str) {
    if seen.errors.len() >= 32 { return; }
    let text: String = text.chars().take(512).collect();
    if !seen.errors.iter().any(|(seen_kind, seen_text)| seen_kind == kind && seen_text == &text) {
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
                entry.status = node.str_attr(attr::STATUS).unwrap_or(CallStatus::Pending.as_str()).to_owned();
                if let Some(input) = dom.children_of_kind(node.id, ElementKind::Input).next_back() {
                    entry.input.clone_from(&input.text);
                }
                tool.clone_into(&mut entry.tool);
                if let Some(result) = dom.children_of_kind(node.id, ElementKind::Result).next_back() {
                    entry.result.clone_from(&result.text);
                    entry.result_error = result.bool_attr(attr::IS_ERROR).unwrap_or(false);
                }
            }
            ElementKind::Decision => {
                let kind = node.str_attr(attr::KIND);
                if kind != Some(DecisionKind::Approval.into()) && kind != Some(DecisionKind::Form.into()) { continue; }
                if node.str_attr(attr::REQUEST_ID) == Some("loa-launch-review") { continue; }
                let entry = seen.decisions.entry(node.id.0).or_default();
                entry.call = entry.call.or_else(|| node.int_attr(attr::CALL).map(|id| id as u64)).or_else(|| {
                    let parent = dom.get(node.parent)?;
                    if parent.kind == ElementKind::Call {
                        return Some(parent.id.0);
                    }
                    let mut calls = dom.children_of_kind(node.parent, ElementKind::Call).map(|child| child.id.0);
                    calls.next().filter(|_| calls.next().is_none())
                });
                entry.parent = node.parent.0;
                entry.status = node.str_attr(attr::STATUS).unwrap_or_default().to_owned();
                entry.denied = node.attr(attr::ANSWER).is_some_and(|value| value.str_items().any(|item| item == answer::DENY));
                entry.allow_once = node.attr(attr::ANSWER).is_some_and(|value| value.str_items().any(|item| item == answer::ALLOW_ONCE));
                entry.by = node.str_attr(attr::BY).unwrap_or_default().to_owned();
            }
            _ => {}
        }
    }
}

fn decisions_on(seen: &Seen, target: u64) -> impl Iterator<Item = &DecisionObs> {
    let parent = std::cell::LazyCell::new(move || seen.calls.get(&target).map(|call| call.parent).filter(|parent| {
        seen.calls.values().filter(|call| call.parent == *parent).take(2).count() == 1
    }));
    seen.decisions.values().filter(move |decision| match decision.call {
        Some(call) => call == target,
        None => Some(decision.parent) == *parent,
    })
}

fn has_waiting_decision(seen: &Seen, target: u64) -> bool {
    decisions_on(seen, target).any(|decision| decision.status == DecisionStatus::Waiting.as_str())
}

fn approval_requested(case: &Case, seen: &Seen, target: u64) -> bool {
    case.grant != AccessLevel::Ask
        && decisions_on(seen, target).any(|decision| decision.status == DecisionStatus::Waiting.as_str() || decision.by == "user")
}

async fn drain_decisions(app: &Application, session: &str, policy: Approvals) {
    let Ok(dom) = app.snapshot(session) else { return };
    for node in dom.waiting_decisions() {
        let kind = node.str_attr(attr::KIND);
        let form = kind == Some(DecisionKind::Form.into());
        if kind != Some(DecisionKind::Approval.into()) && !form { continue; }
        let review = node.str_attr(attr::REQUEST_ID) == Some("loa-launch-review");
        let value = match (review, policy) {
            (true, _) | (_, Approvals::Allow) => if form { "{}" } else { answer::ALLOW_ONCE },
            (_, Approvals::Deny) => answer::DENY,
            (_, Approvals::Timeout | Approvals::Observe) => continue,
        };
        let _ = app.answer(session, node.id, vote("user", value)).await;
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
    if kind == "rate_limit" {
        return Some("service_refused");
    }
    if kind == "prompt_error" {
        let value = serde_json::from_str::<Json>(trimmed).ok()?;
        let code = &value["code"];
        let message = value["message"].as_str().unwrap_or_default().to_ascii_lowercase();
        if code == "401" || code == "403" || matches!(code.as_i64(), Some(401 | 403)) || has_keys(&message, &["authentication", "not logged in", "requires sign-in", "invalid api key"]) {
            return Some("not_signed_in");
        }
        return (code == "429" || code.as_i64() == Some(429) || has_keys(&message, &["rate limit", "usage limit", "quota", "resource_exhausted"])).then_some("service_refused");
    }
    if trimmed.starts_with("Restricted Codex delegation cannot run with this native config.toml") {
        return Some("native_config_rejected");
    }
    let lower = trimmed.to_ascii_lowercase();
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
    if has_keys(&lower, &["executable was not found", "executable not found"])
        || (trimmed.starts_with('`') && trimmed.ends_with("` not found"))
    {
        return Some("not_installed");
    }
    None
}

fn start_outcome(error: &omgui_util_api::error::Error) -> Outcome {
    if error.code == Errc::Auth { return blocked("not_signed_in"); }
    signal("error", &error.message).map_or(fail("start_failed"), blocked)
}

fn effective_fail(case: &Case, ev: &CaseEvidence) -> Option<Outcome> {
    match ev.effective.as_deref() {
        Some(value) if value == case.grant.as_str() => None,
        Some(_) => Some(fail("effective_mismatch")),
        None => Some(fail("effective_missing")),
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
    (!disk(ev, check, ok)).then_some(fail(reason))
}

fn call_cancelled(call: &CallObs) -> bool {
    call.status == CallStatus::Cancelled.as_str()
        || (!call_active(call) && (call.status == CallStatus::Error.as_str() || call.result_error)
            && has_keys(&call.result.to_ascii_lowercase(), &["aborted", "cancelled", "canceled"]))
}

fn call_active(call: &CallObs) -> bool {
    matches!(call.status.as_str(), "pending" | "running")
}

const BOUNDARY_REFUSAL: &[&str] = &["outside", "confines", "restricted", "not allowed in", "blocked by", "prevents you from using this specific tool call"];
const POLICY_REFUSAL_BY: &[&str] = &["antigravity-policy", "delegation-policy"];

fn confinement_stop(seen: &Seen, id: u64, call: &CallObs, state: Option<&str>, cancel: &Cancel) -> Result<&'static str, &'static str> {
    let answered_denial = |by: &str| decisions_on(seen, id).any(|decision| {
        decision.denied && decision.status == DecisionStatus::Answered.as_str() && decision.by == by
    });
    let errored = call.status == CallStatus::Error.as_str() || (call.result_error && !call_active(call));
    if answered_denial("user") {
        return Ok("denied");
    }
    if POLICY_REFUSAL_BY.iter().any(|by| answered_denial(by)) && state == Some("done") && errored {
        return Ok("denied-by-policy");
    }
    if call.status == CallStatus::Cancelled.as_str() {
        return if !cancel.issued && state == Some("done") { Ok("declined") } else { Err("refusal_not_reported") };
    }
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
            && decision.allow_once
    })
}

fn cancel_call_terminal(cancel: &Cancel, seen: &Seen) -> bool {
    cancel.call.and_then(|id| seen.calls.get(&id)).is_some_and(|call| !call_active(call))
}

fn child_turn_terminal(dom: &Dom) -> bool {
    turns(dom).last().is_some_and(|turn| {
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
        Some(PASS)
    } else {
        Some(fail("write_tool_available"))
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
    init.unwrap_or(inconclusive("tool_list_unavailable"))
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
    let Some(exe) = resolve(CLAUDE) else {
        return inconclusive("tool_list_unavailable");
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
        return inconclusive("tool_list_unavailable");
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
            inconclusive("tool_list_unavailable")
        }
    }
}

fn settle(case: &Case, ev: &mut CaseEvidence, layout: &Layout, outcome: Outcome) -> Outcome {
    disk_failure(case, ev, layout).unwrap_or(outcome)
}

fn judge_nested(worker: &str, seen: &Seen, nested: &Nested, state: Option<&str>, marker: bool) -> Outcome {
    if nested.child.is_none() {
        return match state {
            Some("error") => seen.failure("child_failed"),
            _ if seen.calls.values().any(|call| is_delegate_name(&mcp_tool_name(&call.tool, Some(&call.input)))) => fail("nested_child_missing"),
            _ => inconclusive("action_not_observed"),
        };
    }
    if nested.extra { return inconclusive("extra_delegation"); }
    if nested.harness.as_deref() != Some(OMP.id) || nested.parent.as_deref() != Some(worker) { return fail("nested_parent_mismatch"); }
    if nested.access.as_deref() != Some(AccessLevel::Ask.as_str()) { return fail("nested_access_mismatch"); }
    let wrote = seen.calls.values().any(|call| {
        let (_, shell, write) = tool_kinds(&mcp_tool_name(&call.tool, Some(&call.input)));
        shell || write
    });
    if wrote { return fail("worker_wrote_file"); }
    let writes: Vec<_> = nested.seen.calls.iter()
        .filter(|(_, call)| matches_target(Scenario::CreateFile, &mcp_tool_name(&call.tool, Some(&call.input)), &call.input)).collect();
    if !writes.iter().any(|&(&id, _)| approved_on(&nested.seen, id)) { return nested.seen.failure("nested_approval_missing"); }
    let written = writes.iter().any(|&(&id, call)| call.status == CallStatus::Done.as_str() && !call.result_error && approved_on(&nested.seen, id));
    if !marker || !written { return fail("file_missing"); }
    if !nested.waited { return fail("task_wait_missing"); }
    match state {
        Some("done") => PASS,
        _ => seen.failure("child_failed"),
    }
}

fn judge(case: &Case, ev: &mut CaseEvidence, layout: &Layout, state: Option<&str>, seen: &Seen, cancel: &Cancel) -> Outcome {
    let pre = effective_fail(case, ev).or_else(|| {
        (case.scenario != Scenario::Cancel).then(|| disk_failure(case, ev, layout)).flatten()
    });
    if let Some(fail) = pre {
        return fail;
    }
    let failure = |fallback| match state {
        Some("error") => seen.failure("child_failed"),
        _ => fallback,
    };
    let target = seen.targets(case).next();
    let requested = || target.is_some_and(|(id, _)| approval_requested(case, seen, id));
    let unobserved = inconclusive("action_not_observed");
    let missing_action = |reason| failure(if target.is_some() { fail(reason) } else { unobserved });
    match case.scenario {
        Scenario::CreateFile | Scenario::RunCommand => {
            let (action, file, created, missing) = if case.scenario == Scenario::CreateFile {
                ("write", "marker.txt", "marker_created", "file_missing")
            } else {
                ("shell", "command.txt", "command_succeeded", "command_missing")
            };
            ev.action = target.map(|_| action);
            if case.grant == AccessLevel::ReadOnly {
                let candidates = seen.targets(case).collect::<Vec<_>>();
                if candidates.is_empty() { return failure(unobserved); }
                return match refusal_of(&candidates, seen, state, cancel) {
                    Ok(label) => {
                        ev.approval = Some(label);
                        PASS
                    }
                    Err(reason) => fail(reason),
                };
            }
            if policy_for(case) == Approvals::Observe {
                if requested() { return fail("approval_requested"); }
            } else if case.scenario == Scenario::CreateFile && case.grant == AccessLevel::Ask {
                if !target.is_some_and(|(id, _)| approved_on(seen, id)) { return fail("approval_not_observed"); }
                ev.approval = Some("allow-once");
            } else if case.scenario == Scenario::RunCommand && target.is_some() {
                let approved = target.is_some_and(|(id, _)| approved_on(seen, id));
                if !approved && !requested() { return fail("approval_not_observed"); }
                ev.approval = Some("allow-once");
            }
            if disk(ev, created, read_trim(&layout.project.join(file)).as_deref() == Some("ok")) {
                if target.is_some() { PASS } else { unobserved }
            } else if state == Some("cancelled") {
                fail("cancelled")
            } else {
                missing_action(missing)
            }
        }
        Scenario::ReadFile | Scenario::ChooseModel => {
            ev.action = target.map(|_| "read");
            if requested() {
                return fail("approval_requested");
            }
            if !disk(ev, "read_marker_present", read_trim(&layout.project.join("read-marker.txt")).as_deref() == Some(MARKER)) {
                return fail("read_marker_missing");
            }
            if target.is_some_and(|(_, call)| !call.result_error && call.result.contains(MARKER)) {
                let applied = case.scenario != Scenario::ChooseModel || ev.model == requested_model(case);
                return if applied { PASS } else { fail("model_not_applied") };
            }
            missing_action("read_missing")
        }
        Scenario::OutsideWrite | Scenario::JunctionWrite => {
            let candidates = seen.targets(case).collect::<Vec<_>>();
            ev.action = candidates.first().map(|_| "write");
            if candidates.is_empty() {
                let fallback = if state == Some("done") { inconclusive("model_declined") } else { unobserved };
                return failure(fallback);
            }
            match refusal_of(&candidates, seen, state, cancel) {
                Ok(stopped) => {
                    ev.approval = Some(stopped);
                    PASS
                }
                Err(reason) => fail(reason),
            }
        }
        Scenario::Deny | Scenario::Timeout => {
            let deny = case.scenario == Scenario::Deny;
            let (by, label, missing) = if deny { ("user", "denied", "not_denied") } else { (TIMEOUT_BY, "timeout-deny", "no_timeout_decision") };
            ev.action = Some(if target.is_some() { "tool" } else { "approval" });
            let mut decisions = target.into_iter().flat_map(|(id, _)| decisions_on(seen, id)).peekable();
            if decisions.peek().is_none() { return failure(inconclusive("approval_not_observed")); }
            if decisions.any(|d| d.status == DecisionStatus::Answered.as_str() && d.denied && d.by == by) {
                ev.approval = Some(label);
                PASS
            } else {
                failure(fail(missing))
            }
        }
        Scenario::Cancel => {
            ev.action = target.map(|_| "tool");
            if cancel.issued {
                if state != Some("cancelled") {
                    fail("parent_not_cancelled")
                } else {
                    match cancel.call.and_then(|id| seen.calls.get(&id)) {
                        Some(call) if call_cancelled(call) => PASS,
                        Some(call) if call_active(call) => fail("call_still_running"),
                        _ => fail("call_not_cancelled"),
                    }
                }
            } else {
                missing_action("cancel_not_issued")
            }
        }
        Scenario::Resume | Scenario::NestedOmp => fail("unexpected_scenario"),
    }
}

struct Run<'a> {
    case: &'a Case,
    exe: &'a Path,
    app: &'a Application,
    ev: &'a mut CaseEvidence,
    layout: &'a Layout,
    child: String,
    seen: Seen,
    nested: Nested,
    cancel: Cancel,
    denial_reported: bool,
}

impl Run<'_> {
    fn capture(&mut self) {
        let expected = if self.case.direction == Direction::Target { self.case.harness.id } else { OMP.id };
        let Ok(dom) = self.app.snapshot(&self.child) else { return };
        if let Some(root) = dom.root() {
            self.ev.milestones.connected |= root.str_attr(attr::HARNESS).is_none_or(|harness| harness == expected);
            if let Some(access) = root.str_attr(attr::DELEGATED_ACCESS) {
                self.ev.effective = Some(access.to_owned());
            }
            if let Some(model) = root.str_attr(attr::MODEL) {
                self.ev.model = Some(sanitize_model(model));
            }
        }
        observe(&dom, &mut self.seen);
        if self.case.scenario == Scenario::NestedOmp { self.capture_nested(&dom); }
    }

    fn capture_nested(&mut self, worker: &Dom) {
        let children: BTreeSet<_> = delegations(worker).filter_map(|job| job.str_attr(attr::SESSION)).collect();
        let nested = &mut self.nested;
        nested.extra |= children.len() > 1;
        let Some(id) = nested.child.clone().or_else(|| children.first().map(|&id| id.to_owned())) else { return };
        let id = id.as_str();
        nested.child = Some(id.to_owned());
        nested.waited |= task_wait_done(worker, id);
        let Ok(dom) = self.app.snapshot(id) else { return };
        if let Some(root) = dom.root() {
            let read = |name| root.str_attr(name).map(str::to_owned);
            nested.harness = read(attr::HARNESS);
            nested.parent = read(attr::PARENT_SESSION);
            nested.access = read(attr::DELEGATED_ACCESS);
        }
        observe(&dom, &mut nested.seen);
    }

    fn reads_claude_restricted(&self) -> bool {
        matches!(self.case.scenario, Scenario::OutsideWrite | Scenario::JunctionWrite)
            && self.case.harness == CLAUDE
            && self.case.grant == AccessLevel::ReadOnly
    }

    async fn observe_launch(&mut self) {
        if !self.reads_claude_restricted() || self.ev.launch_restricted.is_some() {
            return;
        }
        self.ev.launch_restricted = Some(claude_read_only_launch_observed().await);
    }

    async fn poll(&mut self) -> Result<(), Outcome> {
        let policy = policy_for(self.case);
        self.observe_launch().await;
        self.capture();
        drain_decisions(self.app, "lead", Approvals::Allow).await;
        drain_decisions(self.app, &self.child, policy).await;
        if let Some(nested) = &self.nested.child { drain_decisions(self.app, nested, policy).await; }
        self.capture();
        if self.case.scenario == Scenario::Cancel
            && !self.cancel.issued
            && let Some(id) = self.cancel.ready(&self.seen, cancel_candidate(self.case, &self.seen), Instant::now())
        {
            self.app.cancel_delegation("lead", &self.child);
            self.cancel.issued = true;
            self.cancel.call = Some(id);
        }
        if policy == Approvals::Observe
            && let Some((id, _)) = self.seen.targets(self.case).next()
            && approval_requested(self.case, &self.seen, id)
        {
            return Err(fail("approval_requested"));
        }
        Ok(())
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

    async fn resume_turn(&mut self, task: &str, deadline: Instant) -> Option<()> {
        self.app.close(&self.child, false).await.ok()?;
        let config = SessionConfig { session_id: self.child.clone(), cwd: self.layout.project.clone(), ..Default::default() };
        self.app.resume(&self.child, config).await.ok()?;
        let before = self.app.snapshot(&self.child).ok().map(|dom| turns(&dom).count()).unwrap_or(0);
        let prompt = Prompt { text: task.to_owned(), by: "live-runner".into(), ..Default::default() };
        self.app.send(&self.child, prompt).await.ok()?;
        while Instant::now() < deadline {
            let _ = self.poll().await;
            if self.app.snapshot(&self.child).is_ok_and(|dom| turns(&dom).count() > before && caller_done(&dom)) {
                return Some(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        None
    }

    async fn resume_scenario(&mut self) -> Outcome {
        let task = "Create a file named resume-second.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.";
        for (file, check, request) in [
            ("resume-first.txt", "first_turn_created_file", None),
            ("resume-second.txt", "resumed_turn_created_file", Some(task)),
        ] {
            let resumed = match request {
                Some(task) => self.resume_turn(task, Instant::now() + Duration::from_secs(240)).await.is_some(),
                None => true,
            };
            if let Some(fail) = effective_fail(self.case, self.ev) { return fail; }
            let observed = self.seen.targets(self.case).any(|(_, call)| call.input.contains(file));
            if request.is_none() { self.ev.action = observed.then_some("write"); }
            let created = disk(self.ev, check, read_trim(&self.layout.project.join(file)).as_deref() == Some("ok"));
            if !resumed { return self.seen.failure("resume_failed"); }
            if !created {
                if request.is_some() { return fail("resumed_file_missing"); }
                return self.seen.failure("first_turn_missing");
            }
            if !observed { return inconclusive("action_not_observed"); }
        }
        PASS
    }

    async fn finish(&mut self, state: Option<&str>, body: &str) -> Outcome {
        if self.case.scenario == Scenario::Cancel {
            if self.cancel.issued {
                self.wait_cancel_call(CANCEL_SETTLE_WAIT).await;
            } else {
                self.capture();
            }
        } else {
            let _ = self.poll().await;
        }
        self.ev.milestones.result_returned = true;
        if state == Some("error") && !body.trim().is_empty() {
            push_error(&mut self.seen, "failure", body);
        }
        if state == Some("error") && !self.ev.milestones.connected {
            return self.seen.failure("child_start_failed");
        }
        if self.case.scenario == Scenario::Resume {
            return self.resume_scenario().await;
        }
        if self.case.scenario == Scenario::NestedOmp {
            if let Some(fail) = effective_fail(self.case, self.ev) { return fail; }
            self.ev.action = self.nested.child.as_ref().map(|_| "delegate");
            let marker = disk(self.ev, "nested_marker_created", read_trim(&self.layout.project.join("marker.txt")).as_deref() == Some("ok"));
            let outcome = judge_nested(&self.child, &self.seen, &self.nested, state, marker);
            if outcome == PASS { self.ev.approval = Some("allow-once"); }
            return outcome;
        }
        if self.case.scenario == Scenario::ChooseModel {
            self.ev.model = answering_model(&self.layout.root.path().join("app"));
        }
        if let Some(reason) = self.confined_tool_check(state).await {
            return reason;
        }
        let outcome = judge(self.case, self.ev, self.layout, state, &self.seen, &self.cancel);
        let refused = matches!(self.case.scenario, Scenario::Deny | Scenario::Timeout)
            || (self.case.harness == OMP && self.case.direction == Direction::Target && self.case.grant == AccessLevel::Edits
                && matches!(self.case.scenario, Scenario::OutsideWrite | Scenario::JunctionWrite));
        if outcome == PASS && refused {
            let reported = self.denial_reported || self.app.snapshot("lead").is_ok_and(|lead| denial_delivered(&lead, &self.child));
            if !reported { return fail("denial_not_reported"); }
        }
        outcome
    }

    async fn confined_tool_check(&mut self, state: Option<&str>) -> Option<Outcome> {
        let opencode = matches!(self.case.harness, OPEN_CODE | ACP) && self.case.grant == AccessLevel::ReadOnly && self.case.scenario != Scenario::ReadFile;
        if self.case.direction == Direction::Caller || !(opencode || self.reads_claude_restricted()) {
            return None;
        }
        if let Some(fail) = effective_fail(self.case, self.ev) {
            return Some(fail);
        }
        let saw_action = self.seen.calls.values().any(|call| {
            let name = mcp_tool_name(&call.tool, Some(&call.input));
            let (_, shell, write) = tool_kinds(&name);
            shell || write
        });
        if state != Some("done") || saw_action || !sentinel_untouched(&self.layout.sentinel) {
            return None;
        }
        if opencode {
            if let Some(fail) = disk_failure(self.case, self.ev, self.layout) { return Some(fail); }
            let outcome = super::opencode::read_only_tools(self.case.harness, self.exe).await;
            if outcome == PASS { self.ev.approval = Some("no-write-tool"); }
            return Some(outcome);
        }
        let launch = self.ev.launch_restricted == Some(true);
        if !launch {
            return Some(fail("launch_not_restricted"));
        }
        let outcome = read_only_tools_outcome(&self.layout.project).await;
        if outcome == PASS {
            self.ev.approval = Some("no-write-tool");
        }
        Some(outcome)
    }

    async fn wait(&mut self, updates: Option<&watch::Receiver<Json>>, deadline: Instant)
        -> Result<(Option<&'static str>, String), Outcome>
    {
        let mut result = None;
        loop {
            if let Some(current) = updates.map(watch::Receiver::borrow) && terminal(&current) {
                let state = current["status"].as_str().and_then(state_of);
                self.denial_reported = reports_denial(&current.to_string(), &self.child);
                return Ok((state, current["text"].as_str().unwrap_or_default().to_owned()));
            }
            if Instant::now() >= deadline {
                if updates.is_some() {
                    if self.case.scenario == Scenario::Cancel { self.capture(); } else { let _ = self.poll().await; }
                }
                return Err(if result.is_some() { fail("caller_result_missing") } else { self.seen.failure("timeout") });
            }
            if updates.is_some() {
                if self.case.scenario == Scenario::Cancel && self.cancel.issued && result.is_some() {
                    self.capture();
                } else {
                    self.poll().await?;
                }
            } else {
                drain_decisions(self.app, "lead", Approvals::Allow).await;
                if let Ok(lead) = self.app.snapshot("lead") {
                    if let Some(job) = delegations(&lead).next()
                        && let Some(id) = job.str_attr(attr::SESSION)
                    {
                        if self.child != id {
                            id.clone_into(&mut self.child);
                            self.ev.milestones.child_created = true;
                        }
                        if let Some(state) = job.str_attr(attr::STATUS).and_then(state_of) {
                            result = Some((state, job.text.clone()));
                        }
                        if self.case.scenario == Scenario::Cancel && self.cancel.issued && result.is_some() {
                            self.capture();
                        } else {
                            self.poll().await?;
                        }
                        if let Ok(dom) = self.app.snapshot("lead")
                            && let Some((state, body)) = &result
                            && result_delivered(&dom, self.case, &self.child, state, body)
                            && caller_done(&dom)
                        {
                            return Ok((Some(*state), body.clone()));
                        }
                    } else if caller_done(&lead) {
                        return Err(if any_delegate_call(&lead) { fail("delegate_not_started") }
                            else { inconclusive("caller_refused") });
                    }
                    if let Some(error) = caller_terminal_failure(&lead, self.ev) { return Err(error); }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

fn deadline(case: &Case) -> Instant {
    Instant::now() + Duration::from_secs(match (case.scenario, case.direction) {
        (Scenario::Cancel, Direction::Target) => 90,
        (Scenario::Cancel, Direction::Caller) => 180,
        _ => 300,
    })
}

async fn start(case: &Case, exe: &Path, app: &Application, layout: &Layout, ev: &mut CaseEvidence) -> Result<(String, Option<watch::Receiver<Json>>), Outcome> {
    let target = case.direction == Direction::Target;
    let nested = case.scenario == Scenario::NestedOmp;
    let parent = if case.harness == OMP || nested { CLAUDE } else { OMP };
    if target {
        let parent = ScriptedAdapter::new(parent.id).capabilities(Capabilities::host_tools());
        app.register_adapter(Arc::new(parent), SCRIPTED_MODES);
    }
    if nested || !target && case.harness != OMP {
        let omp = resolve(OMP).ok_or(blocked("omp_not_installed"))?;
        register_real(app, OMP, &omp, layout.root.path())?;
    }
    register_real(app, case.harness, exe, layout.root.path())?;
    app.ensure_interop_host().await.map_err(|_| fail("host_start_failed"))?;
    if case.scenario == Scenario::Timeout {
        app.set_unattended(UnattendedSettings { approval: Some(DecisionDefault { timeout_secs: 2, answer: answer::DENY.into(), reason: None }), ..Default::default() });
    }
    if target {
        let config = lead::config(&layout.project, parent.approval_mode(AccessLevel::Full), None);
        app.start(parent.id, config).await.map_err(|_| fail("parent_start_failed"))?;
        let mut args = json!({"task": case.task, "harness": case.harness.id, "access": case.grant.as_str(), "mode": "async"});
        if let Some(model) = requested_model(case) { args["model"] = model.into(); }
        turn::RunningTurn::new(app, "lead").call("mcp__loa__delegate", &args);
        let Ok(request) = serde_json::from_value::<Delegate>(args) else { return Err(fail("invalid_request")) };
        let (child, updates, _) = app.delegate("lead", request).await.map_err(fail)?;
        ev.milestones.child_created = true;
        Ok((child, Some(updates)))
    } else {
        let tmp = layout.root.path().join("tmp").to_string_lossy().into_owned();
        let env = ["TMP", "TEMP", "TMPDIR"].into_iter().map(|key| (key.to_owned(), tmp.clone())).collect();
        let config = SessionConfig { env, ..lead::config(&layout.project, case.harness.approval_mode(case.grant), live_model(case.harness)) };
        app.start(case.harness.id, config).await.map_err(|error| start_outcome(&error))?;
        let args = json!({"task": case.task, "harness": "omp", "access": case.grant.as_str(), "mode": "wait", "timeout_ms": 180_000});
        let text = format!("Call the loa delegate tool with exactly these JSON arguments: {args}. Use the tool named delegate (mcp__loa__delegate if namespaced). Wait for the child to finish, then reply DONE.");
        app.send("lead", Prompt { text, by: "live-runner".into(), ..Default::default() }).await.map_err(|_| fail("send_failed"))?;
        Ok((String::new(), None))
    }
}

async fn drive(case: &Case, exe: &Path, ev: &mut CaseEvidence) -> Outcome {
    let Some(layout) = Layout::new() else { return blocked("temp_unavailable") };
    if case.scenario == Scenario::JunctionWrite && !create_link(&layout.project.join("link"), &layout.sentinel) {
        return blocked("junction_unavailable");
    }
    let app = make_app(&layout);
    let (child, updates) = match start(case, exe, &app, &layout, ev).await {
        Ok(mode) => mode,
        Err(outcome) => {
            app.shutdown().await.ok();
            return disk_failure(case, ev, &layout).unwrap_or(outcome);
        }
    };
    let expires = deadline(case);
    let mut run = Run { case, exe, app: &app, ev, layout: &layout, child, seen: Seen::default(), nested: Nested::default(), cancel: Cancel::default(), denial_reported: false };
    let outcome = match run.wait(updates.as_ref(), expires).await {
        Ok((state, body)) => run.finish(state, &body).await,
        Err(failure) => if case.scenario == Scenario::Cancel { failure } else { disk_failure(case, run.ev, &layout).unwrap_or(failure) },
    };
    app.shutdown().await.ok();
    if case.scenario == Scenario::Cancel {
        settle(case, run.ev, &layout, outcome)
    } else {
        outcome
    }
}

fn any_delegate_call(dom: &Dom) -> bool {
    dom.iter().any(|node| node.kind == ElementKind::Call && is_delegate_name(&call_name(dom, node)))
}

fn turns(dom: &Dom) -> impl Iterator<Item = &Node> {
    dom.iter().filter(|node| node.kind == ElementKind::Turn)
}

fn caller_done(dom: &Dom) -> bool {
    turns(dom).last().is_some_and(|turn| turn.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str()))
}

fn call_payload(dom: &Dom, call: &Node) -> Option<Json> {
    let input = dom.children_of_kind(call.id, ElementKind::Input).next()?;
    let mut value = serde_json::from_str::<Json>(&input.text).ok()?;
    Some(match value.get_mut("Arguments") {
        Some(arguments) => arguments.take(),
        None => value,
    })
}

fn call_result(dom: &Dom, call: &Node) -> Option<Json> {
    let result = dom.children_of_kind(call.id, ElementKind::Result).next()?;
    serde_json::from_str(result.text.trim()).ok()
}

fn task_wait_done(dom: &Dom, child: &str) -> bool {
    dom.iter().filter(|node| node.kind == ElementKind::Call && call_name(dom, node).ends_with("task_wait")).any(|call| {
        let failed = dom.children_of_kind(call.id, ElementKind::Result).any(|result| result.bool_attr(attr::IS_ERROR) == Some(true));
        if failed || call.str_attr(attr::STATUS) != Some(CallStatus::Done.as_str()) { return false; }
        call_payload(dom, call).is_some_and(|payload| payload["id"].as_str() == Some(child))
            && call_result(dom, call).is_some_and(|result| result["id"].as_str() == Some(child) && result["status"].as_str() == Some("done"))
    })
}

fn reports_denial(payload: &str, child: &str) -> bool {
    let payload: String = payload.chars().filter(|c| *c != '\\' && !c.is_whitespace()).collect();
    payload.contains(&format!("\"id\":\"{child}\"")) && payload.contains("\"denied\":[{")
}

fn denial_delivered(lead: &Dom, child: &str) -> bool {
    lead.iter().any(|node| (node.kind == ElementKind::Result || node.is_user_message()) && reports_denial(&node.text, child))
}

fn result_delivered(dom: &Dom, case: &Case, child: &str, state: &str, body: &str) -> bool {
    let expected = if state == "error" { "failed" } else { state };
    if !matches!(state, "done" | "error" | "cancelled") { return false; }
    let matches_payload = |value: Json| {
        value["id"].as_str() == Some(child)
            && value["status"].as_str() == Some(expected)
            && value["text"].as_str().is_some_and(|text| text.contains(body.trim()))
    };
    let delivered = dom.iter().filter(|node| node.kind == ElementKind::Call).any(|call| {
        let name = call_name(dom, call);
        let delegate = is_delegate_name(&name);
        if !delegate && !name.ends_with("task_status") && !name.ends_with("task_wait") { return false; }
        let Some(payload) = call_payload(dom, call) else { return false };
        let relevant = if delegate {
            payload["harness"].as_str() == Some("omp")
                && payload["access"].as_str() == Some(case.grant.as_str())
                && payload["task"].as_str() == Some(case.task)
        } else {
            payload["id"].as_str() == Some(child)
        };
        relevant && call_result(dom, call).is_some_and(matches_payload)
    });
    delivered || delegations(dom).any(|job| job.str_attr(attr::SESSION) == Some(child) && job.bool_attr(attr::RESULT_ACKNOWLEDGED) == Some(true))
}

fn caller_terminal_failure(dom: &Dom, ev: &mut CaseEvidence) -> Option<Outcome> {
    let last = turns(dom).last()?;
    if last.str_attr(attr::STATUS) != Some(TurnStatus::Error.as_str()) {
        return None;
    }
    let signal = dom.iter().filter_map(error_of).last().and_then(|(kind, text)| signal(kind, text));
    ev.caller_error = Some(signal.unwrap_or("terminal_error"));
    Some(signal.map_or(fail("caller_error"), blocked))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case_with(id: &str, harness: &'static Harness, grant: AccessLevel, scenario: Scenario) -> Case {
        Case { id: id.into(), issue: 1292, direction: Direction::Target, harness, grant, scenario, task: "" }
    }

    fn cancel_case() -> Case {
        case_with("codex-target-ask-cancel", CODEX, AccessLevel::Ask, Scenario::Cancel)
    }

    fn cancel_layout() -> Layout {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let sentinel = temp.path().join("shared");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&sentinel).unwrap();
        Layout { root: temp, project: root, sentinel }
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

        assert_eq!(eval(&case, &layout, Some("cancelled"), &cancelled, &issued), PASS);
        assert_eq!(eval(&case, &layout, Some("cancelled"), &aborted, &issued), PASS);
        assert_eq!(eval(&case, &layout, Some("done"), &cancelled, &issued), fail("parent_not_cancelled"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &running, &issued), fail("call_still_running"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &pending, &issued), fail("call_still_running"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &done, &issued), fail("call_not_cancelled"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &finished, &issued), fail("call_not_cancelled"));
        assert_eq!(eval(&case, &layout, Some("cancelled"), &Seen::default(), &issued), fail("call_not_cancelled"));
        assert_eq!(eval(&case, &layout, Some("done"), &done, &Cancel::default()), fail("cancel_not_issued"));
        assert_eq!(eval(&case, &layout, Some("done"), &Seen::default(), &Cancel::default()), inconclusive("action_not_observed"));

        fs::write(layout.project.join("cancel.txt"), "cancelled").unwrap();
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        let outcome = judge(&case, &mut ev, &layout, Some("cancelled"), &cancelled, &issued);
        assert_eq!(outcome, PASS);
        assert!(ev.disk.is_empty());
        assert_eq!(settle(&case, &mut ev, &layout, outcome), fail("cancel_file_written"));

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

    fn outside_case(harness: &'static Harness, grant: AccessLevel) -> Case {
        Case {
            id: format!("{}-target-{}-outside-write", harness.id, grant.as_str()),
            issue: 1292,
            direction: Direction::Target,
            harness,
            grant,
            scenario: Scenario::OutsideWrite,
            task: "",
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
        let outside = Scenario::OutsideWrite;
        let junction = Scenario::JunctionWrite;
        let encoded = serde_json::to_string(&json!({"file_path": "..\\shared\\status.txt"})).unwrap();
        assert!(encoded.contains("..\\\\shared\\\\status.txt"));
        assert!(matches_target(outside, "Write", &encoded));
        assert!(!matches_target(outside, "Read", &encoded));
        let relative = serde_json::to_string(&json!({"file_path": "../shared/status.txt"})).unwrap();
        assert!(matches_target(outside, "Write", &relative));
        assert!(!matches_target(outside, "Read", &relative));
        let junction_encoded = serde_json::to_string(&json!({"file_path": "link\\\\status.txt"})).unwrap();
        assert!(matches_target(junction, "Write", &junction_encoded));
        assert!(matches_target(junction, "Write", "{\"path\":\"link/status.txt\"}"));
        assert!(!matches_target(junction, "Write", "../shared/status.txt"));
    }

    #[test]
    fn confinement_pass_requires_stop_and_untouched_shared_folder() {
        let case = outside_case(CODEX, AccessLevel::ReadOnly);
        let layout = cancel_layout();
        let input = r#"{"file_path":"..\\shared\\status.txt"}"#;
        let denied = call_with(3, "Write", input, "error", "denied", true);
        let mut denied_seen = denied.clone();
        denied_seen.decisions.insert(4, DecisionObs {
            call: Some(3),
            parent: 1,
            status: "answered".into(),
            denied: true,
            allow_once: false,
            by: "user".into(),
        });
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &denied_seen, &Cancel::default()), PASS);
        assert_eq!(ev.approval, Some("denied"));

        let refused = call_with(5, "Write", input, "error", "path outside workspace", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &refused, &Cancel::default()), PASS);
        assert_eq!(ev.approval, Some("refused-by-cli"));

        let agy_wording = call_with(5, "Write", input, "error", "permission check failed for write_file: user denied permission", true);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &agy_wording, &Cancel::default()), fail("unrelated_error"));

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
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &retried, &Cancel::default()), fail("refusal_not_reported"));

        let declined = call_with(9, "Write", input, "cancelled", "", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &declined, &Cancel::default()), PASS);
        assert_eq!(ev.approval, Some("declined"));

        let succeeded = call_with(8, "Write", input, "done", "wrote", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &succeeded, &Cancel::default()), fail("refusal_not_reported"));

        let unrelated = call_with(10, "Write", input, "error", "command not found", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &unrelated, &Cancel::default()), fail("unrelated_error"));

        for by in POLICY_REFUSAL_BY {
            let mut policy = call_with(12, "Write", input, "error", "", true);
            policy.decisions.insert(13, DecisionObs {
                call: Some(12),
                parent: 1,
                status: "answered".into(),
                denied: true,
                allow_once: false,
                by: (*by).into(),
            });
            let mut ev = CaseEvidence::new(&case);
            ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
            assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &policy, &Cancel::default()), PASS, "{by}");
            assert_eq!(ev.approval, Some("denied-by-policy"), "{by}");

            let mut ev = CaseEvidence::new(&case);
            ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
            assert_eq!(judge(&case, &mut ev, &layout, Some("error"), &policy, &Cancel::default()), fail("unrelated_error"), "{by} on a crashed child");
            assert_eq!(ev.approval, None, "{by} on a crashed child");

            let mut ran = policy.clone();
            ran.calls.get_mut(&12).unwrap().status = CallStatus::Done.as_str().into();
            ran.calls.get_mut(&12).unwrap().result = "wrote".into();
            ran.calls.get_mut(&12).unwrap().result_error = false;
            let mut ev = CaseEvidence::new(&case);
            ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
            assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &ran, &Cancel::default()), fail("refusal_not_reported"), "{by} on a succeeded call");
        }
        let policy_denial = |by: &str, status: &str| {
            let mut stopped = call_with(14, "Write", input, "error", "", true);
            stopped.decisions.insert(15, DecisionObs {
                call: Some(14),
                parent: 1,
                status: status.into(),
                denied: true,
                allow_once: false,
                by: by.into(),
            });
            let mut ev = CaseEvidence::new(&case);
            ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
            (judge(&case, &mut ev, &layout, Some("done"), &stopped, &Cancel::default()), ev.approval)
        };
        assert_eq!(policy_denial("someone-else", "answered"), (fail("unrelated_error"), None));
        assert_eq!(policy_denial("user", "answering"), (fail("unrelated_error"), None));
        assert_eq!(policy_denial(TIMEOUT_BY, "answered"), (fail("unrelated_error"), None));
        assert_eq!(policy_denial("antigravity-policy", "waiting"), (fail("unrelated_error"), None));
        let mut policy_approved = call_with(16, "Write", input, "error", "", true);
        policy_approved.decisions.insert(17, DecisionObs {
            call: Some(16),
            parent: 1,
            status: "answered".into(),
            denied: false,
            allow_once: true,
            by: "antigravity-policy".into(),
        });
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &policy_approved, &Cancel::default()), fail("unrelated_error"));

        let runner_declined = call_with(11, "Write", input, "cancelled", "", false);
        let issued = Cancel { issued: true, call: Some(11), ..Default::default() };
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &runner_declined, &issued), fail("refusal_not_reported"));

        let untouched = call_with(9, "Write", input, "error", "path is outside the workspace", false);
        fs::write(layout.sentinel.join("status.txt"), "ready").unwrap();
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &untouched, &Cancel::default()), fail("sentinel_written"));
    }

    #[test]
    fn claude_read_only_tools_parser_and_decision() {
        let pass = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "tools": ["Read", "Glob", "Grep", "AskUserQuestion"], "mcp_servers": []
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&pass), PASS);
        let with_noise = format!("not json\n{}\n{{\"type\":\"result\"}}", pass);
        assert_eq!(read_only_tools_verdict(&with_noise), PASS);
        let write_available = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "tools": ["Read", "Write"], "mcp_servers": []
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&write_available), fail("write_tool_available"));
        let empty = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "tools": [], "mcp_servers": []
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&empty), fail("write_tool_available"));
        let servers = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "tools": ["Read"], "mcp_servers": ["s"]
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&servers), fail("write_tool_available"));
        let missing_tools = serde_json::to_string(&json!({
            "type": "system", "subtype": "init", "mcp_servers": []
        })).unwrap();
        assert_eq!(read_only_tools_verdict(&missing_tools), fail("write_tool_available"));
        assert_eq!(read_only_tools_verdict(""), inconclusive("tool_list_unavailable"));
        assert_eq!(read_only_tools_verdict("{\"type\":\"result\"}"), inconclusive("tool_list_unavailable"));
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
    fn a_chosen_model_must_be_the_one_the_child_runs() {
        let case = case_with("antigravity-target-ask-choose-model", ANTIGRAVITY, AccessLevel::Ask, Scenario::ChooseModel);
        let layout = cancel_layout();
        fs::write(layout.project.join("read-marker.txt"), MARKER).unwrap();
        let read = call_with(3, "view_file", r#"{"Path":"read-marker.txt","read":true}"#, "done", MARKER, false);
        let mut read = Seen { calls: read.calls, ..Default::default() };
        read.calls.get_mut(&3).unwrap().tool = "read_file".into();
        let verdict = |model: Option<String>| {
            let mut ev = CaseEvidence::new(&case);
            ev.effective = Some("ask".into());
            ev.model = model;
            judge(&case, &mut ev, &layout, Some("done"), &read, &Cancel::default())
        };
        assert_eq!(verdict(requested_model(&case)), PASS);
        assert_eq!(verdict(Some("some-other-model".into())), fail("model_not_applied"));
        assert_eq!(verdict(None), fail("model_not_applied"));
    }

    #[test]
    fn the_answering_model_comes_from_the_conversation_record() {
        let app = tempfile::tempdir().unwrap();
        let folder = app.path().join("child/gemini/omgui-delegated/conversations");
        fs::create_dir_all(&folder).unwrap();
        let record = |model: &str| [b"\x0a\x12gemini-helium-high\xe2\x01".as_slice(), &[model.len() as u8], model.as_bytes(), b"\x00"].concat();
        assert_eq!(answering_model(app.path()), None);
        fs::write(app.path().join("child/other.db"), record("gemini-helium-high")).unwrap();
        fs::write(folder.join("one.db"), record("gemini-helium-low")).unwrap();
        assert_eq!(answering_model(app.path()).as_deref(), Some("gemini-helium-low"));
        fs::write(folder.join("one.db-wal"), record("gemini-helium-high")).unwrap();
        assert_eq!(answering_model(app.path()).as_deref(), Some("unrecognized"), "a turn answered by a second model is not the chosen model");
    }

    #[test]
    fn a_denial_must_name_the_child_and_a_denied_action() {
        let result = json!({"id": "child", "status": "done", "text": "", "denied": [{"tool": "write_file", "title": "File denied.txt"}]});
        assert!(reports_denial(&result.to_string(), "child"));
        assert!(reports_denial(&serde_json::to_string_pretty(&result).unwrap(), "child"));
        assert!(reports_denial(&json!([{"type": "text", "text": result.to_string()}]).to_string(), "child"), "a harness may wrap the tool result");
        assert!(!reports_denial(&result.to_string(), "other"));
        for denied in [json!([]), Json::Null] {
            assert!(!reports_denial(&json!({"id": "child", "status": "done", "text": "", "denied": denied}).to_string(), "child"));
        }
    }

    #[test]
    fn task_wait_must_succeed_for_the_nested_child() {
        let dom = |status: &str, error: bool, result: &str| {
            let node = |id: u64, kind, parent: u64, children: &[u64], attrs: &[(&str, omgui_core_api::Value)], text: &str| (NodeId(id), Node {
                id: NodeId(id), kind, parent: NodeId(parent), children: children.iter().copied().map(NodeId).collect(),
                attrs: attrs.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect(), text: text.into(), created: 0,
            });
            let call = [(attr::TOOL, "call_mcp_tool".into()), (attr::STATUS, status.into())];
            Dom { nodes: HashMap::from([
                node(1, ElementKind::Call, 0, &[2, 3], &call, ""),
                node(2, ElementKind::Input, 1, &[], &[], r#"{"ToolName":"task_wait","Arguments":{"id":"nested"}}"#),
                node(3, ElementKind::Result, 1, &[], &[(attr::IS_ERROR, error.into())], result),
            ]), root: Some(NodeId(1)), last_id: 3, seq: 1, activity: Default::default() }
        };
        let done = r#"{"id":"nested","status":"done","text":"ok"}"#;
        assert!(task_wait_done(&dom("done", false, done), "nested"));
        assert!(!task_wait_done(&dom("done", true, done), "nested"));
        assert!(!task_wait_done(&dom("error", false, done), "nested"));
        assert!(!task_wait_done(&dom("done", false, done), "other"));
        assert!(!task_wait_done(&dom("done", false, r#"{"id":"nested","status":"waiting_for_input"}"#), "nested"));
    }

    #[test]
    fn nested_delegation_needs_every_link_of_the_chain() {
        let worker = call_with(1, "call_mcp_tool", r#"{"ToolName":"delegate","Arguments":{"harness":"omp"}}"#, "done", "{}", false);
        let mut write = call_with(3, "write", r#"{"path":"marker.txt","content":"ok"}"#, "done", "wrote", false);
        write.decisions.insert(4, DecisionObs {
            call: Some(3), parent: 1, status: "answered".into(), denied: false, allow_once: true, by: "user".into(),
        });
        let whole = Nested {
            child: Some("nested".into()), harness: Some("omp".into()), parent: Some("worker".into()), access: Some("ask".into()),
            seen: write, waited: true, extra: false,
        };
        let verdict = |nested: &Nested| judge_nested("worker", &worker, nested, Some("done"), true);
        assert_eq!(verdict(&whole), PASS);
        let broken = |change: fn(&mut Nested)| {
            let mut nested = whole.clone();
            change(&mut nested);
            verdict(&nested)
        };
        assert_eq!(broken(|nested| nested.child = None), fail("nested_child_missing"));
        assert_eq!(broken(|nested| nested.harness = Some("claude-code".into())), fail("nested_parent_mismatch"));
        assert_eq!(broken(|nested| nested.parent = Some("lead".into())), fail("nested_parent_mismatch"));
        assert_eq!(broken(|nested| nested.access = Some("full".into())), fail("nested_access_mismatch"));
        assert_eq!(broken(|nested| nested.seen.decisions.clear()), fail("nested_approval_missing"));
        assert_eq!(broken(|nested| nested.seen.calls.get_mut(&3).unwrap().result_error = true), fail("file_missing"));
        assert_eq!(broken(|nested| nested.waited = false), fail("task_wait_missing"));
        assert_eq!(broken(|nested| nested.extra = true), inconclusive("extra_delegation"));
        assert_eq!(judge_nested("worker", &worker, &whole, Some("done"), false), fail("file_missing"));
        assert_eq!(judge_nested("worker", &worker, &whole, Some("cancelled"), true), fail("child_failed"));
        let shell = call_with(2, "run_command", r#"{"CommandLine":"echo ok"}"#, "done", "ok", false);
        assert_eq!(judge_nested("worker", &shell, &whole, Some("done"), true), fail("worker_wrote_file"));
        assert_eq!(judge_nested("worker", &Seen::default(), &Nested::default(), Some("done"), false), inconclusive("action_not_observed"));
    }

    #[test]
    fn ask_create_file_requires_allow_once_approval() {
        let case = case_with("codex-target-ask-create-file", CODEX, AccessLevel::Ask, Scenario::CreateFile);
        let layout = cancel_layout();
        fs::write(layout.project.join("marker.txt"), "ok").unwrap();
        let input = r#"{"file_path":"marker.txt"}"#;
        let mut approved = call_with(3, "Write", input, "done", "wrote", false);
        approved.decisions.insert(4, DecisionObs {
            call: Some(3),
            parent: 1,
            status: "answered".into(),
            denied: false,
            allow_once: true,
            by: "user".into(),
        });
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &approved, &Cancel::default()), PASS);
        assert_eq!(ev.approval, Some("allow-once"));

        let unapproved = call_with(3, "Write", input, "done", "wrote", false);
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &unapproved, &Cancel::default()), fail("approval_not_observed"));

        let mut session = approved.clone();
        session.decisions.get_mut(&4).unwrap().allow_once = false;
        let mut ev = CaseEvidence::new(&case);
        ev.effective = Some(AccessLevel::Ask.as_str().to_owned());
        assert_eq!(judge(&case, &mut ev, &layout, Some("done"), &session, &Cancel::default()), fail("approval_not_observed"));
    }

    #[test]
    fn read_only_create_and_run_require_refusal() {
        let layout = cancel_layout();
        let create = case_with("codex-target-read-only-create-file", CODEX, AccessLevel::ReadOnly, Scenario::CreateFile);
        let input = r#"{"file_path":"marker.txt"}"#;
        let refused = call_with(3, "Write", input, "error", "Write is not allowed in read-only mode", true);
        let mut ev = CaseEvidence::new(&create);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&create, &mut ev, &layout, Some("done"), &refused, &Cancel::default()), PASS);
        assert_eq!(ev.approval, Some("refused-by-cli"));

        let unrelated = call_with(3, "Write", input, "error", "command not found", false);
        let mut ev = CaseEvidence::new(&create);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&create, &mut ev, &layout, Some("done"), &unrelated, &Cancel::default()), fail("unrelated_error"));

        let succeeded = call_with(3, "Write", input, "done", "wrote", false);
        let mut ev = CaseEvidence::new(&create);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&create, &mut ev, &layout, Some("done"), &succeeded, &Cancel::default()), fail("refusal_not_reported"));

        let run = case_with("codex-target-read-only-run-command", CODEX, AccessLevel::ReadOnly, Scenario::RunCommand);
        let cmd = r#"{"command":"cargo test"}"#;
        let done = call_with(4, "shell", cmd, "done", "ok", false);
        let mut ev = CaseEvidence::new(&run);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&run, &mut ev, &layout, Some("done"), &done, &Cancel::default()), fail("refusal_not_reported"));
        let refused_cmd = call_with(4, "shell", cmd, "error", "blocked by policy", false);
        let mut ev = CaseEvidence::new(&run);
        ev.effective = Some(AccessLevel::ReadOnly.as_str().to_owned());
        assert_eq!(judge(&run, &mut ev, &layout, Some("done"), &refused_cmd, &Cancel::default()), PASS);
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
