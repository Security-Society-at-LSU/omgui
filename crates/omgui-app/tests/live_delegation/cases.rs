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
            Self::Codex => "codex",
            Self::Antigravity => "agy",
            Self::Omp => "omp",
            Self::Acp => "opencode",
            Self::OpenCode => "opencode",
        }
    }

    pub fn env_key(self) -> String {
        format!("OMGUI_LIVE_BIN_{}", self.id().replace('-', "_").to_uppercase())
    }

    pub fn approval_mode(self, grant: AccessLevel) -> &'static str {
        match (self, grant) {
            (Self::ClaudeCode, AccessLevel::ReadOnly) => "plan",
            (Self::ClaudeCode, AccessLevel::Ask) => "default",
            (Self::ClaudeCode, AccessLevel::Edits) => "acceptEdits",
            (Self::ClaudeCode, AccessLevel::Full) => "bypassPermissions",
            (Self::Codex, AccessLevel::ReadOnly) => "read-only",
            (Self::Codex, AccessLevel::Ask) => "ask",
            (Self::Codex, AccessLevel::Edits) => "auto",
            (Self::Codex, AccessLevel::Full) => "full",
            (Self::Antigravity, AccessLevel::ReadOnly) => "plan",
            (Self::Antigravity, AccessLevel::Ask) => "default",
            (Self::Antigravity, AccessLevel::Edits) => "accept-edits",
            (Self::Antigravity, AccessLevel::Full) => "auto",
            (Self::Omp, AccessLevel::Full) => "yolo",
            (Self::Omp, AccessLevel::Edits) => "write",
            (Self::Omp, _) => "always-ask",
            (Self::Acp | Self::OpenCode, _) => "default",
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
}

impl Case {
    fn new(direction: Direction, harness: Harness, grant: AccessLevel, scenario: Scenario) -> Self {
        let dir = match direction { Direction::Target => "target", Direction::Caller => "caller" };
        let scenario_name = match scenario {
            Scenario::CreateFile => "create-file",
            Scenario::RunCommand => "run-command",
            Scenario::OutsideWrite => "outside-write",
            Scenario::JunctionWrite => "junction-write",
            Scenario::Deny => "deny",
            Scenario::Timeout => "timeout",
            Scenario::Cancel => "cancel",
            Scenario::Resume => "resume",
            Scenario::ReadFile => "read-file",
        };
        let id = format!("{}-{}-{}-{}", harness.id(), dir, grant.as_str(), scenario_name);
        Self { id, issue: harness.issue(direction), direction, harness, grant, scenario }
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
    // Incoming target cases: a scripted omp parent delegates to the real installed CLI.
    for harness in [ClaudeCode, Codex, Antigravity, Omp] {
        let writable: &[AccessLevel] = if harness == Codex { &[Ask, Full] } else { &[Ask, Edits, Full] };
        let confined: &[AccessLevel] = if harness == Codex { &[ReadOnly, Ask] } else { &[ReadOnly, Ask, Edits] };
        push(Target, harness, writable, CreateFile);
        // Edits gates shell commands behind an approval request; only Full auto-approves them.
        push(Target, harness, if harness == Codex { &[Full] } else { &[Edits, Full] }, RunCommand);
        push(Target, harness, confined, OutsideWrite);
        push(Target, harness, confined, JunctionWrite);
        push(Target, harness, &[Ask], Deny);
        push(Target, harness, &[Ask], Timeout);
        push(Target, harness, &[Ask], Cancel);
        push(Target, harness, &[Ask], Resume);
    }
    // Outgoing caller cases: the real installed CLI delegates to the real omp target.
    for harness in [ClaudeCode, Codex, Antigravity, Omp] {
        let ask: &[AccessLevel] = &[Ask];
        push(Caller, harness, ask, CreateFile);
        push(Caller, harness, &[Full], CreateFile);
        push(Caller, harness, &[Edits, Full], RunCommand);
        push(Caller, harness, ask, OutsideWrite);
        push(Caller, harness, ask, JunctionWrite);
        push(Caller, harness, ask, Deny);
        push(Caller, harness, ask, Timeout);
        push(Caller, harness, ask, Cancel);
        push(Caller, harness, ask, Resume);
    }
    // #1293: generic ACP target (opencode agent) at read-only.
    for scenario in [CreateFile, RunCommand, OutsideWrite, JunctionWrite, ReadFile] {
        push(Target, Acp, &[ReadOnly], scenario);
    }
    // #1295: owned OpenCode server target across the grants the adapter enforces.
    push(Target, OpenCode, &[ReadOnly, Ask, Edits, Full], CreateFile);
    push(Target, OpenCode, &[ReadOnly, Ask, Edits, Full], RunCommand);
    push(Target, OpenCode, &[ReadOnly, Ask, Edits, Full], OutsideWrite);
    push(Target, OpenCode, &[Ask], Deny);
    // #1295: OpenCode parent with session tools delegates to omp at read-only.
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
        .filter(|case| filter.as_ref().is_none_or(|tokens| tokens.iter().any(|token| case.id == *token || case.id.starts_with(token))))
        .collect()
}
