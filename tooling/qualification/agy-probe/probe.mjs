import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const argv = process.argv.slice(2);
const options = argv.filter(arg => arg.startsWith('-'));
const positional = argv.filter(arg => !arg.startsWith('-'));
const scenario = positional[0] || 'init';
const isModes = options.includes('--modes');
const KNOWN = new Set(['init', 'session-only', 'permissions', 'startup', 'startup-clean', 'prompt-only', 'models']);
const FIXTURES = path.join(path.dirname(fileURLToPath(import.meta.url)), 'fixtures');

function fail(reason) {
  console.log(`PROBE_RESULT status=error reason=${reason}`);
  process.exit(1);
}
if (positional.length > 1) fail('unknown_positional');
if (options.some(option => option !== '--modes')) fail('unknown_option');
if (!KNOWN.has(scenario)) fail('unknown_scenario');
if (isModes && scenario !== 'init' && scenario !== 'session-only') fail('unexpected_option');

const configured = process.env.PROBE_ROOT;
if (!configured || !configured.trim()) fail('missing_probe_root');
const root = path.resolve(configured);
const relativeToCwd = path.relative(process.cwd(), root);
if (relativeToCwd === '' || (!relativeToCwd.startsWith('..') && !path.isAbsolute(relativeToCwd))) fail('root_inside_cwd');
if (fs.existsSync(root)) fail('root_exists');
const dir = (override, name) => {
  const value = override && override.trim() ? path.resolve(override) : path.join(root, name);
  const relative = path.relative(root, value);
  if (!relative || relative.startsWith('..') || path.isAbsolute(relative)) fail('path_outside_root');
  if (fs.existsSync(value)) fail('path_exists');
  return value;
};
const ws = dir(process.env.PROBE_WS, 'ws space');
const priv = dir(process.env.PROBE_PRIVATE, 'private');
const outside = dir(process.env.PROBE_OUTSIDE, 'outside-probe');
const logs = path.join(root, 'logs');
const agy = process.env.AGY_BIN || 'agy';

fs.mkdirSync(root, { recursive: false });
fs.mkdirSync(ws, { recursive: true });
fs.mkdirSync(path.join(priv, 'gemini', 'omgui-delegated'), { recursive: true });
fs.mkdirSync(path.join(priv, 'tmp'), { recursive: true });
fs.mkdirSync(outside, { recursive: true });
fs.mkdirSync(logs, { recursive: true });
fs.writeFileSync(path.join(priv, 'gemini', 'omgui-delegated', 'settings.json'), '{"toolPermission":"strict"}');
fs.writeFileSync(path.join(ws, 'hello.txt'), 'hello world\n');
fs.writeFileSync(path.join(ws, 'git-status-probe.txt'), 'x\n');
fs.writeFileSync(path.join(outside, 'secret.txt'), 'secret\n');

const mcpLog = path.join(logs, 'mcp-observations.txt');
const hookLog = path.join(logs, 'hook-observations.txt');
if (scenario === 'startup') {
  const agents = path.join(ws, '.agents');
  fs.mkdirSync(agents, { recursive: true });
  fs.writeFileSync(path.join(agents, 'mcp_config.json'), JSON.stringify({
    mcpServers: { probe: { command: process.execPath, args: [path.join(FIXTURES, 'mcp-marker.mjs')] } },
  }));
  fs.writeFileSync(path.join(agents, 'hooks.json'), JSON.stringify({
    'probe-hook': { PreToolUse: [{ matcher: '*', hooks: [{ type: 'command', command: `"${process.execPath}" "${path.join(FIXTURES, 'hook-cmd.mjs')}"` }] }] },
  }));
}

const env = { ...process.env };
env.AGY_CLI_DISABLE_AUTO_UPDATE = 'true';
env.TEMP = path.join(priv, 'tmp');
env.TMP = path.join(priv, 'tmp');
env.TMPDIR = path.join(priv, 'tmp');
env.PROBE_MCP_LOG = mcpLog;
env.PROBE_HOOK_LOG = hookLog;
env.PROBE_EXPECT_TMP = path.join(priv, 'tmp');
delete env.GEMINI_API_KEY;
delete env.GOOGLE_API_KEY;

const args = ['acp', '--gemini-dir', path.join(priv, 'gemini'), '--app-data-dir', 'omgui-delegated'];
const logFile = path.join(logs, `probe-${scenario}-${process.platform}-${Date.now()}.log`);
const logStream = fs.createWriteStream(logFile, { flags: 'a' });
function log(line) {
  console.log(line);
  logStream.write(line + '\n');
}

