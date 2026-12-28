use crate::platform::{POWERSHELL, aliased, links, program_name, short_names};
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_runtime::SessionConfig;
use serde_json::Value as Json;
use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};

const DEFAULT_COMMANDS: &[&str] = &[
    "cargo build",
    "cargo test",
    "cargo check",
    "cargo clippy",
    "cargo fmt",
    "npm run *",
    "npm test",
    "npx vitest",
    "npx jest",
    "npx eslint",
    "npx tsc",
    "git status",
    "git diff",
    "git log",
    "git show",
    "git grep",
    "git ls-files",
    "git blame",
];

const GIT_DENIED: &[&str] = &[
    "--output",
    "--ext-diff",
    "--open-files-in-pager",
    "--no-index",
    "--textconv",
    "--config-env",
    "--contents",
];

const GIT_READ_ONLY: &[&str] = &["status", "diff", "log", "show", "grep", "ls-files", "blame"];

const NPX_RUNNERS: &[&str] = &["vitest", "jest", "eslint", "tsc"];

use omgui_acp::agent::{Decision, PolicyRequest};

pub const BREAKOUT_CHARS: &[char] = &[';', '&', '|', '<', '>', '`', '$', '(', ')', '{', '}', '\n', '\r', '%', '@', '#'];
pub const SUSPICIOUS_CHARS: &[char] = &['*', '?', '['];

#[derive(Clone, Debug)]
struct Token {
    text: String,
    quote: Option<char>,
}

#[derive(Clone, Debug)]
struct Rule {
    program: String,
    rest: Vec<String>,
}

impl Rule {
    fn new(pattern: &str) -> Option<Self> {
        let mut words = tokens(pattern)?.into_iter();
        let program = program(&words.next()?.text)?;
        let rest = words.map(|word| word.text).collect::<Vec<_>>();
        (!rest.is_empty()).then_some(Self { program, rest })
    }

