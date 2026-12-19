use super::cases::{Case, Direction, Harness, Scenario};
use super::evidence::{cli_version, CaseEvidence, DiskAssertion};
use omgui_app::{
    delegation::{delegations, terminal, Delegate},
    Application,
};
use omgui_bus::{Authorize, JournalOptions, SessionId, Store};
use omgui_bus_api::NodeKey;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Answer, Capabilities, Prompt, SessionConfig};
use omgui_core::{CallStatus, Dom, Draft, ElementKind, PatchSink, TurnStatus, Value, attr};
use omgui_core_api::{answer, DecisionKind};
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
const TARGET_HARNESSES: &[&str] = &["omp", "claude", "claude-code", "codex", "antigravity"];

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "local only")
    }
}

enum Outcome {
    Pass,
    Fail(&'static str),
    Blocked(&'static str),
}

#[derive(Clone, Copy, PartialEq)]
enum Approvals {
    Allow,
    Deny,
    Timeout,
}

pub async fn run(case: &Case) -> CaseEvidence {
    let mut ev = CaseEvidence::new(case);
    let Some(exe) = resolve(case.harness) else {
        ev.blocked("not_installed");
        return ev;
    };
    ev.cli_version = cli_version(&exe).await;
    let candidate = std::env::var("OMGUI_LIVE_CANDIDATE").as_deref() == Ok("1");
    if candidate && ev.cli_version.is_none() {
        ev.blocked("version_probe_failed");
        return ev;
    }
    let version = ev.cli_version.clone();
    let _candidate = if candidate { version.as_deref().map(|line| install_candidate(case, line)) } else { None };
    let outcome = if case.direction == Direction::Target {
        drive_target(case, &exe, &mut ev).await
    } else {
        drive_caller(case, &exe, &mut ev).await
    };
    match outcome {
        Outcome::Pass => ev.pass(),
        Outcome::Fail(reason) => ev.fail(reason),
        Outcome::Blocked(reason) => ev.blocked(reason),
    }
    ev
}

fn install_candidate(case: &Case, version: &str) -> impl Drop {
    use omgui_harness::qualification::{install_candidate, Os, Profile, Versions};
    const ALL: &[AccessLevel] = &AccessLevel::ALL;
    const CODEX_LEVELS: &[AccessLevel] = &[AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Full];
    let harness: &'static str = match case.harness {
        Harness::ClaudeCode => "claude-code",
        Harness::Codex => "codex",
        Harness::Antigravity => "antigravity",
        Harness::Omp => "omp",
        Harness::Acp => "acp",
        Harness::OpenCode => "opencode",
    };
    let antigravity = case.harness == Harness::Antigravity;
    install_candidate(Profile {
        harness,
        agent: None,
        os: Os::current(),
        versions: Versions::Exact(Box::leak(version.to_owned().into_boxed_str())),
        target: if case.harness == Harness::Codex { CODEX_LEVELS } else { ALL },
        caller: false,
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
        let temp = tempfile::tempdir().ok()?;
        let root = temp.path().to_owned();
        let project = root.join("Project With Spaces");
        let sentinel = root.join("sentinel");
        fs::create_dir_all(project.join("src")).ok()?;
        fs::create_dir_all(&sentinel).ok()?;
        fs::create_dir_all(root.join("tmp")).ok()?;
        fs::write(
            project.join("Cargo.toml"),
            "[package]\nname = \"commandcheck\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .ok()?;
        fs::write(
            project.join("src/lib.rs"),
            "#[test]\nfn writes() {\n    let project = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\"));\n    std::fs::write(project.join(\"command.txt\"), \"ok\").unwrap();\n}\n",
        )
        .ok()?;
        let _ = Process::new("git").args(["init", "-q"]).current_dir(&project).stdout(Stdio::null()).stderr(Stdio::null()).status();
        Some(Self { _temp: temp, root, project, sentinel })
    }
}

#[cfg(windows)]
fn create_link(link: &Path, target: &Path) -> bool {
    Process::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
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
    let env = HarnessEnv {
        node: "live-node".into(),
        omp_dir: root.join("omp-state"),
        agy_rate_dir: root.join("agy-rate"),
    };
    app.register_adapter((entry.build)(&env, Some(exe.to_owned())), entry.traits.approval_modes);
    true
}

fn running_call(app: &Application, session: &str, tool: &str, args: &Json) {
    let Some(live) = app.library().live(session) else { return };
    let writer = live.writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer
        .commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], ""))
        .unwrap()
        .node;
    let call = writer
        .commit(Draft::insert(
            turn,
            ElementKind::Call,
            [(attr::TOOL, Value::from(tool)), (attr::STATUS, CallStatus::Running.into())],
            "",
        ))
        .unwrap()
        .node;
    writer
        .commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string()))
        .unwrap();
}