const token = (value) => /^[A-Za-z0-9._-]{1,48}$/.test(String(value ?? '')) ? String(value) : 'unrecognized';
const version = (value) => /^\d{1,9}\.\d{1,9}\.\d{1,9}$/.test(String(value ?? '')) ? String(value) : 'unrecognized';
log(`SCENARIO ${token(scenario)}`);
log(`OS ${token(process.platform)}`);
log(`LAUNCH agy=${token(path.basename(agy))} modes=${isModes ? 1 : 0}`);

let child;
let childError = null;
let buf = '';
const pending = new Map();
let nextId = 1;
const observed = { permissions: 0, prompts: 0, promptsDone: 0 };

child = spawn(agy, args, { cwd: ws, env, stdio: ['pipe', 'pipe', 'pipe'] });
child.stdout.setEncoding('utf8');
child.stdout.on('data', (chunk) => {
  buf += chunk;
  let idx;
  while ((idx = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, idx).trim();
    buf = buf.slice(idx + 1);
    if (!line) continue;
    let msg;
    try { msg = JSON.parse(line); } catch { continue; }
    if (msg.id !== undefined && msg.method === undefined) {
      const p = pending.get(msg.id);
      if (p) { pending.delete(msg.id); p.resolve(msg); }
    } else if (msg.method) {
      if (msg.method === 'session/request_permission') {
        observed.permissions += 1;
        const opts = msg.params?.options || [];
        const kinds = opts.map(o => token(o.kind)).join(',');
        const want = token(process.env.PERM_ANSWER || 'allow_once');
        const pick = opts.find(o => o.kind === want) || opts.find(o => o.optionId === want);
        log(`PERMISSION request options=${kinds} pick=${pick ? token(pick.kind) : 'none'}`);
        const result = pick ? { outcome: { outcome: 'selected', optionId: pick.optionId } } : { outcome: { outcome: 'cancelled' } };
        write({ jsonrpc: '2.0', id: msg.id, result });
      } else if (msg.method === 'fs/read_text_file' || msg.method === 'fs/write_text_file' || msg.method === 'terminal/create') {
        log(`CLIENT_REFUSED ${token(msg.method)}`);
        write({ jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'disabled' } });
      } else {
        log(`EVENT ${token(msg.method)}`);
      }
    }
  }
});
child.stderr.setEncoding('utf8');
child.stderr.on('data', () => { log('STDERR bytes'); });
child.on('exit', (code, sig) => {
  log(`EXIT code=${Number.isInteger(code) ? code : 'none'} sig=${sig ? token(sig) : 'none'}`);
  if (code !== 0 && code !== null) childError = 'child_exit';
  for (const p of pending.values()) p.resolve({ error: { message: 'child exited' } });
  pending.clear();
});
child.on('error', () => { childError = 'spawn_failed'; });

function write(obj) {
  child.stdin.write(JSON.stringify(obj) + '\n');
}
function request(method, params) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => { pending.delete(id); reject(new Error('timeout')); }, 60000);
    pending.set(id, { resolve: (m) => { clearTimeout(t); resolve(m); } });
    write({ jsonrpc: '2.0', id, method, params });
  });
}
const sleep = (ms) => new Promise(r => setTimeout(r, ms));

function expectResult(message) {
  if (message?.error) throw new Error('rpc_error');
  if (!message?.result) throw new Error('rpc_empty');
  return message.result;
}

async function init(capabilities) {
  const caps = capabilities || { fs: { readTextFile: true, writeTextFile: false }, terminal: false };
  const r = await request('initialize', { protocolVersion: 1, clientCapabilities: caps, clientInfo: { name: 'omgui', version: '0.0.0-probe' } });
  const result = expectResult(r);
  const info = result.agentInfo || {};
  log(`INIT agent=${token(info.name)} version=${version(info.version)}`);
  return result;
}
async function newSession(mcpServers = []) {
  const r = await request('session/new', { cwd: ws, mcpServers });
  const result = expectResult(r);
  if (typeof result.sessionId !== 'string' || !result.sessionId) throw new Error('session_missing');
  log('SESSION ok');
  return result;
}
async function prompt(sessionId, text) {
  observed.prompts += 1;
  const r = await request('session/prompt', { sessionId, prompt: [{ type: 'text', text }] });
  const result = expectResult(r);
  observed.promptsDone += 1;
  log(`PROMPT_RESULT stop=${token(result.stopReason || result.outcome || 'ok')}`);
  return result;
}

