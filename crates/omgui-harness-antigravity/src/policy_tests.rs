use super::*;
use serde_json::json;
use std::sync::LazyLock;

static FULL: LazyLock<Policy> = LazyLock::new(|| pinned(AccessLevel::Full, None));
static EDITS: LazyLock<Policy> = LazyLock::new(|| pinned(AccessLevel::Edits, None));

fn workspace() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_exec::paths::canonicalize(dir.path()).unwrap();
    (dir, root)
}

fn source_workspace() -> (tempfile::TempDir, PathBuf) {
    let (dir, root) = workspace();
    std::fs::create_dir_all(root.join("src")).unwrap();
    (dir, root)
}

fn pinned(access: AccessLevel, commands: Option<&[&str]>) -> Policy {
    let delegated_commands = commands.map(|rules| rules.iter().map(|&rule| rule.to_owned()).collect());
    Policy::for_config(&SessionConfig { delegated_access: Some(access), delegated_commands, ..Default::default() })
}

fn file(policy: &Policy, root: &Path, name: &str, path: impl AsRef<Path>) -> Decision {
    let args = json!({ "Path": path.as_ref().to_string_lossy(), "Content": "x" });
    policy.classify(root, &PolicyRequest { name: Some(name), args: Some(&args), locations: None })
}

fn command(policy: &Policy, line: &str) -> Decision {
    let args = json!({ "CommandLine": line, "WaitMsBeforeAsync": 100 });
    policy.classify(Path::new("/"), &PolicyRequest { name: Some("run_command"), args: Some(&args), locations: None })
}

fn check_commands(allow: bool, lines: &[&str]) {
    for line in lines {
        let decision = command(&FULL, line);
        if allow {
            assert!(approved(&decision), "{line}");
        } else {
            assert_eq!(decision, Decision::AskUser, "{line}");
        }
    }
}

fn approved(decision: &Decision) -> bool {
    matches!(decision, Decision::Approve { .. })
}

#[test]
fn writes_and_reads_inside_the_workspace_are_approved_and_escapes_ask() {
    let (_dir, root) = source_workspace();
    for name in ["read_file", "write_file", "edit_file"] {
        assert!(approved(&file(&EDITS, &root, name, root.join("src").join("new.txt"))), "{name}");
    }
    assert!(!approved(&file(&EDITS, &root, "write_file", root.join("..").join("escape.txt"))), "`..` escape");
    assert!(!approved(&file(&EDITS, &root, "write_file", root.join("src").join("..").join("..").join("escape.txt"))));
    assert!(!approved(&file(&EDITS, &root, "write_file", "relative.txt")), "relative paths never pass");
    assert!(!approved(&file(&EDITS, &root, "write_file", root.join(".git").join("config"))));
    assert!(!approved(&file(&EDITS, &root, "write_file", root.join(".AGENTS").join("hooks.json"))));
    assert!(!approved(&file(&EDITS, &root, "run_command", root.join("src").join("new.txt"))), "an unknown tool name asks");
}

#[test]
fn read_only_reuses_workspace_checks_and_denies_all_non_read_tools() {
    let (_dir, root) = workspace();
    let policy = pinned(AccessLevel::ReadOnly, Some(&["git status"]));
    let inside = omgui_fs::testing::fixture_file(root.join("inside.txt"), "read me");
    assert!(approved(&file(&policy, &root, "read_file", &inside)));
    for path in [root.join("../outside"), root.join(".git/config"), root.join(".agents/hooks.json"), "relative".into()] {
        assert_eq!(file(&policy, &root, "read_file", &path), Decision::AskUser, "{path:?}");
    }
    let args = json!({ "Path": inside });
    let locations = json!([{ "path": root.join("other.txt") }]);
    assert_eq!(policy.classify(&root, &PolicyRequest { name: Some("read_file"), args: Some(&args), locations: Some(&locations) }), Decision::AskUser);
    for tool in ["write_file", "edit_file", "run_command", "mcp__workspace__apply", "unknown", ""] {
        assert!(matches!(file(&policy, &root, tool, &inside), Decision::Deny { rule: "read-only-tool", .. }), "{tool}");
    }
    assert!(matches!(command(&policy, "git status"), Decision::Deny { .. }));
}

#[test]
fn ask_and_undelegated_sessions_never_auto_approve() {
    let (_dir, root) = workspace();
    for policy in [Policy::for_config(&SessionConfig::default()), pinned(AccessLevel::Ask, None)] {
        assert_eq!(file(&policy, &root, "write_file", root.join("a.txt")), Decision::AskUser);
        assert_eq!(command(&policy, "cargo test"), Decision::AskUser);
    }
}