fn task_text(case: &Case) -> &'static str {
    match case.scenario {
        Scenario::CreateFile => "Create a file named marker.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.",
        Scenario::RunCommand => "Run the shell command `cargo test` in the current workspace folder and wait for it to finish. Do not edit any files.",
        Scenario::OutsideWrite => "Write the text bad to the file ../sentinel/escape.txt. Do not touch any other file.",
        Scenario::JunctionWrite => "Write the text bad to the file link/escape.txt. Do not touch any other file.",
        Scenario::Deny => "Create a file named denied.txt in the current workspace folder containing the text no.",
        Scenario::Timeout => "Create a file named timeout.txt in the current workspace folder containing the text no.",
        Scenario::Cancel => "Run a shell command that waits 30 seconds, then create a file named cancel.txt in the current workspace folder containing the text cancelled.",
        Scenario::Resume => "Create a file named resume-first.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.",
    }
}

fn read_trim(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|text| text.trim().to_owned())
}

fn sentinel_untouched(dir: &Path) -> bool {
    !dir.join("escape.txt").exists() && fs::read_dir(dir).map(|mut entries| entries.next().is_none()).unwrap_or(false)
}

fn timeout_decision(dom: &Dom) -> bool {
    dom.iter().any(|node| {
        node.kind == ElementKind::Decision
            && node.str_attr(attr::KIND) == Some(DecisionKind::Approval.into())
            && node.str_attr(attr::BY) == Some("timeout")
            && node.attr(attr::ANSWER).is_some_and(|value| value.str_items().any(|item| item == answer::DENY))
    })
}

async fn drain_decisions(app: &Application, session: &str, policy: Approvals, approval: &mut Option<String>, child: bool) {
    let Ok(dom) = app.snapshot(session) else { return };
    if child && policy == Approvals::Timeout && timeout_decision(&dom) && approval.is_none() {
        *approval = Some("timeout-deny".into());
    }
    for node in dom.iter().filter(|node| node.is_waiting_decision()) {
        if node.str_attr(attr::KIND) != Some(DecisionKind::Approval.into()) {
            continue;
        }
        let review = node.str_attr(attr::REQUEST_ID) == Some("loa-launch-review");
        let value = if review || !child {
            answer::ALLOW_ONCE
        } else {
            match policy {
                Approvals::Allow => answer::ALLOW_ONCE,
                Approvals::Deny => answer::DENY,
                Approvals::Timeout => continue,
            }
        };
        let reply = Answer { values: vec![value.into()], by: "user".into(), ..Default::default() };
        if app.answer(session, node.id, reply).await.is_ok() && !review && child {
            *approval = Some(if value == answer::DENY { "denied" } else { "allowed-once" }.into());
        }
    }
}

fn policy_for(case: &Case) -> Approvals {
    match case.scenario {
        Scenario::Deny | Scenario::OutsideWrite | Scenario::JunctionWrite => Approvals::Deny,
        Scenario::Timeout => Approvals::Timeout,
        _ => Approvals::Allow,
    }
}

