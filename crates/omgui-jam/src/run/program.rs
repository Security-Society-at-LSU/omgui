use crate::platform::{interpreter, resolve_executable};
use super::{Action, NodeState, Run, RunStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Exec {
    pub path: String,
    pub label: String,
    pub argv: Option<Vec<String>>,
    pub shell: Option<String>,
    pub env: Arc<[(String, String)]>,
    pub timeout_ms: u64,
    pub main: String,
    pub channel: Option<String>,
}

impl Exec {
    pub fn resolve(&self, cwd: &Path) -> ResolvedInvocation {
        let jam_dir = self.env.iter().rev().find(|(key, _)| key == JAM_DIR).map(|(_, dir)| Path::new(dir));
        ResolvedInvocation::resolve(self.argv.as_deref(), self.shell.as_deref(), cwd, &self.env, jam_dir)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingExec {
    pub command: String,
    pub cwd: String,
    pub env: Arc<[(String, String)]>,
    pub timeout_ms: u64,
    pub exit: BTreeMap<String, String>,
    approval_key: Option<String>,
}

impl PendingExec {
    pub fn reviewed_key(&self) -> Option<&str> { self.approval_key.as_deref() }
}

pub struct ResolvedInvocation {
    executable: PathBuf,
    found: bool,
    args: Vec<OsString>,
    raw_arg: Option<String>,
    cwd: PathBuf,
    approval_key: String,
}

impl ResolvedInvocation {
    pub fn resolve(argv: Option<&[String]>, shell: Option<&str>, cwd: &Path, env: &[(String, String)], jam_dir: Option<&Path>) -> Self {
        let cwd = absolute(cwd);
        let jam_dir = jam_dir.map(absolute);
        let mut bundled_script = None;
        let (name, args, raw_arg) = if let Some(argv) = argv {
            let (name, args) = argv.split_first().expect("program argv is nonempty");
            let name = Path::new(name);
            let script = jam_dir.as_deref().filter(|_| name.is_relative()).map(|dir| dir.join(name)).filter(|script| script.is_file());
            if let Some(script) = script.as_deref() && let [program, flags @ ..] = interpreter(script) {
                let args = flags.iter().map(OsString::from).chain([script.as_os_str().to_owned()])
                    .chain(args.iter().map(OsString::from)).collect();
                bundled_script = script.canonicalize().ok();
                (PathBuf::from(program), args, None)
            } else {
                (script.unwrap_or_else(|| name.to_owned()), args.iter().map(OsString::from).collect(), None)
            }
        } else {
            let script = shell.expect("program specifies argv or shell");
            crate::platform::shell_command(script)
        };
        let executable = resolve_executable(&name, &cwd, env);
        let found = executable.is_some();
        let executable = executable.unwrap_or(name);
        let target = found.then(|| executable.canonicalize().ok()).flatten();
        let cwd_target = cwd.canonicalize().ok();
        let approval_key = serde_json::to_string(&("jam-exec-v2", native_path(&executable), found,
            target.as_deref().map(native_path), Sequence(args.iter().map(|arg| Native(arg))), &raw_arg,
            native_path(&cwd), cwd_target.as_deref().map(native_path), jam_dir.as_deref().map(native_path),
            bundled_script.as_deref().map(native_path), Sequence(env.iter().filter(|(key, _)| !key.starts_with("JAM_")))))
            .expect("approval key contains only JSON-serializable values");
        Self { executable, found, args, raw_arg, cwd, approval_key }
    }

    pub fn approval_key(&self) -> &str { &self.approval_key }

    pub(crate) fn into_invocation(self, exec: &Exec) -> Result<omgui_ext_api::Invocation, String> {
        if !self.found { return Err(format!("Could not find executable for {}", self.display_command())); }
        Ok(omgui_ext_api::Invocation {
            executable: self.executable, args: self.args, raw_arg: self.raw_arg, cwd: self.cwd,
            label: exec.label.clone(), env: exec.env.to_vec(), timeout_ms: exec.timeout_ms,
        })
    }

    pub fn display_command(&self) -> String {
        let mut command = format!("{:?}", self.executable.as_os_str());
        for arg in &self.args { let _ = write!(command, " {arg:?}"); }
        if let Some(raw) = &self.raw_arg { let _ = write!(command, " {raw:?}"); }
        command
    }
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() { path.to_owned() } else { std::path::absolute(path).unwrap_or_else(|_| path.to_owned()) }
}

pub(crate) struct Sequence<I>(pub I);

impl<I: Iterator + Clone> Serialize for Sequence<I> where I::Item: Serialize {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.clone())
    }
}

fn native_path(path: &Path) -> Native<'_> { Native(path.as_os_str()) }

struct Native<'a>(&'a OsStr);
impl Serialize for Native<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(text) = self.0.to_str() { serializer.serialize_str(text) }
        else { serializer.serialize_bytes(self.0.as_encoded_bytes()) }
    }
}