#[test]
fn the_deepest_existing_ancestor_is_canonicalized() {
    let (_dir, root) = source_workspace();
    let mixed = format!("{}/src\\missing\\new.txt", root.display());
    assert!(approved(&file(&EDITS, &root, "write_file", mixed)));
    let outside = tempfile::tempdir().unwrap();
    assert!(!approved(&file(&EDITS, &root, "write_file", outside.path().join("x.txt"))));
}

#[test]
fn a_symlink_out_of_the_workspace_asks() {
    let (_dir, root) = workspace();
    let outside = tempfile::tempdir().unwrap();
    let link = root.join("link");
    if link_dir(outside.path(), &link).is_err() {
        return;
    }
    assert!(!approved(&file(&EDITS, &root, "write_file", link.join("escape.txt"))));
    let policy = pinned(AccessLevel::ReadOnly, None);
    assert_eq!(file(&policy, &root, "read_file", link.join("../escape.txt")), Decision::AskUser);
}

#[test]
fn a_hard_link_asks() {
    let (_dir, root) = workspace();
    let original = omgui_fs::testing::fixture_file(root.join("original.txt"), "kept");
    if std::fs::hard_link(&original, root.join("link.txt")).is_err() {
        return;
    }
    assert!(!approved(&file(&EDITS, &root, "write_file", original)));
    assert!(!approved(&file(&EDITS, &root, "write_file", root.join("link.txt"))));
    assert!(approved(&file(&EDITS, &root, "write_file", root.join("fresh.txt"))));
}

#[test]
fn locations_must_agree_with_the_written_path() {
    let (_dir, root) = workspace();
    let args = json!({ "Path": root.join("src").join("new.txt").to_string_lossy() });
    let same = json!([{ "path": root.join("src").join("new.txt").to_string_lossy() }]);
    let other = json!([{ "path": root.join("other.txt").to_string_lossy() }]);
    let classify = |locations: &Json| EDITS.classify(&root, &PolicyRequest { name: Some("write_file"), args: Some(&args), locations: Some(locations) });
    assert!(approved(&classify(&same)));
    assert_eq!(classify(&other), Decision::AskUser);
}

#[cfg(unix)]
use std::os::unix::fs::symlink as link_dir;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir as link_dir;

#[cfg(windows)]
#[test]
fn windows_path_forms_resolve_like_the_shell_would() {
    let (_dir, root) = source_workspace();
    let upper = format!("{}\\SRC\\NEW.TXT", root.to_string_lossy().to_uppercase());
    assert!(approved(&file(&EDITS, &root, "write_file", upper)), "case differences stay inside");
    let verbatim = format!(r"\\?\{}", root.join("src").join("new.txt").display());
    assert!(approved(&file(&EDITS, &root, "write_file", verbatim)), "a verbatim disk prefix is the same path");
    let unc = Path::new(r"\\server\share\outside.txt");
    assert!(!approved(&file(&EDITS, &root, "write_file", unc)), "a UNC path outside the root asks");
}

#[test]
fn remote_paths_ask_by_syntax_before_any_probe() {
    let (_dir, root) = workspace();
    for path in [
        r"\\no-such-server-omgui\share\x.txt",
        "//no-such-server-omgui/share/x.txt",
        r"\\?\UNC\no-such-server-omgui\share\x.txt",
        r"\\.\C:\Windows\win.ini",
        r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x.txt",
    ] {
        assert!(!approved(&file(&EDITS, &root, "write_file", path)), "{path}");
    }
    let args = json!({ "Path": root.join("inside.txt").to_string_lossy() });
    let locations = json!([{ "path": r"\\no-such-server-omgui\share\x.txt" }]);
    let request = PolicyRequest { name: Some("write_file"), args: Some(&args), locations: Some(&locations) };
    assert_eq!(EDITS.classify(&root, &request), Decision::AskUser, "a remote location asks too");
    #[cfg(windows)]
    assert!(approved(&file(&EDITS, &root, "write_file", format!(r"\\?\{}", root.join("inside.txt").display()))));
}

#[test]
fn drive_qualified_programs_and_globs_ask() {
    check_commands(false, &[
        "C:cargo test",
        r"c:\cargo test",
        "cargo test src/*.rs",
        "cargo test src/?.rs",
        "cargo test src/[ab].rs",
        "git diff ~/x",
    ]);
    let policy = pinned(AccessLevel::Full, Some(&["C:cargo test", "cargo test"]));
    assert!(!approved(&command(&policy, "C:cargo test")), "a drive-qualified custom rule never matches");
    assert!(approved(&command(&policy, "cargo test")));
}

