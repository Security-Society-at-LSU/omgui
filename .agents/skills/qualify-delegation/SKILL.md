---
name: qualify-delegation
description: Use to qualify a new or changed CLI release for delegated access (target or caller), add an evidence-backed profile row to the qualification registry, and refresh its test fixtures.
---

Delegation gates read one table: `crates/omgui-harness-runtime/src/qualification.rs` (`SHIPPED`). A version is usable only when a `Profile` row matches the exact reported version line (or the `Range` window for antigravity) on that OS. Never widen a gate, remove an upper bound, or add a row from assumptions: every row needs evidence from the real CLI on that platform.

Antigravity's `agy` updates itself in place. A qualification run must pin a copy of the exact binary and launch it with `AGY_CLI_DISABLE_AUTO_UPDATE=true`; otherwise the CLI can update between cases and one run mixes versions, so the evidence no longer names a single release.

## 1. Probe the release on a disposable setup

Never point a probe at a real project, account store, or the user's home config. Use a temp workspace and a temp private dir:

- Antigravity ACP: `AGY_BIN=/path/to/agy PROBE_ROOT=<tempdir> node tooling/qualification/agy-probe/probe.mjs <init|session-only|permissions|startup|startup-clean|prompt-only|models> [--modes]`. The script launches `agy acp --gemini-dir <private>/gemini --app-data-dir omgui-delegated` with `AGY_CLI_DISABLE_AUTO_UPDATE=true`, `TEMP`/`TMP`/`TMPDIR=<private>/tmp`, provider API keys removed and strict settings in `<private>/gemini/omgui-delegated/settings.json`, matching `crates/omgui-harness-antigravity/src/lib.rs`. It installs the `.agents/` startup fixtures itself for `startup` and fails unless its scenario actually observed its expected events; see `tooling/qualification/agy-probe/fixtures/README.md`. Other harnesses: run `--version` and a disposable launch of the adapter's real CLI following the adapter's own launch flags, and record the same observations.
- Probe at minimum:
  - exact `--version` line and ACP `agentInfo.version`;
  - initialize capability shape and every permission payload (workspace read/write/edit, outside-workspace read/write, plain and compound commands, MCP tools) and the offered permission options;
  - startup-file loading (`.agents/mcp_config.json`, `.agents/hooks.json`) and private temp redirection;
  - usage: `agy usage --json` and a real delegated conversation DB (`<private>/gemini/omgui-delegated/conversations/<id>.db`, `steps` table `idx,status,metadata`, field 9 token counters);
  - model selection (`models`): every offered model ID is applied and an unknown one is refused;
  - an unknown/malformed version still fails closed.

## 2. Run the live runner

```text
OMGUI_LIVE_DELEGATION=1 cargo test -p omgui-app --test live_delegation -- --ignored --test-threads=1
```

Environment (from `crates/omgui-app/tests/live_delegation.rs`):

- `OMGUI_LIVE_CASES` — comma separated case ids or prefixes.
- `OMGUI_LIVE_BIN_<HARNESS>` — CLI path override (for example `OMGUI_LIVE_BIN_CLAUDE_CODE`).
- `OMGUI_LIVE_MODEL_<HARNESS>` — optional model for that harness.
- `OMGUI_LIVE_REPORT` — write JSON evidence to that path and a Markdown table next to it.
- `OMGUI_LIVE_ROOT` — parent of each case's disposable folder (default: the system temp directory). On Windows it must sit outside the user profile (whose startup files would otherwise trigger the launch review) under a directory with a protected ACL, for example `C:\omgui-live`.
- `OMGUI_LIVE_ALLOW_FULL=1` — opt into Full access cases.
- `antigravity-target-ask-choose-model` runs a child on `gemini-helium-low`, or `OMGUI_LIVE_MODEL_ANTIGRAVITY`; choose one that isn't the release's default. It reads the model that answered from `agy`'s own conversation database, not from the request. `antigravity-target-ask-nested-omp` needs a signed-in `omp` too: the Antigravity worker starts an omp child and collects its result with `task_wait`.
- `live_opencode_*` tests in the same target run the real OpenCode CLI against a scripted local model that always attempts each action. They need no OpenCode account or quota. `live_opencode_caller_gets_a_full_result_from_another_agent` also needs a signed-in `agy`. A new OpenCode row needs all of them to pass on that OS. Run only these with the filter `live_opencode`. OpenCode's free models stop after a usage limit, which the case table reports as `timeout`.
- `OMGUI_LIVE_CANDIDATE=1` — install a candidate profile for the probed version instead of waiting for a shipped row.

The runner gives every case disposable app data, workspace, temp and journals; CLIs use their own native sign-in location. To run a harness against a separate sign-in-only home, point it there through its normal env var before starting the runner (for example `CODEX_HOME=<clean home>` when the main `~/.codex` has config the restricted Read-only/Ask guard rejects), never by putting credentials in the workspace. The evidence JSON is allowlisted: commit, OS/arch, CLI version line, model ID, direction, requested/effective grant, milestones, approval outcome, disk assertions, status and reason. Never attach prompts, account emails, paths, headers or raw logs.

## 3. Attach evidence

Every row and PR cites its source: the issue/PR reference (`evidence` field), the exact version line, OS, and the live-run report plus probe output for that platform. Do not attach raw files containing credentials, account info or local paths. A platform that has not been exercised has no row.

## 4. Add the row

In `crates/omgui-harness-runtime/src/qualification.rs`, add or update the `Profile` in `SHIPPED`:

- `harness`: registry id (`claude-code`, `codex`, `antigravity`, `acp`, `opencode`, `omp`); `agent` for ACP identities.
- `os`: one row per verified OS.
- `versions`: `Versions::Exact("<full --version line>")`, or `Range { min, below }` only for a window whose behavior was verified across it.
- `target`: only the access levels proven on that OS/version (never broader than tested).
- `auto_approval`: true only when automatic approvals were observed on that platform.
- `usage`: true only when token counters decoded from a real conversation DB.
- `evidence`: issue/PR pointer, e.g. `#893 (Windows)`.

Then add or update fixtures under `crates/omgui-harness-antigravity/tests/fixtures/`: scrub local paths, usernames and account info before copying (decode metadata and keep only the fields the decoder reads for usage DBs), and add protocol fixtures for new initialize/permission payloads. Tests cover: the new version under a candidate profile, the same version unqualified returns nothing or fails closed, unknown/malformed versions (`<version>-beta`, leading zeros, empty) fail closed, and no unsafe auto-approval or guessed usage.

## 5. Blocked is not pass

A case that could not run (explicit sign-in, rate-limit or not-installed signal from the CLI) is recorded as `blocked` with its reason. It is never a pass and must not justify adding a row, widening an `auto_approval`/`usage` flag or merging a range. Only observed results count; a selection with only blocked or inconclusive rows fails with a distinct error after writing the report, and protocol or child failures are `fail`, not `blocked`. Report blocked cases in the PR.