pub const JAM_DIR: &str = "JAM_DIR";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    pub progress: Option<(u32, u32)>,
}

const STATUS_CHARS: usize = 200;

impl Status {
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        if !line.starts_with('{') { return None; }
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        if value.get("outcome").is_some() { return None; }
        let text = value.get("status")?.as_str()?;
        let count = |key| value.get(key).and_then(serde_json::Value::as_u64).and_then(|n| u32::try_from(n).ok());
        let progress = count("step").zip(count("steps")).filter(|&(_, steps)| steps > 0).map(|(step, steps)| (step.min(steps), steps));
        let text = text.trim().chars().map(|ch| if ch.is_control() { ' ' } else { ch }).take(STATUS_CHARS).collect();
        Some(Self { text, progress })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct LiveProgram {
    pub group: usize,
    pub exec: Arc<Exec>,
    pub exit: BTreeMap<String, String>,
    pub restart: bool,
    #[serde(default)]
    pub faulted: bool,
}

impl LiveProgram {
    fn invocation(&self, resolved: &ResolvedInvocation) -> PendingExec {
        PendingExec { command: resolved.display_command(), cwd: resolved.cwd.to_string_lossy().into_owned(),
            env: self.exec.env.clone(), timeout_ms: self.exec.timeout_ms, exit: self.exit.clone(),
            approval_key: Some(resolved.approval_key().to_owned()) }
    }
}

impl Run {
    pub fn exited(&mut self, path: &str, code: Option<i32>, output: &str) -> Vec<Action> {
        self.exited_with_stderr(path, code, output, "")
    }

    pub fn exited_with_stderr(&mut self, path: &str, code: Option<i32>, stdout: &str, stderr: &str) -> Vec<Action> {
        let Some(row) = self.running_program(path) else { return Vec::new() };
        let allowed = self.row_outcomes(row);
        let mut report = code.and_then(|_| stdout.lines().rev().find(|line| !line.trim().is_empty()))
            .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|value| value["outcome"].as_str().is_some_and(|outcome| allowed.iter().any(|name| name == outcome)))
            .unwrap_or_default();
        let outcome = report["outcome"].as_str()
            .or_else(|| code.and_then(|code| exit_outcome(&self.programs[&row].exit, allowed, code))).unwrap_or("failed");
        let state = if code.is_none() || (outcome == "failed" && !allowed.iter().any(|name| name == "failed")) {
            NodeState::Failed
        } else { NodeState::Done };
        let outcome = outcome.to_owned();
        let output = tail(stdout, stderr);
        let node = &mut self.nodes[row];
        node.outcome = Some(outcome);
        node.summary = Some(match report.get_mut("summary").map(serde_json::Value::take) {
            Some(serde_json::Value::String(summary)) => summary,
            _ => output.clone(),
        });
        node.items = report.get_mut("items").and_then(|items| serde_json::from_value(items.take()).ok()).unwrap_or_default();
        let visit = node.current_visit();
        visit.exit = code;
        visit.output = Some(output);
        self.finish_worker(row, state)
    }

    pub fn denied(&mut self, path: &str) -> Vec<Action> {
        let Some(row) = self.held_program(path) else { return Vec::new() };
        self.nodes[row].outcome = Some("denied".into());
        self.nodes[row].summary = Some("Denied by the user".into());
        self.finish_worker(row, NodeState::Failed)
    }

    pub fn hold(&mut self, path: &str, invocation: &ResolvedInvocation) {
        let Some(row) = self.program_row(path) else { return };
        let node = &mut self.nodes[row];
        if node.state == NodeState::Held && node.pending.as_ref().and_then(PendingExec::reviewed_key) == Some(invocation.approval_key()) { return }
        node.pending = Some(self.programs[&row].invocation(invocation));
        node.approval = None;
        node.approval_at = None;
        node.state = NodeState::Held;
        node.waiting = None;
        self.log(Some(row), format!("{path} held for approval"));
    }

    fn held_program(&self, path: &str) -> Option<usize> {
        self.program_row(path).filter(|&row| self.nodes[row].state == NodeState::Held)
    }

    fn running_program(&self, path: &str) -> Option<usize> {
        self.program_row(path).filter(|&row| self.nodes[row].state == NodeState::Running && !self.programs[&row].restart)
    }

    pub fn held_exec(&self, path: &str) -> Option<&Exec> { Some(&self.programs[&self.held_program(path)?].exec) }

    pub(crate) fn running_exec(&self, path: &str) -> Option<&Arc<Exec>> { Some(&self.programs[&self.running_program(path)?].exec) }

