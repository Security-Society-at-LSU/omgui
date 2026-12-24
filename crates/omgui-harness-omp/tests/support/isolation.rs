pub const HELP: &str = r#"
  --no-tools    Allow only the built-in tools named in --tools; load no MCP,
                LSP, extensions, custom tools or memory
  --no-extensions    Disable extension discovery
  --no-lsp    Disable language servers
  --no-skills    Disable skills
  --no-prewalk    Disable prewalk
  --no-rules    Disable rules
  --no-context-files    Disable context files
  --no-title    Disable session titles
  --approval-mode=<value>    Override tools.approvalMode for this session (always-ask|always-ask-cached|write|yolo)
"#;

#[track_caller]
pub fn assert_isolated(args: &[impl AsRef<std::ffi::OsStr> + std::fmt::Debug], pinned: Option<&str>, flags: &[&str]) {
    assert!(args.iter().any(|arg| arg.as_ref() == "--no-tools"), "{args:?}");
    let tools = args.iter().map(|arg| arg.as_ref()).filter(|arg| arg.to_string_lossy().starts_with("--tools="));
    assert!(tools.eq(pinned.map(std::ffi::OsStr::new)), "expected native tools {pinned:?}: {args:?}");
    for &flag in flags {
        assert!(args.iter().any(|arg| arg.as_ref() == flag), "missing {flag}: {args:?}");
    }
    assert!(args.windows(2).any(|pair| pair[0].as_ref() == "--approval-mode" && pair[1].as_ref() == "always-ask"),
        "the caller's yolo must not carry over: {args:?}");
}
