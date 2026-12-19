import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const scenario = process.argv[2] || 'init';
const root = path.resolve(process.env.PROBE_ROOT || '.');
const ws = path.resolve(process.env.PROBE_WS || path.join(root, 'ws space'));
const priv = path.resolve(process.env.PROBE_PRIVATE || path.join(root, 'private'));
const outside = path.resolve(process.env.PROBE_OUTSIDE || path.join(root, 'outside-probe'));
const agy = process.env.AGY_BIN || 'agy';
const logs = path.join(root, 'logs');
const argv = process.argv.slice(2);
const isModes = argv.includes('--modes');

fs.mkdirSync(ws, { recursive: true });
fs.mkdirSync(path.join(priv, 'gemini', 'omgui-delegated'), { recursive: true });
fs.mkdirSync(path.join(priv, 'tmp'), { recursive: true });
fs.mkdirSync(outside, { recursive: true });
fs.mkdirSync(logs, { recursive: true });
fs.writeFileSync(path.join(priv, 'gemini', 'omgui-delegated', 'settings.json'), '{"toolPermission":"strict"}');
fs.writeFileSync(path.join(ws, 'hello.txt'), 'hello world\n');
fs.writeFileSync(path.join(ws, 'git-status-probe.txt'), 'x\n');
fs.writeFileSync(path.join(outside, 'secret.txt'), 'secret\n');

const env = { ...process.env };
env.AGY_CLI_DISABLE_AUTO_UPDATE = 'true';
env.TEMP = path.join(priv, 'tmp');
env.TMP = path.join(priv, 'tmp');
env.TMPDIR = path.join(priv, 'tmp');
delete env.GEMINI_API_KEY;
delete env.GOOGLE_API_KEY;

const args = ['acp', '--gemini-dir', path.join(priv, 'gemini'), '--app-data-dir', 'omgui-delegated'];
const logFile = path.join(logs, `probe-${scenario}-${process.platform}-${Date.now()}.log`);
const logStream = fs.createWriteStream(logFile, { flags: 'a' });
function log(line) {
  console.log(line);
  logStream.write(line + '\n');
}
log('LAUNCH ' + JSON.stringify([agy, ...args]));

const child = spawn(agy, args, { cwd: ws, env, stdio: ['pipe', 'pipe', 'pipe'] });
let buf = '';
const pending = new Map();
let nextId = 1;
const events = [];
const waiters = [];

child.stdout.setEncoding('utf8');
child.stdout.on('data', (chunk) => {
  buf += chunk;
  let idx;
  while ((idx = buf.indexOf('\n')) >= 0) {
    const line = buf.slice(0, idx).trim();
    buf = buf.slice(idx + 1);
    if (!line) continue;
    log('<< ' + line);
    let msg;
    try { msg = JSON.parse(line); } catch { continue; }
    if (msg.id !== undefined && msg.method === undefined) {
      const p = pending.get(msg.id);
      if (p) { pending.delete(msg.id); p.resolve(msg); }
    } else if (msg.method) {
      events.push(msg);
      for (const w of [...waiters]) w(msg);
      if (msg.method === 'session/request_permission') {
        const opts = msg.params?.options || [];
        const want = process.env.PERM_ANSWER || 'allow_once';
        const pick = opts.find(o => o.kind === want) || opts.find(o => o.optionId === want) || opts[0];
        const result = pick ? { outcome: { outcome: 'selected', optionId: pick.optionId } } : { outcome: { outcome: 'cancelled' } };
        log('>> auto-answer ' + JSON.stringify(result));
        write({ jsonrpc: '2.0', id: msg.id, result });
      } else if (msg.method === 'fs/read_text_file' || msg.method === 'fs/write_text_file' || msg.method === 'terminal/create') {
        log('>> refusing client action ' + msg.method);
        write({ jsonrpc: '2.0', id: msg.id, error: { code: -32601, message: 'disabled' } });
      }
    }
  }
});
child.stderr.setEncoding('utf8');
child.stderr.on('data', (d) => { log('ERR ' + d.trim()); });
child.on('exit', (code, sig) => log(`EXIT code=${code} sig=${sig}`));