    pub fn program_approved(&mut self, path: &str, by: &str) {
        let Some(row) = self.program_row(path) else { return };
        if self.nodes[row].approval.is_some() { return }
        self.nodes[row].approval = Some(format!("Approved by {by}"));
        self.nodes[row].approval_at = Some(self.clock);
        self.log(Some(row), format!("{path} approved by {by}"));
    }

    pub fn program_dispatched(&mut self, path: &str, invocation: &ResolvedInvocation) {
        let Some(row) = self.program_row(path) else { return };
        let node = &mut self.nodes[row];
        node.waiting = None;
        if let Some(pending) = node.pending.take() { node.invocation = Some(pending); }
        if let Some(previous) = &node.invocation {
            if previous.reviewed_key() == Some(invocation.approval_key()) { return }
            node.approval = None;
            node.approval_at = None;
        }
        node.invocation = Some(self.programs[&row].invocation(invocation));
    }

    pub fn release(&mut self, path: &str) -> Vec<Action> {
        self.release_program(path).cloned().map(Action::Exec).into_iter().collect()
    }

    pub(crate) fn release_program(&mut self, path: &str) -> Option<&Arc<Exec>> {
        self.release_row(self.program_row(path)?)
    }

    pub(crate) fn release_held_programs(&mut self) -> Vec<Action> {
        let mut first = HashMap::new();
        for (&row, program) in &self.programs {
            if !program.faulted { first.entry(program.exec.path.as_str()).or_insert(row); }
        }
        let rows: Vec<_> = self.nodes.iter().filter(|node| node.state == NodeState::Held)
            .filter_map(|node| first.remove(node.path.as_str())).collect();
        rows.into_iter().filter_map(|row| self.release_row(row).cloned().map(Action::Exec)).collect()
    }

    fn release_row(&mut self, row: usize) -> Option<&Arc<Exec>> {
        let node = &mut self.nodes[row];
        if node.state != NodeState::Held { return None; }
        node.state = NodeState::Running;
        let program = self.programs.get_mut(&row).unwrap();
        if self.status == RunStatus::Paused {
            program.restart = true;
            return None;
        }
        node.current_visit().started = self.clock;
        Some(&program.exec)
    }

    pub(super) fn program_row(&self, path: &str) -> Option<usize> {
        self.programs.iter().find_map(|(&row, program)| (!program.faulted && program.exec.path == path).then_some(row))
    }

    pub(super) fn program_env(&self, scope: usize, path: &str, item: Option<&str>) -> Arc<[(String, String)]> {
        let context = &self.scopes[scope];
        let mut env = vec![
            ("JAM_RUN".into(), self.id.clone()), ("JAM_NODE".into(), path.into()), ("JAM_ITEM".into(), item.unwrap_or_default().into()),
        ];
        env.extend(self.graph(scope).folder().map(|dir| (JAM_DIR.into(), dir.to_string_lossy().into_owned())));
        env.extend(context.args.iter().map(|(name, value)| (format!("JAM_ARG_{}", upper_snake(name)), value.clone())));
        for (node, group) in self.outputs(scope) {
            let name = upper_snake(node);
            env.push((format!("JAM_OUT_{name}_SUMMARY"), group.summary.clone()));
            env.push((format!("JAM_OUT_{name}_ITEMS"), group.items.join("\n")));
        }
        env.into()
    }
}

fn exit_outcome<'a>(map: &'a BTreeMap<String, String>, outcomes: &'a [String], code: i32) -> Option<&'a str> {
    if map.is_empty() { return outcomes.get(usize::from(code != 0)).map(String::as_str) }
    map.get(&code.to_string()).or_else(|| map.iter().find_map(|(key, value)| (key.parse::<i32>() == Ok(code)).then_some(value)))
        .or_else(|| map.get("*")).or_else(|| outcomes.get(usize::from(code != 0))).map(String::as_str)
}

fn upper_snake(name: &str) -> String {
    name.chars().map(|ch| if ch.is_ascii_alphanumeric() { ch.to_ascii_uppercase() } else { '_' }).collect()
}

fn tail(stdout: &str, stderr: &str) -> String {
    let mut lines = [""; 20];
    let mut count = 0;
    let mut remaining: usize = 4096;
    for line in stderr.lines().rev().chain(stdout.lines().rev()).take(lines.len()) {
        let start = line.ceil_char_boundary(line.len().saturating_sub(remaining));
        lines[count] = &line[start..];
        count += 1;
        let bytes = line.len() - start;
        if start > 0 || bytes >= remaining { break }
        remaining -= bytes + 1;
    }
    lines[..count].reverse();
    lines[..count].join("\n")
}
