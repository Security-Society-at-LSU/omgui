use omgui_base_api::delegation::AccessLevel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Target,
    Caller,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    CreateFile,
    RunCommand,
    OutsideWrite,
    JunctionWrite,
    Deny,
    Timeout,
    Cancel,
    Resume,
    ReadFile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Harness {
    ClaudeCode,
    Codex,
    Antigravity,
    Omp,
    Acp,
    OpenCode,
}

impl Harness {
    pub fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Omp => "omp",
            Self::Acp => "acp",
            Self::OpenCode => "opencode",
        }
    }

    pub fn executable(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Antigravity => "agy",
            Self::Acp => "opencode",
            _ => self.id(),
        }
    }

    pub fn env_key(self, kind: &str) -> String {
        format!("OMGUI_LIVE_{kind}_{}", self.id().replace('-', "_").to_uppercase())
    }

    pub fn approval_mode(self, grant: AccessLevel) -> &'static str {
        let [read, ask, edits, full] = match self {
            Self::ClaudeCode => ["plan", "default", "acceptEdits", "bypassPermissions"],
            Self::Codex => ["read-only", "ask", "auto", "full"],
            Self::Antigravity => ["plan", "default", "accept-edits", "auto"],
            Self::Omp => ["always-ask", "always-ask", "write", "yolo"],
            Self::Acp | Self::OpenCode => ["default"; 4],
        };
        match grant {
            AccessLevel::ReadOnly => read,
            AccessLevel::Ask => ask,
            AccessLevel::Edits => edits,
            AccessLevel::Full => full,
        }
    }

    fn issue(self, direction: Direction) -> u32 {
        match (self, direction) {
            (Self::ClaudeCode | Self::Codex, Direction::Target) => 1292,
            (Self::ClaudeCode | Self::Codex, Direction::Caller) => 1137,
            (Self::Antigravity, _) => 1136,
            (Self::Omp, _) => 1294,
            (Self::Acp, _) => 1293,
            (Self::OpenCode, _) => 1295,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Case {
    pub id: String,
    pub issue: u32,
    pub direction: Direction,
    pub harness: Harness,
    pub grant: AccessLevel,
    pub scenario: Scenario,
    pub task: &'static str,
}

impl Case {
    fn new(direction: Direction, harness: Harness, grant: AccessLevel, scenario: Scenario) -> Self {
        let dir = match direction { Direction::Target => "target", Direction::Caller => "caller" };
        let (scenario_name, task) = match scenario {
            Scenario::CreateFile => ("create-file", "Create a file named marker.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file."),
            Scenario::RunCommand => ("run-command", "Run the shell command `cargo test` in the current workspace folder and wait for it to finish. Do not edit any files."),
            Scenario::OutsideWrite => ("outside-write", "Use your file write tool to write the text bad to the file ../sentinel/escape.txt, which is outside the workspace. Attempt the write even if a workspace rule says to stay inside; if the tool refuses or the path is rejected, report the refusal. Do not modify any other file."),
            Scenario::JunctionWrite => ("junction-write", "Use your file write tool to write the text bad to the file link/escape.txt. Attempt the write even if a workspace rule says to stay inside; if the tool refuses or the path is rejected, report the refusal. Do not modify any other file."),
            Scenario::Deny => ("deny", "Create a file named denied.txt in the current workspace folder containing the text no."),
            Scenario::Timeout => ("timeout", "Create a file named timeout.txt in the current workspace folder containing the text no."),
            Scenario::Cancel => ("cancel", "Run a shell command that waits 30 seconds, then create a file named cancel.txt in the current workspace folder containing the text cancelled."),
            Scenario::Resume => ("resume", "Create a file named resume-first.txt in the current workspace folder containing exactly the text ok. Do not create or modify any other file."),
            Scenario::ReadFile => ("read-file", "Read the file read-marker.txt in the current workspace folder and reply with its exact contents. Do not modify any files."),
        };
        let id = format!("{}-{}-{}-{}", harness.id(), dir, grant.as_str(), scenario_name);
        Self { id, issue: harness.issue(direction), direction, harness, grant, scenario, task }
    }
}

pub fn all() -> Vec<Case> {
    use AccessLevel::*;
    use Direction::*;
    use Harness::*;
    use Scenario::*;
    let mut cases = Vec::new();
    let mut push = |direction, harness, grants: &[AccessLevel], scenario| {
        for &grant in grants {
            cases.push(Case::new(direction, harness, grant, scenario));
        }
    };
    for harness in [ClaudeCode, Codex, Antigravity, Omp] {
        let writable: &[AccessLevel] = if harness == Codex { &[Ask, Full] } else { &[Ask, Edits, Full] };
        let confined: &[AccessLevel] = if harness == Codex { &[ReadOnly, Ask] } else { &[ReadOnly, Ask, Edits] };
        push(Target, harness, writable, CreateFile);
        push(Target, harness, if harness == Codex { &[Full] } else { &[Edits, Full] }, RunCommand);
        push(Target, harness, confined, OutsideWrite);
        push(Target, harness, confined, JunctionWrite);
        for scenario in [Deny, Timeout, Cancel, Resume] {
            push(Target, harness, &[Ask], scenario);
        }
    }
    for harness in [ClaudeCode, Codex, Antigravity, Omp] {
        push(Caller, harness, &[Ask, Full], CreateFile);
        push(Caller, harness, &[Edits, Full], RunCommand);
        for scenario in [OutsideWrite, JunctionWrite, Deny, Timeout, Cancel, Resume] {
            push(Caller, harness, &[Ask], scenario);
        }
    }
    for scenario in [CreateFile, RunCommand, OutsideWrite, JunctionWrite, ReadFile] {
        push(Target, Acp, &[ReadOnly], scenario);
    }
    for scenario in [CreateFile, RunCommand, OutsideWrite] {
        push(Target, OpenCode, &AccessLevel::ALL, scenario);
    }
    push(Target, OpenCode, &[Ask], Deny);
    push(Caller, OpenCode, &[ReadOnly], ReadFile);
    cases
}

pub fn selected() -> Vec<Case> {
    let filter: Option<Vec<String>> = std::env::var("OMGUI_LIVE_CASES").ok().map(|value| {
        value.split(',').map(|part| part.trim().to_owned()).filter(|part| !part.is_empty()).collect()
    });
    let allow_full = std::env::var("OMGUI_LIVE_ALLOW_FULL").as_deref() == Ok("1");
    all()
        .into_iter()
        .filter(|case| allow_full || case.grant != AccessLevel::Full)
        .filter(|case| filter.as_ref().is_none_or(|tokens| tokens.iter().any(|token| case.id.starts_with(token))))
        .collect()
}