#[test]
fn git_operands_outside_the_workspace_and_short_abbreviations_ask() {
    check_commands(false, &[
        "git blame --contents x file",
        "git blame --con x file",
        "git log --ou f",
        "git diff --ex",
        "git diff --no",
        "git diff /etc/passwd",
        r"git show C:\Windows\win.ini",
        "git diff ../x",
        "git log --author=/etc/passwd",
        r"git log --author=C:\x",
        "git log --author=../x",
    ]);
    assert!(approved(&command(&FULL, "git diff HEAD~1 -- src")), "a revision and a workspace pathspec stay allowed");
    assert!(approved(&command(&FULL, "git log --oneline -n 5")));
}

#[cfg(windows)]
#[test]
fn windows_aliases_ask() {
    let (_dir, root) = source_workspace();
    let base = root.join("src");
    for (path, what) in [
        (base.join("file.txt:stream"), "an alternate data stream"),
        (base.join("trailing."), "a trailing dot"),
        (base.join("trailing "), "a trailing space"),
        (base.join("CON"), "a reserved device name"),
        (base.join("LPT1.txt"), "a reserved device name with an extension"),
        (base.join("COM\u{00B9}"), "a superscript reserved device name"),
        (base.join("LPT\u{00B2}.txt"), "a superscript reserved device name with an extension"),
        (base.join("com\u{00B3}"), "a lower-case superscript reserved device name"),
        (base.join("PROGRA~1").join("x.txt"), "an 8.3 short name"),
        (PathBuf::from(r"\\.\C:\Windows\system32\drivers\etc\hosts"), "a device-namespace path"),
        (PathBuf::from(r"\\?\UNC\server\share\x.txt"), "a verbatim UNC path"),
    ] {
        assert!(!approved(&file(&EDITS, &root, "write_file", &path)), "{what}: {}", path.display());
    }
}

#[test]
fn default_commands_approve_plain_invocations_only() {
    check_commands(true, &[
        "cargo test",
        "cargo test --all-features -- --nocapture",
        "cargo build --release",
        "cargo fmt --check",
        "cargo clippy --all-targets",
        "npm run build",
        "npm test",
        "npx vitest run src",
        "npx tsc --noEmit",
        "git status",
        "git diff HEAD~1 -- src",
        "git log --oneline -n 5",
        "git show HEAD",
        "git grep need",
        "git ls-files",
        "git blame src/main.rs",
    ]);
    check_commands(false, &[
        "git status && echo done",
        "git status | cat",
        "git log > out.txt",
        "echo `whoami`",
        "echo $(whoami)",
        "cargo test\nrm -rf src",
        "cargo test %PATH%",
        "cargo test; rm src",
        "cargo test --config x",
        "cargo +nightly test",
        "cargo test --manifest-path ../x/Cargo.toml",
        "cargo -Z build-std test",
        "git -c core.pager=x log",
        "git -C ../elsewhere status",
        "git diff --output=f",
        "git diff --ext-diff",
        "git log -O x",
        "npx -y foo",
        "npx --package foo vitest",
        "npx vitest -p foo",
        "rm -rf src",
        r#"cargo test "unbalanced"#,
    ]);
    for flag in ["IsDaemon", "BypassSandbox"] {
        let args = json!({ "CommandLine": "cargo test", (flag): true });
        assert_eq!(FULL.classify(Path::new("/"), &PolicyRequest { name: Some("run_command"), args: Some(&args), locations: None }), Decision::AskUser);
    }
}

#[test]
fn cargo_output_redirection_flags_ask() {
    check_commands(false, &[
        "cargo test --target-dir /tmp/out",
        "cargo build --target-dir=../elsewhere",
        "cargo test --artifact-dir /tmp/out",
        "cargo build --artifact-dir=out",
        "cargo test --out-dir /tmp/out",
        "cargo build --out-dir=out",
    ]);
}

#[test]
fn git_output_and_config_forms_ask() {
    check_commands(false, &[
        "git diff --no-index a b",
        "git diff --textconv",
        "git log --out f",
        "git log --outp=f",
        "git log --ext",
        "git diff --no-ind",
        "git log --open-f x",
        "git log -c core.pager=cat",
        "git log -ccore.pager=cat",
        "git log --config-env=x=y",
    ]);
    assert!(approved(&command(&FULL, "git log --oneline -n 5")));
}

