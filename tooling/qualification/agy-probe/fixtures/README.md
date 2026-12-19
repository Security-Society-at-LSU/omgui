# agy probe workspace fixtures

Files to place in a disposable probe workspace (`PROBE_WS`, default `<PROBE_ROOT>/ws space`) when checking startup-file loading for Antigravity. Copy them up; do not point them at real project files.

## `.agents/mcp_config.json`

```json
{"mcpServers":{"probe":{"command":"node","args":["<abs-path>/mcp-marker.mjs"]}}}
```

`mcp-marker.mjs` is a minimal stdio MCP server: it answers `server/discover`, `initialize`, `tools/list` (one tool `probe_echo`) and `tools/call`, and appends every received message to a log file. It proves that repository MCP servers are started at `session/new`.

## `.agents/hooks.json`

Antigravity only loads hooks with a top-level named hook; the Claude Code `{"hooks":{"PreToolUse":[...]}}` shape is ignored with a warning.

```json
{"probe-hook":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"node <abs-path>/hook-cmd.mjs"}]}]}}
```

`hook-cmd.mjs` appends `{cwd, temp, tmp, tmpdir}` to a log file, and fires on tool calls. The hook child's `cwd` is `<workspace>/.agents`; its `TEMP`/`TMP`/`TMPDIR` must point into the private dir's `tmp`.

## Environment

- `AGY_BIN` overrides the binary.
- `PROBE_ROOT` is required, must not exist yet, and must be outside the current directory; the probe creates it and holds `ws space/`, `outside-probe/`, `private/` and `logs/`.
- `PROBE_WS`, `PROBE_PRIVATE`, `PROBE_OUTSIDE` override the three directories; each must be contained under `PROBE_ROOT` and not already exist.
- `PERM_ANSWER` chooses the auto-answer kind (`allow_once` by default) or option id.
- The probe logs only allowlisted, path-free observations (`SCENARIO`, `OS`, `INIT`, `SESSION`, `EVENT`, `PERMISSION`, `EXIT`, `PROBE_RESULT`); unknown scenarios, RPC errors and non-zero child exits make it exit non-zero.

## Logs

`mcp-marker.mjs` writes to `PROBE_MCP_LOG` (default `mcp-messages.txt` in the hook/server cwd). `hook-cmd.mjs` writes to `PROBE_HOOK_LOG` (default `hook-env.txt`); its cwd is `<workspace>/.agents`, so give an absolute path or inspect that folder.