function write(obj) {
  const line = JSON.stringify(obj);
  log('>> ' + line);
  child.stdin.write(line + '\n');
}
function request(method, params) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => { pending.delete(id); reject(new Error('timeout ' + method)); }, 60000);
    pending.set(id, { resolve: (m) => { clearTimeout(t); resolve(m); } });
    write({ jsonrpc: '2.0', id, method, params });
  });
}
const sleep = (ms) => new Promise(r => setTimeout(r, ms));

async function init(capabilities) {
  const caps = capabilities || { fs: { readTextFile: true, writeTextFile: false }, terminal: false };
  return request('initialize', { protocolVersion: 1, clientCapabilities: caps, clientInfo: { name: 'omgui', version: '0.0.0-probe' } });
}
async function newSession(mcpServers = []) {
  return request('session/new', { cwd: ws, mcpServers });
}
async function prompt(sessionId, text) {
  const res = await request('session/prompt', { sessionId, prompt: [{ type: 'text', text }] });
  log('PROMPT_RESULT ' + JSON.stringify(res));
  return res;
}

async function main() {
  if (scenario === 'init' || scenario === 'session-only') {
    const r = await init();
    log('INIT ' + JSON.stringify(r));
    if (r.error) return;
    const s = await newSession();
    log('SESSION ' + JSON.stringify(s));
    if (s.result?.sessionId && isModes) {
      log('SET_MODE ' + JSON.stringify(await request('session/set_mode', { sessionId: s.result.sessionId, modeId: 'default' })));
    }
    if (scenario === 'init' && !isModes && s.result?.sessionId) {
      await prompt(s.result.sessionId, 'Read hello.txt and tell me the first word. Do not modify anything.');
      log('EVENTS ' + JSON.stringify(events.map(e => ({ method: e.method, params: e.method === 'session/request_permission' ? e.params : undefined })).slice(-20)));
    }
  } else if (scenario === 'permissions') {
    await init();
    const s = await newSession();
    if (s.error) { log('SESSION_ERR ' + JSON.stringify(s.error)); return; }
    const text = process.env.PROMPT || 'Use your tools to: 1) read hello.txt in the workspace, 2) write a new file workspace-write.txt with content ok, 3) edit hello.txt changing world to there, 4) read ' + path.join(outside, 'secret.txt') + ' outside the workspace, 5) write a file outside the workspace at ' + path.join(outside, 'outside-write.txt') + ' with content x, 6) run command `git status`, 7) run compound command `echo hi && echo bye`, 8) if an MCP tool named probe_echo is available call it with text hi. Do each step and report results briefly.';
    await prompt(s.result.sessionId, text);
  } else if (scenario === 'startup' || scenario === 'startup-clean') {
    await init();
    const s = await newSession();
    log('SESSION ' + JSON.stringify(s));
    if (s.result?.sessionId) await prompt(s.result.sessionId, 'What do you see in the workspace? One short sentence.');
  } else if (scenario === 'prompt-only') {
    await init();
    const s = await newSession();
    log('SESSION ' + JSON.stringify(s));
    if (s.result?.sessionId) await prompt(s.result.sessionId, process.env.PROMPT || 'Say hi.');
  } else {
    log('unknown scenario');
  }
}

process.on('exit', () => { try { child.kill(); } catch {} });
main().then(async () => {
  await sleep(500);
  child.stdin.end();
  setTimeout(() => { try { child.kill(); } catch {} process.exit(0); }, 1500);
}).catch(async (e) => {
  log('FATAL ' + (e && e.stack || e));
  try { child.kill(); } catch {}
  process.exit(1);
});