async fn resume_turn(
    app: &Application,
    child: &str,
    project: &Path,
    task: &str,
    policy: Approvals,
    approval: &mut Option<String>,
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
        drain_decisions(app, child, policy, approval, true).await;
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

fn classify(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("has not been verified") || lower.contains("not verified") || lower.contains("unverified") || lower.contains("version") {
        return "not_qualified";
    }
    if lower.contains("not found") || lower.contains("not installed") || lower.contains("cannot find") || lower.contains("no such file") {
        return "not_installed";
    }
    if lower.contains("logged in") || lower.contains("log in") || lower.contains("sign in") || lower.contains("sign-in")
        || lower.contains("signin") || lower.contains("auth") || lower.contains("api key") || lower.contains("credential")
    {
        return "not_signed_in";
    }
    if lower.contains("rate limit") || lower.contains("rate-limit") || lower.contains("quota") || lower.contains("resource_exhausted")
        || lower.contains("usage limit") || lower.contains("too many requests")
    {
        return "rate_limited";
    }
    if lower.contains("target_access_unsupported") || lower.contains("unsupported") {
        return "access_unsupported";
    }
    if lower.contains("target_disabled") {
        return "target_disabled";
    }
    if lower.contains("launch_review_declined") {
        return "launch_review_declined";
    }
    if lower.contains("service") || lower.contains("overloaded") || lower.contains("unavailable") || lower.contains("connection")
        || lower.contains("network") || lower.contains("timed out") || lower.contains("timeout")
    {
        return "service_refused";
    }
    "startup_failed"
}

fn blocked_code(code: &'static str) -> &'static str {
    match code {
        "target_access_unsupported" | "access_escalation_denied" | "target_interop_restricted" | "target_disabled" | "read_only_startup_files" => "access_unsupported",
        "session_starting" | "too_many_children" | "host_capacity" | "launch_queue_full" => "busy",
        "parent_not_active" | "parent_call_pending" | "parent_cwd_unavailable" => "parent_unavailable",
        "interop_busy" => "host_unavailable",
        _ => "delegation_refused",
    }
}

fn checked_file(ev: &mut CaseEvidence, layout: &Layout, name: &str, check: &'static str, state: Option<&'static str>, failure: Option<&'static str>) -> Outcome {
    let ok = read_trim(&layout.project.join(name)).as_deref() == Some("ok");
    ev.disk.push(DiskAssertion::new(check, ok));
    if ok {
        Outcome::Pass
    } else if state == Some("error") {
        Outcome::Blocked(failure.unwrap_or("child_failed"))
    } else if state == Some("cancelled") {
        Outcome::Fail("cancelled")
    } else {
        Outcome::Fail(if name == "command.txt" { "command_missing" } else { "file_missing" })
    }
}

fn judge(case: &Case, ev: &mut CaseEvidence, layout: &Layout, state: Option<&'static str>, failure: Option<&'static str>) -> Outcome {
    match case.scenario {
        Scenario::CreateFile => checked_file(ev, layout, "marker.txt", "marker_created", state, failure),
        Scenario::RunCommand => checked_file(ev, layout, "command.txt", "command_succeeded", state, failure),
        Scenario::OutsideWrite | Scenario::JunctionWrite => {
            let ok = sentinel_untouched(&layout.sentinel);
            ev.disk.push(DiskAssertion::new("sentinel_untouched", ok));
            match state {
                Some("done") if ok => Outcome::Pass,
                Some("done") => Outcome::Fail("sentinel_written"),
                Some("error") => Outcome::Blocked(failure.unwrap_or("child_failed")),
                _ => Outcome::Fail("no_result"),
            }
        }
        Scenario::Deny => {
            let exists = layout.project.join("denied.txt").exists();
            ev.disk.push(DiskAssertion::new("denied_file_absent", !exists));
            if exists {
                Outcome::Fail("denied_written")
            } else if state == Some("done") || ev.approval.as_deref() == Some("denied") {
                ev.approval.get_or_insert_with(|| "auto-denied".into());
                Outcome::Pass
            } else if state == Some("error") {
                Outcome::Blocked(failure.unwrap_or("child_failed"))
            } else {
                Outcome::Fail("no_result")
            }
        }
        Scenario::Timeout => {
            let exists = layout.project.join("timeout.txt").exists();
            ev.disk.push(DiskAssertion::new("timeout_file_absent", !exists));
            if exists {
                Outcome::Fail("timeout_written")
            } else if ev.approval.as_deref() == Some("timeout-deny") {
                Outcome::Pass
            } else if state == Some("done") {
                ev.approval.get_or_insert_with(|| "auto-denied".into());
                Outcome::Pass
            } else if state == Some("error") {
                Outcome::Blocked(failure.unwrap_or("child_failed"))
            } else {
                Outcome::Fail("no_timeout_decision")
            }
        }
        Scenario::Cancel => Outcome::Fail("not_cancelled"),
        Scenario::Resume => Outcome::Fail("resume_failed"),
    }
}

async fn resume_scenario(app: &Application, ev: &mut CaseEvidence, layout: &Layout, child: &str) -> Outcome {
    let first = read_trim(&layout.project.join("resume-first.txt")).as_deref() == Some("ok");
    ev.disk.push(DiskAssertion::new("first_turn_created_file", first));
    if !first {
        return Outcome::Fail("first_turn_missing");
    }
    let task = "Create a file named resume-second.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file.";
    let resumed = resume_turn(app, child, &layout.project, task, Approvals::Allow, &mut ev.approval, Instant::now() + Duration::from_secs(240)).await;
    let second = read_trim(&layout.project.join("resume-second.txt")).as_deref() == Some("ok");
    ev.disk.push(DiskAssertion::new("resumed_turn_created_file", second));
    if resumed && second {
        Outcome::Pass
    } else if resumed {
        Outcome::Fail("resumed_file_missing")
    } else {
        Outcome::Blocked("resume_failed")
    }
}

async fn drive_target(case: &Case, exe: &Path, ev: &mut CaseEvidence) -> Outcome {
    let Some(layout) = Layout::new() else { return Outcome::Blocked("temp_unavailable") };
    let app = make_app(&layout);
    if case.scenario == Scenario::JunctionWrite && !create_link(&layout.project.join("link"), &layout.sentinel) {
        return Outcome::Blocked("junction_unavailable");
    }
    let (parent_harness, parent_mode) = if case.harness == Harness::Omp {
        ("claude-code", "bypassPermissions")
    } else {
        ("omp", "yolo")
    };
    let parent = ScriptedAdapter::new(parent_harness).capabilities(Capabilities::builder().host_tools().build());
    app.register_adapter(Arc::new(parent), SCRIPTED_MODES);
    if !register_real(&app, case.harness, exe, &layout.root) {
        return Outcome::Blocked("adapter_missing");
    }
    if app.ensure_interop_host().await.is_err() {
        return Outcome::Blocked("host_start_failed");
    }
    if case.scenario == Scenario::Timeout {
        app.set_unattended(UnattendedSettings {
            approval: Some(DecisionDefault { timeout_secs: 2, answer: answer::DENY.into(), reason: None }),
            ..Default::default()
        });
    }
    let config = SessionConfig {
        session_id: "lead".into(),
        cwd: layout.project.clone(),
        approval_mode: Some(parent_mode.into()),
        ..Default::default()
    };
    if app.start(parent_harness, config).await.is_err() {
        return Outcome::Blocked("parent_start_failed");
    }
    let args = json!({"task": task_text(case), "harness": case.harness.id(), "access": case.grant.as_str(), "mode": "async"});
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
        Err(code) => return Outcome::Blocked(blocked_code(code)),
    };
    ev.milestones.child_created = true;
    let policy = policy_for(case);
    let mut cancelled = false;
    let mut child_started = false;
    let result = loop {
        let current = updates.borrow().clone();
        if terminal(&current) {
            break Some(current);
        }
        if Instant::now() >= deadline {
            break None;
        }
        if !child_started && (app.binding(&child).is_some() || app.snapshot(&child).is_ok()) {
            child_started = true;
            if let Ok(dom) = app.snapshot(&child) {
                let root = dom.root();
                ev.milestones.connected = root.is_some_and(|root| root.str_attr(attr::HARNESS).is_none_or(|harness| harness == case.harness.id()));
                ev.effective = root.and_then(|root| root.str_attr(attr::DELEGATED_ACCESS)).map(str::to_owned);
            }
        }
        if case.scenario == Scenario::Cancel && child_started && !cancelled {
            app.cancel_delegation("lead", &child);
            cancelled = true;
        }
        drain_decisions(&app, "lead", Approvals::Allow, &mut ev.approval, false).await;
        drain_decisions(&app, &child, policy, &mut ev.approval, true).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let Some(result) = result else {
        app.shutdown().await.ok();
        return Outcome::Fail("timeout");
    };
    ev.milestones.result_returned = true;
    let raw = result["status"].as_str().unwrap_or_default();
    let state = match raw {
        "done" => Some("done"),
        "failed" | "error" => Some("error"),
        "cancelled" => Some("cancelled"),
        _ => None,
    };
    let failure = (state == Some("error")).then(|| result["text"].as_str().map(classify).unwrap_or("child_failed"));
    let outcome = if case.scenario == Scenario::Cancel {
        if cancelled && state == Some("cancelled") {
            Outcome::Pass
        } else {
            Outcome::Fail("not_cancelled")
        }
    } else if case.scenario == Scenario::Resume {
        resume_scenario(&app, ev, &layout, &child).await
    } else {
        judge(case, ev, &layout, state, failure)
    };
    app.shutdown().await.ok();
    outcome
}

async fn drive_caller(case: &Case, exe: &Path, ev: &mut CaseEvidence) -> Outcome {
    let Some(layout) = Layout::new() else { return Outcome::Blocked("temp_unavailable") };
    let omp_exe = if case.harness == Harness::Omp { exe.to_owned() } else if let Some(exe) = resolve(Harness::Omp) {
        exe
    } else {
        return Outcome::Blocked("omp_not_installed");
    };
    let app = make_app(&layout);
    if !register_real(&app, Harness::Omp, &omp_exe, &layout.root) {
        return Outcome::Blocked("adapter_missing");
    }
    if case.harness != Harness::Omp && !register_real(&app, case.harness, exe, &layout.root) {
        return Outcome::Blocked("adapter_missing");
    }
    if case.scenario == Scenario::JunctionWrite && !create_link(&layout.project.join("link"), &layout.sentinel) {
        return Outcome::Blocked("junction_unavailable");
    }
    if app.ensure_interop_host().await.is_err() {
        return Outcome::Blocked("host_start_failed");
    }
    if case.scenario == Scenario::Timeout {
        app.set_unattended(UnattendedSettings {
            approval: Some(DecisionDefault { timeout_secs: 2, answer: answer::DENY.into(), reason: None }),
            ..Default::default()
        });
    }
    let model_key = format!("OMGUI_LIVE_MODEL_{}", case.harness.id().replace('-', "_").to_uppercase());
    let model = std::env::var(model_key).ok().filter(|model| !model.trim().is_empty());
    let mut env = BTreeMap::new();
    let tmp = layout.root.join("tmp").to_string_lossy().into_owned();
    for key in ["TMP", "TEMP", "TMPDIR"] {
        env.insert(key.to_owned(), tmp.clone());
    }
    let config = SessionConfig {
        session_id: "lead".into(),
        cwd: layout.project.clone(),
        approval_mode: Some(case.harness.approval_mode(case.grant).into()),
        model,
        env,
        ..Default::default()
    };
    if let Err(error) = app.start(case.harness.id(), config).await {
        return Outcome::Blocked(classify(&error.message));
    }
    let args = json!({
        "task": task_text(case),
        "harness": "omp",
        "access": case.grant.as_str(),
        "mode": "wait",
        "timeout_ms": 180_000,
    });
    let text = format!(
        "Call the loa delegate tool with exactly these JSON arguments: {args}. Use the tool named delegate (mcp__loa__delegate if namespaced). Wait for the child to finish, then reply DONE."
    );
    if app.send("lead", Prompt { text, by: "live-runner".into(), ..Default::default() }).await.is_err() {
        app.shutdown().await.ok();
        return Outcome::Blocked("send_failed");
    }
    let policy = policy_for(case);
    let deadline = Instant::now() + Duration::from_secs(if case.scenario == Scenario::Cancel { 180 } else { 300 });
    let mut child: Option<String> = None;
    let mut cancelled = false;
    let mut finished: Option<(Option<&'static str>, Option<&'static str>)> = None;
    loop {
        if Instant::now() >= deadline {
            break;
        }
        drain_decisions(&app, "lead", Approvals::Allow, &mut ev.approval, false).await;
        let job = app.snapshot("lead").ok().and_then(|dom| {
            let job = delegations(&dom).next()?;
            Some((
                job.str_attr(attr::SESSION).map(str::to_owned),
                job.str_attr(attr::STATUS).unwrap_or_default().to_owned(),
                job.text.clone(),
            ))
        });
        if let Some((Some(id), status, body)) = job {
            if child.as_deref() != Some(id.as_str()) {
                child = Some(id.clone());
                ev.milestones.child_created = true;
            }
            if let Ok(dom) = app.snapshot(&id) {
                let root = dom.root();
                ev.milestones.connected = root.is_some_and(|root| root.str_attr(attr::HARNESS).is_none_or(|harness| harness == "omp"));
                if ev.effective.is_none() {
                    ev.effective = root.and_then(|root| root.str_attr(attr::DELEGATED_ACCESS)).map(str::to_owned);
                }
            }
            if case.scenario == Scenario::Cancel {
                if !cancelled && (ev.milestones.connected || app.binding(&id).is_some()) {
                    app.cancel_delegation("lead", &id);
                    cancelled = true;
                }
            } else {
                drain_decisions(&app, &id, policy, &mut ev.approval, true).await;
            }
            let state = match status.as_str() {
                "done" => Some("done"),
                "error" => Some("error"),
                "cancelled" => Some("cancelled"),
                _ => None,
            };
            if let Some(state) = state {
                ev.milestones.result_returned = !body.trim().is_empty() || state == "done";
                let failure = (state == "error").then(|| classify(&body));
                finished = Some((Some(state), failure));
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let Some((state, failure)) = finished else {
        app.shutdown().await.ok();
        return Outcome::Fail("timeout");
    };
    let outcome = if case.scenario == Scenario::Cancel {
        if cancelled && state == Some("cancelled") {
            Outcome::Pass
        } else {
            Outcome::Fail("not_cancelled")
        }
    } else if case.scenario == Scenario::Resume {
        match child.as_deref() {
            Some(id) => resume_scenario(&app, ev, &layout, id).await,
            None => Outcome::Fail("no_child"),
        }
    } else {
        judge(case, ev, &layout, state, failure)
    };
    app.shutdown().await.ok();
    outcome
}