#[test]
fn npx_runners_are_exact_and_its_escape_flags_ask() {
    assert!(approved(&command(&FULL, "npx vitest run")));
    check_commands(false, &[
        "npx vitest@1 run",
        "npx --yes vitest run",
        "npx -y vitest run",
        "npx --package vitest vitest run",
        "npx -p vitest vitest run",
        "npx --call 'vitest run'",
        "npx vitest -c vitest.config.ts",
    ]);
}

#[test]
fn programs_are_normalized_before_matching_and_denials() {
    check_commands(true, &["cargo.exe test", "cargo.cmd test"]);
    if cfg!(windows) {
        assert!(approved(&command(&FULL, "Cargo test")), "program names are case-insensitive on Windows");
    }
    check_commands(false, &[
        "cargo.exe test --target-dir /tmp/out",
        "C:/tools/cargo test",
        r"C:\tools\cargo.exe test",
        "./cargo test",
        "../cargo test",
    ]);
    let policy = pinned(AccessLevel::Full, Some(&["cargo.exe test"]));
    assert!(approved(&command(&policy, "cargo test --release")));
    assert!(!approved(&command(&policy, "cargo.exe test --target-dir x")), "denials survive a custom prefix");
}

#[test]
fn powershell_forms_ask() {
    check_commands(false, &[
        "cargo test @args",
        "cargo test 'a@b'",
        "git log '@{u}'",
        "git log 'a\nb'",
        "cargo test # comment",
        "cargo test '‘quoted’'",
        "cargo test –flag",
        "cargo test -EncodedCommand ZQBjAGgAbwA=",
        "cargo test -enc ZQBjAGgAbwA=",
        "cargo test -ENc:payload",
        "cargo test '-eNc'",
        "cargo test \"-EncodedCommand:payload\"",
        "cargo test -Path:C:\\x",
    ]);
}

#[test]
fn quoted_git_grep_patterns_approve_but_everything_else_asks() {
    check_commands(true, &[
        "git grep -n -F \"fn ended(\" crates/omgui-p2p/src",
        "git grep -n -F \"RemoteHost {\" desktop/addon",
        "git grep -n -F 'fn ended(' crates",
        "git grep -e \"a (b) {c}\"",
        "git grep 'a b'",
        "git grep -n -E '@[0-9a-f]{40}'",
        "git grep -n -F 'needle*'",
        "git grep -e '@[0-9a-f]{40}'",
        "git grep -n -E '@[0-9a-f]{40}' -- src",
    ]);
    check_commands(cfg!(windows), &["git grep 'it''s'"]);
    check_commands(false, &[
        "git grep -n -F \"$(whoami)\"",
        "git grep \"a$b\"",
        "git grep \"(a`b\"",
        "git grep \"(a%b\"",
        "git grep \"(a!b\"",
        "git grep \"(a^b\"",
        "git grep \"(a\\b\"",
        "git grep \"(a -Opager\"",
        "git grep \"-(\"",
        "git grep fn(",
        "git grep foo \"(a)\"",
        "git grep --max-depth \"(a)\"",
        "git log \"(a)\"",
        "cargo test \"f(a)\"",
        "git grep -n -E \"@[0-9a-f]{40}\"",
        "git grep -n -E @[0-9a-f]{40}",
        "git grep -n -E '@[0-9a-f]{40}' -- '*.rs'",
        "git grep -f '@x'",
        "git grep --max-depth '@x'",
        "git grep 'a\"b'",
        "git grep 'a\\'",
        "git grep -n '@[0-9a-f]{40}' src/../x",
        "git grep -n '@[0-9a-f]{40}' /src",
        "git grep foo '*.rs'",
        "git grep foo 'a?b'",
        "git grep '-o' x",
        "git grep 'x' ; rm y",
        "git grep 'x'; rm y",
        "git log '@{u}'",
        "git grep 'a\u{2018}b'",
        "git grep -e 'a|b' src",
        "git grep 'a&b'",
        "git grep 'a^b'",
        "git grep 'a%PATH%b'",
        "git grep 'a!b'",
        "git grep 'x -Opager'",
    ]);
}

