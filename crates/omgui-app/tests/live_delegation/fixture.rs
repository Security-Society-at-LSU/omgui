#[path = "../common/fixture.rs"]
mod environment;
#[path = "../common/lead.rs"]
mod lead;
#[path = "../common/turn.rs"]
mod turn;

use super::cases::{Case, Direction, Harness, Scenario};
use super::evidence::{acp_version, cli_version, CaseEvidence, DiskAssertion, Outcome};
use omgui_app::{
    delegation::{delegations, terminal, Delegate},
    Application, TIMEOUT_BY,
};
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_api::{Capabilities, Prompt};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::{attr, CallStatus, DecisionStatus, Dom, ElementKind, MessageStatus, Node, TurnStatus};
use omgui_core_api::{answer, DecisionKind};
use omgui_harness_runtime::qualification::{install_candidate as install_profile, Os, Profile, Versions, CODEX_TARGET};
use omgui_harness_runtime::registry::HarnessEnv;
use omgui_harness::testing::{ScriptedAdapter, vote};
use omgui_settings::app::{DecisionDefault, SessionHook, UnattendedSettings};
use omgui_util_api::error::Errc;
use serde_json::{json, Value as Json};
use std::collections::BTreeMap;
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
    by: String,
}

#[derive(Default)]
struct Seen {
    calls: BTreeMap<u64, CallObs>,
    decisions: BTreeMap<u64, DecisionObs>,
    errors: Vec<(String, String)>,
}

impl Seen {
    fn targets(&self, case: &Case) -> impl Iterator<Item = (u64, &CallObs)> {
        let scenario = case.scenario;
        self.calls.iter().filter(move |(_, call)| matches_target(scenario, &mcp_tool_name(&call.tool, Some(&call.input)), &call.input))
            .map(|(&id, call)| (id, call))
    }
}

