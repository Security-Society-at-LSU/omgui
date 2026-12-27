# agy probe fixtures

These scripts back the `startup` scenario of `probe.mjs`. The probe installs them itself into the disposable workspace (`PROBE_WS`, default `<PROBE_ROOT>/ws space`) and never points them at real project files:

- `.agents/mcp_config.json` starts `mcp-marker.mjs` with the probe's own Node binary.
- `.agents/hooks.json` uses the top-level named hook shape Antigravity loads (the Claude Code `{"hooks":{"PreToolUse":[...]}}` shape is ignored with a warning) and runs `hook-cmd.mjs` on every tool call.

## Observations

Both scripts append categorical lines only; they never log RPC payloads, paths, environment values or timestamps. The probe sets absolute log paths under `<PROBE_ROOT>/logs/`.

- `mcp-marker.mjs` (`PROBE_MCP_LOG`) answers `server/discover`, `initialize`, `tools/list` (one tool `probe_echo`) and `tools/call`, and records `START`, `SERVER_DISCOVER`, `INITIALIZE`, `TOOLS_LIST`, `TOOLS_CALL` or `OTHER`. For `startup`, the probe requires `TOOLS_LIST` or `INITIALIZE`.
- `hook-cmd.mjs` (`PROBE_HOOK_LOG`, `PROBE_EXPECT_TMP=<private>/tmp`) records `HOOK temp_ok=1 tmp_ok=1 tmpdir_ok=1 cwd_agents=1` when its `TEMP`/`TMP`/`TMPDIR` all resolve to the private tmp and its cwd is `<workspace>/.agents`. For `startup`, the probe requires that exact line.

## Probe arguments and checks

- Arguments are strict: one scenario (`init`, `session-only`, `permissions`, `startup`, `startup-clean`, `prompt-only`, `models`) and, for `init`/`session-only` only, `--modes`. Unknown options, extra positionals and other combinations exit non-zero.
- `startup-clean` installs no fixtures and fails if either fixture log appears.
- `permissions` fails unless the agent actually issued at least one `session/request_permission`; an unavailable `PERM_ANSWER` outcome is cancelled, never mapped to the first offered option.
- `models` sends no prompt. It selects every model the release offers, reloads the session and requires `agy` to report that model, then requires an unknown model to be refused without changing the selection.
- Any incomplete prompt or non-zero child exit fails the probe.
- Other environment: `AGY_BIN`, `PROBE_ROOT` (required, must not exist yet and must be outside the current directory), `PROBE_WS`/`PROBE_PRIVATE`/`PROBE_OUTSIDE` (must be new folders under `PROBE_ROOT`), `PERM_ANSWER`, `PROMPT`.
- Output lines are allowlisted and path-free: `SCENARIO`, `OS`, `LAUNCH`, `INIT`, `SESSION`, `EVENT`, `CLIENT_REFUSED`, `PERMISSION`, `SET_MODE`, `MODEL`, `PROMPT_RESULT`, `EXIT`, `PROBE_RESULT`.