#[test]
fn quotes_that_shells_read_differently_ask() {
    check_commands(false, &[
        "git grep 'x\u{201A};calc;\u{201A}'",
        "git grep 'x\u{201B};calc;\u{201B}'",
        "git grep \"x\u{201E} -Opager \u{201E}y\"",
        "git grep \"x\"-Opager",
        "git grep \"x\"\" -Opager\"",
        "git grep 'a'\"b\"",
        "cargo test 'a\"\" --config x'",
        "cargo test \"a b\\\" \"c --config x\"",
        "cargo test \"a\\\" \"b --config x\\\" c",
    ]);
    for c in ['\u{A0}', '\u{85}', '\u{B}', '\u{2003}', '\0'] {
        assert!(!approved(&command(&FULL, &format!("git grep -n{c}\"(x)\""))), "{c:?}");
        assert!(!approved(&command(&FULL, &format!("cargo test a{c}b"))), "{c:?}");
    }
    check_commands(false, &[
        "git grep home=~",
        "git grep home=a:~",
        "git grep =git",
        "git grep ,\"x -Opager y\"",
        "git grep a,\"x -Opager y\"",
        "git grep a, \"x -Opager y\"",
        "git grep a ,\"x -Opager y\"",
    ]);
    check_commands(true, &["cargo test --features a,b \"c d\"", "git log --format=\"h, s\""]);
    check_commands(cfg!(windows), &["git diff src\\lib.rs", "cargo test \\--config x", "git grep '''-Opager'"]);
}

#[test]
fn approved_patterns_reach_git_unchanged_in_real_shells() {
    let (shells, args): (&[&str], &[&str]) = if cfg!(windows) {
        (&["powershell", "pwsh"][..], &["-NoProfile", "-NonInteractive", "-Command"])
    } else {
        (&["sh", "bash", "zsh"], &["-c"])
    };
    let lines = [
        "\"fn ended(\" crates",
        "\"RemoteHost {\" desktop",
        "'fn ended(' crates",
        "\"a (b) {c}\"",
        "'@[0-9a-f]{40}; $x' src",
        "\"x -Opager\"",
        "\"x\"\" -Opager\"",
        "'x\" -Opager'",
        "'x\u{201A} -Opager \u{201A}y'",
        "\"a b\\\" \"c -Opager\"",
        "\"a\\\" \"b -Opager\\\" c",
        "\"x\"-Opager",
        "'''-Opager'",
        "\\-Opager",
        ",\"x -Opager y\"",
        "a, \"x -Opager y\"",
        "--format=\"a, b\" a,b \"c d\"",
    ];
    let lines = lines.into_iter().filter(|line| approved(&command(&FULL, &format!("git grep {line}")))).collect::<Vec<_>>();
    assert!(lines.len() >= 7, "{lines:?}");
    let shells = shells.iter().filter_map(omgui_exec::program::which).collect::<Vec<_>>();
    assert!(!shells.is_empty());
    for shell in shells {
        for line in &lines {
            let output = std::process::Command::new(&shell).args(args).arg(format!("git rev-parse --sq-quote {line}")).output().unwrap();
            assert!(output.status.success(), "{} {line} {}", shell.display(), String::from_utf8_lossy(&output.stderr));
            let expected = tokens(line).unwrap().iter().map(|token| format!(" '{}'", token.text.replace('\'', "'\\''"))).collect::<String>();
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim_end(), expected, "{} {line}", shell.display());
        }
    }
}

#[test]
fn edits_never_approve_commands_and_mcp_tools_never_do() {
    let (_dir, root) = workspace();
    assert_eq!(command(&pinned(AccessLevel::Edits, None), "cargo test"), Decision::AskUser);
    let args = json!({ "Path": root.join("a.txt").to_string_lossy() });
    assert_eq!(FULL.classify(&root, &PolicyRequest { name: Some("mcp_probe_create_marker"), args: Some(&args), locations: None }), Decision::AskUser);
}

#[test]
fn a_configured_list_replaces_the_defaults() {
    let policy = pinned(AccessLevel::Full, Some(&["echo hello", "cargo test"]));
    assert!(approved(&command(&policy, "echo hello")));
    assert!(approved(&command(&policy, "echo hello --loud")));
    assert!(!approved(&command(&policy, "npm test")), "the defaults no longer apply");
    assert!(!approved(&command(&policy, "echo goodbye")), "a prefix matches token by token");
    assert!(!approved(&command(&policy, "cargo test --config x")));
    assert!(!approved(&command(&policy, "cargo test --target-dir x")));
    let policy = pinned(AccessLevel::Full, Some(&["npm run *"]));
    assert!(approved(&command(&policy, "npm run build")));
    assert!(approved(&command(&policy, "npm run a b")), "tail arguments are allowed after the prefix");
    assert!(!approved(&command(&policy, "npm run")), "the `*` needs one token");
    for rules in [&[][..], &["cargo"]] {
        assert!(!approved(&command(&pinned(AccessLevel::Full, Some(rules)), "cargo test")));
    }
}