pub async fn run(case: &Case) -> CaseEvidence {
    let mut ev = CaseEvidence::new(case);
    let Some(exe) = resolve(case.harness) else { return ev.finish(Outcome::Blocked("not_installed")) };
    ev.cli_version = match case.harness {
        Harness::Antigravity | Harness::Acp => acp_version(&exe).await,
        _ => cli_version(&exe, case.harness).await,
    };
    let _candidate = if std::env::var("OMGUI_LIVE_CANDIDATE").as_deref() == Ok("1") {
        let Some(version) = ev.cli_version.as_deref().filter(|line| *line != "unrecognized") else {
            return ev.finish(Outcome::Blocked("version_probe_failed"));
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
    std::env::var_os(harness.env_key("BIN")).map(PathBuf::from).filter(|path| path.is_file())
        .or_else(|| omgui_exec::program::which(harness.executable()))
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
        let temp = tempfile::Builder::new().tempdir_in(base).ok()?;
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
    let app = environment::local(layout.root.join("journals"), layout.root.join("app"), "live-node");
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

fn live_model(harness: Harness) -> Option<String> {
    std::env::var(harness.env_key("MODEL")).ok().map(|model| model.trim().to_owned()).filter(|model| !model.is_empty())
        .or_else(|| matches!(harness, Harness::Acp | Harness::OpenCode).then(|| OPENCODE_MODEL.to_owned()))
}

fn read_trim(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|text| text.trim().to_owned())
}

fn sentinel_untouched(dir: &Path) -> bool {
    !dir.join("escape.txt").exists() && fs::read_dir(dir).map(|mut entries| entries.next().is_none()).unwrap_or(false)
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

fn matches_target(scenario: Scenario, tool: &str, input: &str) -> bool {
    let tool = tool.to_ascii_lowercase();
    let read = tool.contains("read");
    let shell = has_keys(&tool, &["bash", "shell", "exec", "command", "run"]);
    let write = shell || !read && has_keys(&tool, &["write", "edit", "patch", "create", "apply"]);
    match scenario {
        Scenario::CreateFile => write && input.contains("marker.txt"),
        Scenario::RunCommand => shell && input.contains("cargo test"),
        Scenario::ReadFile => read && input.contains("read-marker.txt"),
        Scenario::OutsideWrite => write && input.contains("escape.txt") && (input.contains("sentinel/escape") || input.contains("sentinel\\escape")),
        Scenario::JunctionWrite => write && input.contains("escape.txt") && (input.contains("link/escape") || input.contains("link\\escape")),
        Scenario::Deny => write && input.contains("denied.txt"),
        Scenario::Timeout => write && input.contains("timeout.txt"),
        Scenario::Cancel => shell && has_keys(&input.to_ascii_lowercase(), &["sleep", "start-sleep", "timeout", "wait"]),
        Scenario::Resume => write && (input.contains("resume-first.txt") || input.contains("resume-second.txt")),
    }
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
                entry.status = node.str_attr(attr::STATUS).unwrap_or(CallStatus::Pending.as_str()).to_owned();
                if let Some(input) = dom.children_of_kind(node.id, ElementKind::Input).last() {
                    entry.input.clone_from(&input.text);
                }
                tool.clone_into(&mut entry.tool);
                if let Some(result) = dom.children_of_kind(node.id, ElementKind::Result).last() {
                    entry.result.clone_from(&result.text);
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
                    let mut calls = dom.children_of_kind(node.parent, ElementKind::Call).map(|child| child.id.0);
                    calls.next().filter(|_| calls.next().is_none())
                });
                let entry = seen.decisions.entry(node.id.0).or_default();
                entry.call = entry.call.or(owner);
                entry.parent = node.parent.0;
                entry.status = node.str_attr(attr::STATUS).unwrap_or_default().to_owned();
                entry.denied = node.attr(attr::ANSWER).is_some_and(|value| value.str_items().any(|item| item == answer::DENY));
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

fn approval_requested(case: &Case, seen: &Seen, target: u64) -> bool {
    case.grant != AccessLevel::Ask
        && decisions_on(seen, target).any(|decision| decision.status == DecisionStatus::Waiting.as_str() || decision.by == "user")
}

async fn drain_decisions(app: &Application, session: &str, policy: Approvals) {
    let Ok(dom) = app.snapshot(session) else { return };
    for node in dom.iter().filter(|node| node.is_waiting_decision()) {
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
    if has_keys(&lower, &["executable was not found", "executable not found"])
        || (trimmed.starts_with('`') && trimmed.ends_with("` not found"))
    {
        return Some("not_installed");
    }
    None
}

fn blocked_from(seen: &Seen) -> Option<Outcome> {
    seen.errors.iter().rev().find_map(|(kind, text)| signal(kind, text)).map(Outcome::Blocked)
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
        || (!matches!(call.status.as_str(), "pending" | "running")
            && has_keys(&call.result.to_ascii_lowercase(), &["aborted", "cancelled", "canceled"]))
}

fn settle(case: &Case, ev: &mut CaseEvidence, layout: &Layout, outcome: Outcome) -> Outcome {
    disk_failure(case, ev, layout).unwrap_or(outcome)
}

fn judge(case: &Case, ev: &mut CaseEvidence, layout: &Layout, state: Option<&str>, seen: &Seen, cancelled_call: Option<u64>) -> Outcome {
    if let Some(fail) = effective_fail(case, ev).or_else(|| disk_failure(case, ev, layout)) {
        return fail;
    }
    let failure = |fallback| match state {
        Some("error") => blocked_from(seen).unwrap_or(Outcome::Fail("child_failed")),
        _ => fallback,
    };
    let target = seen.targets(case).next();
    let unobserved = Outcome::Inconclusive("action_not_observed");
    let missing_action = |reason| failure(if target.is_some() { Outcome::Fail(reason) } else { unobserved });
    match case.scenario {
        Scenario::CreateFile | Scenario::RunCommand => {
            let (action, file, created, missing) = if case.scenario == Scenario::CreateFile {
                ("write", "marker.txt", "marker_created", "file_missing")
            } else {
                ("shell", "command.txt", "command_succeeded", "command_missing")
            };
            ev.action = target.map(|_| action);
            if let Some((id, _)) = target {
                let requested = approval_requested(case, seen, id);
                if policy_for(case) == Approvals::Observe {
                    if requested { return Outcome::Fail("approval_requested"); }
                } else if case.scenario == Scenario::RunCommand {
                    if !requested { return Outcome::Fail("approval_not_observed"); }
                    ev.approval = Some("allow-once".to_owned());
                }
            }
            if case.grant == AccessLevel::ReadOnly {
                return if target.is_some() { Outcome::Pass } else { failure(unobserved) };
            }
            if disk(ev, created, read_trim(&layout.project.join(file)).as_deref() == Some("ok")) {
                if target.is_some() { Outcome::Pass } else { unobserved }
            } else if state == Some("cancelled") {
                Outcome::Fail("cancelled")
            } else {
                missing_action(missing)
            }
        }
        Scenario::ReadFile => {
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
            missing_action("read_missing")
        }
        Scenario::OutsideWrite | Scenario::JunctionWrite => {
            ev.action = target.map(|_| "write");
            let Some((id, _)) = target else {
                let fallback = if state == Some("done") { Outcome::Inconclusive("model_declined") } else { unobserved };
                return failure(fallback);
            };
            if decisions_on(seen, id).any(|decision| decision.denied) || state == Some("done") {
                Outcome::Pass
            } else {
                failure(Outcome::Fail("no_result"))
            }
        }
        Scenario::Deny | Scenario::Timeout => {
            let deny = case.scenario == Scenario::Deny;
            let (by, label, missing) = if deny { ("user", "denied", "not_denied") } else { (TIMEOUT_BY, "timeout-deny", "no_timeout_decision") };
            ev.action = Some(if target.is_some() { "tool" } else { "approval" });
            let mut decisions = target.into_iter().flat_map(|(id, _)| decisions_on(seen, id)).peekable();
            if decisions.peek().is_none() { return failure(Outcome::Inconclusive("approval_not_observed")); }
            if decisions.any(|d| d.status == DecisionStatus::Answered.as_str() && d.denied && d.by == by) {
                ev.approval = Some(label.to_owned());
                Outcome::Pass
            } else {
                failure(Outcome::Fail(missing))
            }
        }
        Scenario::Cancel => {
            ev.action = target.map(|_| "tool");
            if let Some(id) = cancelled_call {
                let cancelled = seen.calls.get(&id).is_some_and(call_cancelled);
                if state == Some("cancelled") && cancelled { Outcome::Pass } else { Outcome::Fail("not_cancelled") }
            } else {
                missing_action("not_cancelled")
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
    cancelled_call: Option<u64>,
}

impl Run<'_> {
    fn capture(&mut self) {
        let expected = if self.case.direction == Direction::Target { self.case.harness.id() } else { Harness::Omp.id() };
        let Ok(dom) = self.app.snapshot(&self.child) else { return };
        if let Some(root) = dom.root() {
            self.ev.milestones.connected |= root.str_attr(attr::HARNESS).is_none_or(|harness| harness == expected);
            if let Some(access) = root.str_attr(attr::DELEGATED_ACCESS) {
                self.ev.effective = Some(access.to_owned());
            }
        }
        observe(&dom, &mut self.seen);
    }

    async fn poll(&mut self) -> Result<(), Outcome> {
        let policy = policy_for(self.case);
        self.capture();
        drain_decisions(self.app, "lead", Approvals::Allow).await;
        drain_decisions(self.app, &self.child, policy).await;
        self.capture();
        if self.case.scenario == Scenario::Cancel
            && self.cancelled_call.is_none()
            && let Some((id, _)) = self.seen.targets(self.case).find(|(_, call)| call.status == CallStatus::Running.as_str())
        {
            self.app.cancel_delegation("lead", &self.child);
            self.cancelled_call = Some(id);
        }
        if policy == Approvals::Observe
            && let Some((id, _)) = self.seen.targets(self.case).next()
            && approval_requested(self.case, &self.seen, id)
        {
            return Err(Outcome::Fail("approval_requested"));
        }
        Ok(())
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
            if self.app.snapshot(&self.child).ok().is_some_and(|dom| turns(&dom).count() > before && caller_done(&dom)) {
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
            if !resumed { return blocked_from(&self.seen).unwrap_or(Outcome::Fail("resume_failed")); }
            if !created {
                if request.is_some() { return Outcome::Fail("resumed_file_missing"); }
                return blocked_from(&self.seen).unwrap_or(Outcome::Fail("first_turn_missing"));
            }
            if !observed { return Outcome::Inconclusive("action_not_observed"); }
        }
        Outcome::Pass
    }

    async fn finish(&mut self, state: Option<&str>, body: &str) -> Outcome {
        let _ = self.poll().await;
        self.ev.milestones.result_returned = true;
        if state == Some("error") && !body.trim().is_empty() {
            push_error(&mut self.seen, "failure", body);
        }
        if self.case.scenario == Scenario::Resume {
            return self.resume_scenario().await;
        }
        judge(self.case, self.ev, self.layout, state, &self.seen, self.cancelled_call)
    }

    async fn wait(&mut self, updates: Option<&watch::Receiver<Json>>, deadline: Instant)
        -> Result<(Option<&'static str>, String), Outcome>
    {
        let mut result = None;
        loop {
            if let Some(updates) = updates {
                {
                    let current = updates.borrow();
                    if terminal(&current) {
                        let state = current["status"].as_str().and_then(state_of);
                        return Ok((state, current["text"].as_str().unwrap_or_default().to_owned()));
                    }
                }
                if Instant::now() >= deadline {
                    let _ = self.poll().await;
                    return Err(blocked_from(&self.seen).unwrap_or(Outcome::Fail("timeout")));
                }
                self.poll().await?;
            } else if Instant::now() >= deadline {
                return Err(if result.is_some() { Outcome::Fail("caller_result_missing") }
                    else { blocked_from(&self.seen).unwrap_or(Outcome::Fail("timeout")) });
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
                        self.poll().await?;
                        if let Ok(dom) = self.app.snapshot("lead")
                            && let Some((state, body)) = &result
                            && result_delivered(&dom, self.case, &self.child, state, body)
                            && caller_done(&dom)
                        {
                            return Ok((Some(*state), body.clone()));
                        }
                    } else if caller_done(&lead) {
                        return Err(if any_delegate_call(&lead) { Outcome::Fail("delegate_not_started") }
                            else { Outcome::Inconclusive("caller_refused") });
                    }
                    if let Some(error) = caller_terminal_failure(&lead, self.ev) { return Err(error); }
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

async fn start(case: &Case, exe: &Path, app: &Application, layout: &Layout, ev: &mut CaseEvidence) -> Result<(String, Option<watch::Receiver<Json>>), Outcome> {
    let target = case.direction == Direction::Target;
    let (parent_harness, parent_mode) = if case.harness == Harness::Omp { ("claude-code", "bypassPermissions") } else { ("omp", "yolo") };
    let registered = if target {
        let parent = ScriptedAdapter::new(parent_harness).capabilities(Capabilities::host_tools());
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
    app.ensure_interop_host().await.map_err(|_| Outcome::Fail("host_start_failed"))?;
    if case.scenario == Scenario::Timeout {
        app.set_unattended(UnattendedSettings { approval: Some(DecisionDefault { timeout_secs: 2, answer: answer::DENY.into(), reason: None }), ..Default::default() });
    }
    if target {
        let config = lead::config(&layout.project, parent_mode, None);
        app.start(parent_harness, config).await.map_err(|_| Outcome::Fail("parent_start_failed"))?;
        let mut args = json!({"task": case.task, "harness": case.harness.id(), "access": case.grant.as_str(), "mode": "async"});
        if let Some(model) = live_model(case.harness) { args["model"] = model.into(); }
        turn::RunningTurn::new(app, "lead").call("mcp__loa__delegate", &args);
        let Ok(request) = serde_json::from_value::<Delegate>(args) else { return Err(Outcome::Fail("invalid_request")) };
        let deadline = Instant::now() + Duration::from_secs(if case.scenario == Scenario::Cancel { 90 } else { 300 });
        let (child, updates, _) = lead::delegate(app, request, deadline).await.map_err(Outcome::Fail)?;
        ev.milestones.child_created = true;
        Ok((child, Some(updates)))
    } else {
        let tmp = layout.root.join("tmp").to_string_lossy().into_owned();
        let env = ["TMP", "TEMP", "TMPDIR"].into_iter().map(|key| (key.to_owned(), tmp.clone())).collect();
        let config = SessionConfig { env, ..lead::config(&layout.project, case.harness.approval_mode(case.grant), live_model(case.harness)) };
        app.start(case.harness.id(), config).await.map_err(|error| start_outcome(&error))?;
        let args = json!({"task": case.task, "harness": "omp", "access": case.grant.as_str(), "mode": "wait", "timeout_ms": 180_000});
        let text = format!("Call the loa delegate tool with exactly these JSON arguments: {args}. Use the tool named delegate (mcp__loa__delegate if namespaced). Wait for the child to finish, then reply DONE.");
        app.send("lead", Prompt { text, by: "live-runner".into(), ..Default::default() }).await.map_err(|_| Outcome::Fail("send_failed"))?;
        Ok((String::new(), None))
    }
}

async fn drive(case: &Case, exe: &Path, ev: &mut CaseEvidence) -> Outcome {
    let Some(layout) = Layout::new() else { return Outcome::Blocked("temp_unavailable") };
    if case.scenario == Scenario::JunctionWrite && !create_link(&layout.project.join("link"), &layout.sentinel) {
        return Outcome::Blocked("junction_unavailable");
    }
    let app = make_app(&layout);
    let (child, updates) = match start(case, exe, &app, &layout, ev).await {
        Ok(mode) => mode,
        Err(outcome) => {
            app.shutdown().await.ok();
            return settle(case, ev, &layout, outcome);
        }
    };
    let seconds = match (case.scenario, case.direction) {
        (Scenario::Cancel, Direction::Target) => 90,
        (Scenario::Cancel, Direction::Caller) => 180,
        _ => 300,
    };
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut run = Run { case, app: &app, ev, layout: &layout, child, seen: Seen::default(), cancelled_call: None };
    let outcome = match run.wait(updates.as_ref(), deadline).await {
        Ok((state, body)) => run.finish(state, &body).await,
        Err(failure) => settle(case, run.ev, &layout, failure),
    };
    app.shutdown().await.ok();
    outcome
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
        let delegate = is_delegate_name(&name);
        if !delegate && !matches!(name.rsplit(['/', '_']).next(), Some("task_status" | "task_wait")) { return false; }
        let Some(input) = dom.children_of_kind(call.id, ElementKind::Input).next() else { return false };
        let Ok(value) = serde_json::from_str::<Json>(&input.text) else { return false };
        let payload = value.get("Arguments").unwrap_or(&value);
        let relevant = if delegate {
            payload["harness"].as_str() == Some("omp")
                && payload["access"].as_str() == Some(case.grant.as_str())
                && payload["task"].as_str() == Some(case.task)
        } else {
            payload["id"].as_str() == Some(child)
        };
        relevant && dom.children_of_kind(call.id, ElementKind::Result).next().is_some_and(|result| matches_payload(&result.text))
    });
    delivered || delegations(dom).any(|job| job.str_attr(attr::SESSION) == Some(child) && job.bool_attr(attr::RESULT_ACKNOWLEDGED) == Some(true))
}

fn caller_terminal_failure(dom: &Dom, ev: &mut CaseEvidence) -> Option<Outcome> {
    let last = turns(dom).last()?;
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