    fn matches(&self, program: &str, tail: &[Token]) -> bool {
        self.program == program && self.rest.len() <= tail.len()
            && self.rest.iter().zip(tail).all(|(part, token)| part == "*" || *part == token.text)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Policy {
    access: Option<AccessLevel>,
    armed: bool,
    rules: Vec<Rule>,
}

impl Policy {
    pub(crate) fn before_setup(config: &SessionConfig) -> Self {
        Self { access: config.delegated_access.filter(|access| *access == AccessLevel::ReadOnly), ..Self::default() }
    }

    pub(crate) fn is_read_only(&self) -> bool { self.access == Some(AccessLevel::ReadOnly) }

    pub(crate) fn unverified_request(&self) -> Decision {
        if self.is_read_only() {
            Decision::Deny { rule: "read-only-session", reason: "read-only requests need an established session in default mode" }
        } else {
            Decision::AskUser
        }
    }

    pub(crate) fn for_config(config: &SessionConfig) -> Self {
        Self {
            access: config.delegated_access.filter(|access| *access != AccessLevel::Ask),
            armed: true,
            rules: if config.delegated_access == Some(AccessLevel::Full) {
                command_rules(config.delegated_commands.as_deref()).map(|(_, rule)| rule).collect()
            } else { Vec::new() },
        }
    }

    pub(crate) fn classify(&self, root: &Path, request: &PolicyRequest<'_>) -> Decision {
        let Some(access) = self.access else { return Decision::AskUser };
        let name = request.name.unwrap_or_default();
        if access == AccessLevel::ReadOnly {
            if !self.armed { return self.unverified_request(); }
            if name != "read_file" {
                return Decision::Deny { rule: "read-only-tool", reason: "read-only children can only request file reads" };
            }
        }
        match name {
            "read_file" | "write_file" | "edit_file" => {
                let (rule, reason) = if name == "read_file" {
                    ("workspace-read", "read inside the workspace")
                } else {
                    ("workspace-write", "write inside the workspace")
                };
                self.file(root, request).map_or(Decision::AskUser, |()| Decision::Approve { rule, reason: reason.to_owned() })
            }
            "run_command" if access == AccessLevel::Full && self.allowed_command(request).is_some() => {
                Decision::Approve { rule: "allow-list", reason: "command matches the delegated allow list".to_owned() }
            }
            _ => Decision::AskUser,
        }
    }

    fn file(&self, root: &Path, request: &PolicyRequest<'_>) -> Option<()> {
        let raw = Path::new(request.args?.get("Path")?.as_str()?);
        let target = resolve_inside(root, raw)?;
        if protected(&target, root) || aliased(raw) || aliased(&target) || short_names(&target) || hard_linked(&target) {
            return None;
        }
        if let Some(locations) = request.locations.filter(|locations| !locations.is_null()) {
            for location in locations.as_array()? {
                let path = location.get("path")?.as_str()?;
                if resolve_inside(root, Path::new(path))? != target {
                    return None;
                }
            }
        }
        Some(())
    }

    fn allowed_command(&self, request: &PolicyRequest<'_>) -> Option<()> {
        let args = request.args?;
        if args.get("IsDaemon") == Some(&Json::Bool(true)) || args.get("BypassSandbox") == Some(&Json::Bool(true)) {
            return None;
        }
        let tokens = tokens(args.get("CommandLine")?.as_str()?)?;
        let (first, tail) = tokens.split_first()?;
        let executable = program(&first.text)?;
        let exempt = grep_pattern(&tokens, &executable).ok()?;
        for (index, token) in tokens.iter().enumerate() {
            if token.quote == Some('\'') && token.text.starts_with('-') {
                return None;
            }
            if Some(index) != exempt && suspicious(&token.text) {
                return None;
            }
        }
        (!dangerous(&tokens, &executable) && self.rules.iter().any(|rule| rule.matches(&executable, tail))).then_some(())
    }
}

fn program(token: &str) -> Option<String> {
    if token.is_empty() || token.contains('/') || token.contains('\\') {
        return None;
    }
    if token.len() >= 2 && token.as_bytes()[0].is_ascii_alphabetic() && token.as_bytes()[1] == b':' {
        return None;
    }
    let mut name = program_name(token);
    for suffix in [".exe", ".cmd", ".bat", ".ps1"] {
        if name.len() > suffix.len() && name.as_bytes()[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes()) {
            name.truncate(name.len() - suffix.len());
            break;
        }
    }
    Some(name)
}

fn breakout(c: char) -> bool {
    BREAKOUT_CHARS.contains(&c)
}

const GIT_GREP_SWITCHES: &[&str] = &[
    "-n", "-i", "-w", "-F", "-E", "-P", "-l", "-c", "-I", "-h", "-H",
    "--line-number", "--ignore-case", "--word-regexp", "--fixed-strings",
    "--extended-regexp", "--perl-regexp", "--files-with-matches", "--count",
];

fn grep_pattern(tokens: &[Token], program: &str) -> Result<Option<usize>, ()> {
    if program != "git" || tokens.get(1).is_none_or(|token| token.text != "grep") {
        return Ok(None);
    }
    let mut index = 2;
    while let Some(token) = tokens.get(index) {
        let at = match token.text.as_str() {
            "-e" => index + 1,
            text if GIT_GREP_SWITCHES.contains(&text) => { index += 1; continue; }
            text if text.starts_with('-') => return Ok(None),
            _ => index,
        };
        let Some(pattern) = tokens.get(at) else { return Ok(None) };
        return if grep_literal(pattern) {
            Ok(Some(at))
        } else if pattern.quote == Some('\'') {
            Err(())
        } else {
            Ok(None)
        };
    }
    Ok(None)
}

fn grep_literal(token: &Token) -> bool {
    let forbidden = |c: char| matches!(c, '"' | '\\' | '`' | '&' | '|' | '<' | '>' | '^' | '%' | '!')
        || c < '\u{20}'
        || (token.quote == Some('"') && !quotable(c) && (breakout(c) || SUSPICIOUS_CHARS.contains(&c)));
    token.quote.is_some()
        && !token.text.is_empty()
        && !token.text.starts_with('-')
        && !token.text.contains(" -")
        && !token.text.chars().any(forbidden)
}

fn quotable(c: char) -> bool {
    matches!(c, '(' | ')' | '{' | '}')
}

fn suspicious(token: &str) -> bool {
    (token.starts_with('-') && token.contains(':'))
        || token.eq_ignore_ascii_case("-enc")
        || token.eq_ignore_ascii_case("-encodedcommand")
        || token.starts_with(['~', '='])
        || token.contains("=~")
        || token.contains(":~")
        || token.chars().any(|c| breakout(c) || SUSPICIOUS_CHARS.contains(&c) || lookalike(c))
}

fn lookalike(c: char) -> bool {
    matches!(c, '\u{2018}'..='\u{201B}' | '\u{201C}'..='\u{201E}' | '\u{2013}' | '\u{2014}' | '\u{2015}')
}

fn command_rules(commands: Option<&[String]>) -> impl Iterator<Item = (&str, Rule)> {
    DEFAULT_COMMANDS.iter().copied().filter(move |_| commands.is_none())
        .chain(commands.into_iter().flatten().map(String::as_str))
        .filter_map(|command| Rule::new(command).map(|rule| (command, rule)))
}

pub fn append_delegated_tool_rules(prompt: &mut String, access: AccessLevel, commands: Option<&[String]>) {
    prompt.push_str("\n\nAntigravity tool rules:\n\
        - Stay inside the workspace. Use the file viewer to read, `git ls-files` to list, and `git grep -n` to search. Avoid PowerShell cmdlets, `find`, `dir`, and `findstr` for these tasks.\n\
        - Search for plain words with `git grep -n -F <word>` and avoid regular expressions. If the text has spaces, parentheses or braces, put all of it in one pair of double quotes, like `git grep -n -F \"fn name(\"`. Everywhere else, keep these characters out of commands: ");
    let forbidden: Vec<String> = BREAKOUT_CHARS.iter().chain(SUSPICIOUS_CHARS).map(|c| format!("`{}`", c.escape_default())).collect();
    prompt.push_str(&forbidden.join(" "));
    prompt.push_str(".\n- Run one command at a time, without pipes, chaining, or redirection.");
    if access != AccessLevel::Full { return; }

    prompt.push_str("\n- Full access command allow list (normal path and argument checks still apply):");
    let mut any = false;
    for (command, _) in command_rules(commands) {
        use std::fmt::Write as _;
        let _ = write!(prompt, "\n  - {command:?}");
        any = true;
    }
    if !any { prompt.push_str(" none."); }
    prompt.push_str("\n- Commands outside this list wait for the user's approval.");
}

fn tokens(line: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut current: Option<Token> = None;
    let mut quote = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if lookalike(c) || (!matches!(c, ' ' | '\t') && (c.is_whitespace() || c.is_control())) {
            return None;
        }
        if quote.is_none() && c.is_whitespace() {
            tokens.extend(current.take());
            continue;
        }
        let word = current.get_or_insert_with(|| Token { text: String::new(), quote: matches!(c, '\'' | '"').then_some(c) });
        match quote {
            Some('\'') if POWERSHELL && c == '\'' && chars.next_if_eq(&'\'').is_some() => word.text.push(c),
            Some(open) if c == open => {
                if word.text.ends_with('\\') || chars.peek().is_some_and(|next| !next.is_whitespace()) {
                    return None;
                }
                quote = None;
            }
            Some('\'') if c == '"' => return None,
            Some('\'') => word.text.push(c),
            None if matches!(c, '\'' | '"') => {
                if word.text.contains(',') { return None; }
                quote = Some(c);
            }
            None if c == ',' && (word.text.is_empty() || chars.peek().is_none_or(|next| next.is_whitespace())) => return None,
            _ if c == '\\' && !POWERSHELL => return None,
            _ if breakout(c) && !(quote.is_some() && quotable(c)) => return None,
            _ => word.text.push(c),
        }
    }
    tokens.extend(current);
    quote.is_none().then_some(tokens)
}

fn flag_name(token: &str) -> &str {
    token.split_once('=').map_or(token, |(name, _)| name)
}

fn dangerous(tokens: &[Token], program: &str) -> bool {
    let any = |pred: &dyn Fn(&str) -> bool| tokens.iter().any(|token| pred(&token.text));
    match program {
        "cargo" => {
            tokens.get(1).is_some_and(|toolchain| toolchain.text.starts_with('+'))
                || any(&|token| {
                    token.starts_with("-Z")
                        || matches!(flag_name(token), "--config" | "--manifest-path" | "--target-dir" | "--artifact-dir" | "--out-dir")
                })
        }
        "git" => {
            tokens.get(1).map(|token| token.text.as_str()).is_none_or(|sub| sub.starts_with('-') || !GIT_READ_ONLY.contains(&sub))
                || any(&|token| token == "-o" || token == "-O" || token.starts_with("-c") || denied_long(token))
                || tokens.get(1..).is_some_and(|rest| rest.iter().any(|token| operand_unsafe(&token.text)))
        }
        "npx" => {
            tokens.get(1).is_none_or(|runner| !NPX_RUNNERS.contains(&runner.text.as_str()))
                || any(&|token| {
                    matches!(token, "-y" | "--yes" | "-p" | "--package" | "-c" | "--call") || token.starts_with("--package=")
                })
        }
        "npm" => any(&|token| {
            matches!(token, "-g" | "--global") || matches!(flag_name(token), "--prefix" | "--userconfig" | "--globalconfig")
        }),
        _ => false,
    }
}

fn denied_long(token: &str) -> bool {
    let name = flag_name(token);
    name.starts_with("--") && name.len() >= 4 && GIT_DENIED.iter().any(|denied| denied.starts_with(name))
}

fn operand_unsafe(token: &str) -> bool {
    let value = if let Some(rest) = token.strip_prefix("--") {
        match rest.split_once('=') {
            Some((_, value)) => value,
            None => return false,
        }
    } else if token.starts_with('-') {
        return false;
    } else {
        token
    };
    value.starts_with('/')
        || value.starts_with('\\')
        || (value.len() >= 2 && value.as_bytes()[0].is_ascii_alphabetic() && value.as_bytes()[1] == b':')
        || value.split(['/', '\\']).any(|part| part == "..")
}

fn resolve_inside(root: &Path, path: &Path) -> Option<PathBuf> {
    if remote(path) || !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let mut missing: Vec<&OsStr> = Vec::new();
    let mut existing = path;
    let real = loop {
        match omgui_exec::paths::canonicalize(existing) {
            Ok(real) => break real,
            Err(err) if err.kind() == io::ErrorKind::NotFound && std::fs::symlink_metadata(existing).is_err() => {
                missing.push(existing.file_name()?);
                existing = existing.parent()?;
            }
            Err(_) => return None,
        }
    };
    let mut target = real;
    target.extend(missing.into_iter().rev());
    target.starts_with(root).then_some(target)
}

fn protected(target: &Path, root: &Path) -> bool {
    let Ok(relative) = target.strip_prefix(root) else { return true };
    relative.components().any(|component| matches!(component, Component::Normal(name)
        if name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".agents")))
}

fn remote(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    let Some(rest) = text.strip_prefix("\\\\") else { return false };
    let Some(inner) = rest.strip_prefix("?\\") else { return true };
    let bytes = inner.as_bytes();
    !(bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\')
}

fn hard_linked(target: &Path) -> bool {
    match std::fs::metadata(target) {
        Ok(meta) if meta.is_file() => links(target, &meta) > 1,
        _ => false,
    }
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