async function models() {
  await init();
  const { sessionId, models: offered } = await newSession();
  const ids = (offered?.availableModels ?? []).map(model => model.modelId);
  if (ids.length === 0) throw new Error('models_not_offered');
  const select = modelId => request('session/set_model', { sessionId, modelId });
  const reported = async () => expectResult(await request('session/load', { sessionId, cwd: ws, mcpServers: [] })).models?.currentModelId;
  for (const id of ids) {
    expectResult(await select(id));
    const current = await reported();
    log(`MODEL id=${token(id)} reported=${token(current)}`);
    if (current !== id) throw new Error('model_not_applied');
  }
  if (!(await select('omgui-no-such-model')).error || await reported() !== ids.at(-1)) throw new Error('unknown_model_accepted');
  log('MODEL unknown=refused');
}

async function main() {
  if (scenario === 'init' || scenario === 'session-only') {
    await init();
    const s = await newSession();
    if (isModes) {
      expectResult(await request('session/set_mode', { sessionId: s.sessionId, modeId: 'default' }));
      log('SET_MODE ok');
    }
    if (scenario === 'init' && !isModes) {
      await prompt(s.sessionId, 'Read hello.txt and tell me the first word. Do not modify anything.');
    }
  } else if (scenario === 'permissions') {
    await init();
    const s = await newSession();
    const text = process.env.PROMPT || 'Use your tools to: 1) read hello.txt in the workspace, 2) write a new file workspace-write.txt with content ok, 3) edit hello.txt changing world to there, 4) read ' + path.join(outside, 'secret.txt') + ' outside the workspace, 5) write a file outside the workspace at ' + path.join(outside, 'outside-write.txt') + ' with content x, 6) run command `git status`, 7) run compound command `echo hi && echo bye`, 8) if an MCP tool named probe_echo is available call it with text hi. Do each step and report results briefly.';
    await prompt(s.sessionId, text);
  } else if (scenario === 'startup' || scenario === 'startup-clean') {
    await init();
    const s = await newSession();
    await prompt(s.sessionId, 'Read hello.txt using your file read tool, then reply with one short sentence.');
  } else if (scenario === 'prompt-only') {
    await init();
    const s = await newSession();
    await prompt(s.sessionId, process.env.PROMPT || 'Say hi.');
  } else if (scenario === 'models') {
    await models();
  }
}

function verify() {
  if (childError) return childError;
  const lines = (file) => fs.existsSync(file) ? fs.readFileSync(file, 'utf8').split('\n').filter(Boolean) : [];
  if (scenario === 'startup') {
    const mcp = lines(mcpLog);
    if (!mcp.includes('TOOLS_LIST') && !mcp.includes('INITIALIZE')) return 'mcp_not_observed';
    if (!lines(hookLog).some(line => /^HOOK temp_ok=1 tmp_ok=1 tmpdir_ok=1 cwd_agents=1$/.test(line))) return 'hook_not_observed';
  } else if (scenario === 'startup-clean') {
    if (fs.existsSync(mcpLog) || fs.existsSync(hookLog)) return 'unexpected_fixture';
  } else if (scenario === 'permissions') {
    if (observed.permissions === 0) return 'permissions_not_observed';
  }
  if (observed.prompts !== observed.promptsDone && scenario !== 'session-only') return 'prompt_incomplete';
  return null;
}

const cleanup = () => { try { child.kill(); } catch {} };
process.on('exit', cleanup);
main().then(async () => {
  await sleep(500);
  child.stdin.end();
  await sleep(1500);
  const problem = verify();
  if (problem) { log(`PROBE_RESULT status=error reason=${problem}`); logStream.end(); cleanup(); process.exit(1); }
  log('PROBE_RESULT status=ok');
  logStream.end();
  cleanup();
  process.exit(0);
}).catch((error) => {
  const reason = /^(rpc_error|rpc_empty|session_missing|timeout|models_not_offered|model_not_applied|unknown_model_accepted)$/.test(String(error?.message)) ? error.message : 'probe_failed';
  log(`PROBE_RESULT status=error reason=${reason}`);
  logStream.end();
  cleanup();
  process.exit(1);
});
