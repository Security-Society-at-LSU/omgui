import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { test } from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import {
  REQUIRED_DRIVER_CHECKS,
  appendLimited,
  buildIsolatedEnvironment,
  createIsolation,
  dataDirFor,
  descendantRows,
  inspectPackagedApp,
  nativeOutputPaths,
  parseLinuxStat,
  parsePsRows,
  redactText,
  removeIsolation,
  runProcess,
  validateDriverResult,
  validateExecutablePath,
  waitForSandboxedRenderers,
} from './core.mjs';

function temporary(t) {
  const root = mkdtempSync(join(tmpdir(), 'omgui-security-test-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

function packagedFixture(t, platform = process.platform) {
  const root = platform === 'darwin' ? join(temporary(t), 'Oh My GUI.app') : temporary(t);
  const name = platform === 'win32' ? 'omgui.exe' : 'omgui';
  const executable = platform === 'darwin' ? join(root, 'Contents', 'MacOS', name) : join(root, name);
  const app = platform === 'darwin' ? join(root, 'Contents', 'Resources', 'app') : join(root, 'resources', 'app');
  mkdirSync(dirname(executable), { recursive: true });
  mkdirSync(join(app, 'dist', 'renderer'), { recursive: true });
  mkdirSync(join(app, 'native'), { recursive: true });
  writeFileSync(executable, 'binary', { mode: 0o755 });
  writeFileSync(join(app, 'package.json'), JSON.stringify({ name: 'omgui', main: 'dist/main.cjs' }));
  for (const relative of [
    'dist/main.cjs',
    'dist/preload.cjs',
    'dist/renderer/index.html',
    'dist/renderer/index.js',
    'dist/renderer/workspace.js',
    'dist/renderer/workspace.css',
    'dist/renderer/temml.js',
    'native/omgui_app.node',
  ]) {
    writeFileSync(join(app, relative), 'fixture');
  }
  return { root, executable, app };
}

test('executable validation requires an absolute platform executable', t => {
  const root = temporary(t);
  for (const platform of ['linux', 'win32']) {
    const name = platform === 'win32' ? 'omgui.exe' : 'omgui';
    const executable = join(root, name);
    assert.equal(validateExecutablePath(executable, platform), resolve(executable));
    assert.throws(() => validateExecutablePath(`relative/${name}`, platform), /absolute/);
    assert.throws(() => validateExecutablePath(join(root, platform === 'win32' ? 'electron.exe' : 'electron'), platform), /Expected the extracted/);
    assert.throws(() => validateExecutablePath('', platform), /Usage/);
  }
  const bundled = join(root, 'Oh My GUI.app', 'Contents', 'MacOS', 'omgui');
  assert.equal(validateExecutablePath(bundled, 'darwin'), resolve(bundled));
  assert.throws(() => validateExecutablePath(join(root, 'omgui'), 'darwin'), /inside an extracted \.app bundle/);
  assert.throws(() => validateExecutablePath(join(root, 'omgui'), 'freebsd'), /Windows, Linux and macOS/);
});

if (process.platform !== 'win32') test('a macOS bundle is inspected from Contents/Resources/app and launched by its inner executable', async t => {
  const fixture = packagedFixture(t, 'darwin');
  const info = await inspectPackagedApp(fixture.executable, 'darwin');
  assert.equal(info.root, fixture.root);
  assert.equal(info.appDir, fixture.app);
  assert.equal(info.launcher, join('Contents', 'MacOS', 'omgui'));
  rmSync(join(fixture.app, 'native', 'omgui_app.node'));
  await assert.rejects(() => inspectPackagedApp(fixture.executable, 'darwin'), /Contents\/Resources\/app\/native\/omgui_app\.node/);
});

test('macOS process rows keep command lines with spaces and find renderer descendants', () => {
  const rows = parsePsRows([
    '    1     0 /sbin/launchd',
    '  500     1 /tmp/Oh My GUI.app/Contents/MacOS/omgui --user-data-dir=/tmp/x',
    '  501   500 /tmp/Oh My GUI.app/Contents/Frameworks/Electron Helper (Renderer).app/Contents/MacOS/Electron Helper (Renderer) --type=renderer --lang=en-US',
    '  502   501 /bin/sh -c true',
    '  600     1 /usr/bin/other --type=renderer',
    '',
  ].join('\n'));
  assert.equal(rows.length, 5);
  assert.equal(rows[2].cmdline, '/tmp/Oh My GUI.app/Contents/Frameworks/Electron Helper (Renderer).app/Contents/MacOS/Electron Helper (Renderer) --type=renderer --lang=en-US');
  assert.deepEqual(descendantRows(rows, 500).map(row => row.pid), [501, 502]);
});

test('packaged inspection requires the manifest, main, preload, renderer and native addon', async t => {
  const fixture = packagedFixture(t);
  const info = await inspectPackagedApp(fixture.executable);
  assert.equal(info.executable, resolve(fixture.executable));
  assert.equal(info.main, join(fixture.app, 'dist', 'main.cjs'));
  assert.equal(info.preload, join(fixture.app, 'dist', 'preload.cjs'));
  assert.equal(info.nativeAddon, join(fixture.app, 'native', 'omgui_app.node'));
  writeFileSync(join(fixture.app, 'package.json'), JSON.stringify({ main: 'dist/other.cjs' }));
  await assert.rejects(() => inspectPackagedApp(fixture.executable), /dist\/main\.cjs/);
  writeFileSync(join(fixture.app, 'package.json'), JSON.stringify({ main: 'dist/main.cjs' }));
  rmSync(join(fixture.app, 'native', 'omgui_app.node'));
  await assert.rejects(() => inspectPackagedApp(fixture.executable), /native\/omgui_app\.node/);
  await assert.rejects(() => inspectPackagedApp(join(fixture.root, 'missing')), /does not exist/);
});

const appRoot = process.platform === 'darwin' ? 'Contents/Resources/app' : 'resources/app';
for (const asset of ['workspace.js', 'workspace.css', 'temml.js']) {
  test(`packaged inspection rejects a missing shared ${asset}`, async t => {
    const { app, executable } = packagedFixture(t);
    rmSync(join(app, 'dist', 'renderer', asset));
    await assert.rejects(() => inspectPackagedApp(executable), {
      message: `Missing packaged file: ${appRoot}/dist/renderer/${asset}`,
    });
  });
}

test('isolated environments drop inherited execution switches and redirect all user paths', t => {
  const root = temporary(t);
  const source = {
    PATH: '/safe/bin',
    LANG: 'C.UTF-8',
    ELECTRON_RUN_AS_NODE: '1',
    NODE_OPTIONS: '--inspect',
    HOME: '/real/home',
    XDG_DATA_HOME: '/real/data',
    XDG_CONFIG_HOME: '/real/config',
    APPDATA: '/real/appdata',
    DISPLAY: ':77',
  };
  const env = buildIsolatedEnvironment(join(root, 'isolated'), {
    platform: 'linux',
    source,
    display: ':99',
  });
  assert.equal(env.PATH, join(root, 'isolated', 'bin'));
  assert.equal(env.LANG, 'C.UTF-8');
  assert.equal(env.DISPLAY, ':99');
  assert.equal(Object.hasOwn(env, 'ELECTRON_RUN_AS_NODE'), false);
  assert.equal(Object.hasOwn(env, 'NODE_OPTIONS'), false);
  assert.equal(env.HOME, join(root, 'isolated', 'home'));
  assert.equal(env.XDG_DATA_HOME, join(root, 'isolated', 'data'));
  assert.equal(env.XDG_CONFIG_HOME, join(root, 'isolated', 'config'));
  assert.equal(env.APPDATA, join(root, 'isolated', 'config'));
  assert.equal(env.LOCALAPPDATA, join(root, 'isolated', 'data'));
  assert.equal(env.TMPDIR, join(root, 'isolated', 'tmp'));
  assert.equal(env.OMGUI_NODE_KEY_STORE, 'file');
  assert.equal(env.HTTP_PROXY, 'http://127.0.0.1:1');
  assert.equal(env.HTTPS_PROXY, 'http://127.0.0.1:1');
});

test('native output paths follow the desktop data directory resolution', () => {
  const root = join(tmpdir(), 'omgui-data-path-test');
  const xdgEnv = { HOME: join(root, 'home'), XDG_DATA_HOME: join(root, 'data') };
  assert.equal(dataDirFor(xdgEnv), join(root, 'data', 'omgui'));
  assert.deepEqual(nativeOutputPaths(xdgEnv), {
    dataDir: join(root, 'data', 'omgui'),
    nodeKey: join(root, 'data', 'omgui', 'node.key'),
    grants: join(root, 'data', 'omgui', 'grants.db'),
    peers: join(root, 'data', 'omgui', 'node', 'peers.sqlite'),
  });
  const homeEnv = { HOME: join(root, 'home') };
  assert.equal(dataDirFor(homeEnv), join(root, 'home', '.local', 'share', 'omgui'));
});

test('isolation directories are private and removed on teardown', async t => {
  const parent = temporary(t);
  const isolation = await createIsolation(parent, { name: 'driver', platform: 'linux', display: ':99' });
  assert.equal(isolation.root, join(parent, 'driver'));
  assert.equal(isolation.env.HOME, join(isolation.root, 'home'));
  assert.equal(isolation.env.DISPLAY, ':99');
  assert.ok(existsSync(isolation.directories.home));
  writeFileSync(join(isolation.directories.home, 'artifact'), 'x');
  await removeIsolation(isolation.root);
  assert.equal(existsSync(isolation.root), false);
  await removeIsolation(isolation.root);
});

test('process timeouts kill the launched tree and leave no late output', async t => {
  const root = temporary(t);
  const gate = join(root, 'gate');
  const childMarker = join(root, 'child-late.txt');
  const grandchildMarker = join(root, 'grandchild-late.txt');
  const childReady = join(root, 'child-ready.pid');
  const grandchildReady = join(root, 'grandchild-ready.pid');
  const grandchildScript = `const fs = require('node:fs'); fs.writeFileSync(${JSON.stringify(grandchildReady)}, String(process.pid)); setInterval(() => { if (fs.existsSync(${JSON.stringify(gate)})) fs.writeFileSync(${JSON.stringify(grandchildMarker)}, 'late'); }, 10);`;
  const script = `const fs = require('node:fs'); const { spawn } = require('node:child_process'); fs.writeFileSync(${JSON.stringify(childReady)}, String(process.pid)); spawn(process.execPath, ['-e', ${JSON.stringify(grandchildScript)}], { stdio: 'ignore' }); setInterval(() => { if (fs.existsSync(${JSON.stringify(gate)})) fs.writeFileSync(${JSON.stringify(childMarker)}, 'late'); }, 10);`;
  const pids = [];
  t.after(() => {
    for (const pid of pids) {
      try { process.kill(pid, 'SIGKILL'); } catch {}
    }
  });
  const running = assert.rejects(
    () => runProcess(process.execPath, ['-e', script], { cwd: root, timeoutMs: 2_000, name: 'timeout probe' }),
    /timeout probe timed out after 2000ms/,
  );
  for (let attempt = 0; attempt < 150 && !(existsSync(childReady) && existsSync(grandchildReady)); attempt += 1) await delay(10);
  assert.ok(existsSync(childReady), 'child did not start before timeout');
  assert.ok(existsSync(grandchildReady), 'grandchild did not start before timeout');
  pids.push(Number(readFileSync(childReady, 'utf8')), Number(readFileSync(grandchildReady, 'utf8')));
  await running;
  writeFileSync(gate, 'open');
  await delay(250);
  for (const pid of pids) {
    assert.throws(() => process.kill(pid, 0), error => error.code === 'ESRCH');
  }
  assert.equal(existsSync(childMarker), false);
  assert.equal(existsSync(grandchildMarker), false);
});

test('process runner reports successful output and exit codes', async () => {
  const result = await runProcess(process.execPath, ['-e', 'process.stdout.write("ok")'], { timeoutMs: 5_000, name: 'output probe' });
  assert.equal(result.code, 0);
  assert.equal(result.signal, null);
  assert.equal(result.stdout, 'ok');
});

test('descendant traversal follows the process tree without loops', () => {
  const rows = [
    { pid: 10, ppid: 1 },
    { pid: 20, ppid: 10 },
    { pid: 30, ppid: 20 },
    { pid: 40, ppid: 30 },
    { pid: 50, ppid: 99 },
  ];
  assert.deepEqual(descendantRows(rows, 10).map(row => row.pid), [20, 30, 40]);
  assert.deepEqual(descendantRows([{ pid: 10, ppid: 10 }], 10), []);
});

test('Linux stat parsing handles spaces and parentheses in process names', () => {
  assert.deepEqual(parseLinuxStat('123 (render (er)) S 456 789 0 0'), { ppid: 456 });
  assert.equal(parseLinuxStat('malformed'), null);
  assert.equal(parseLinuxStat('1 () S x'), null);
});

test('redaction removes literal, forward-slash and file URL forms', t => {
  const root = temporary(t);
  const target = join(root, 'folder with space');
  const text = `path=${target} slash=${target.replaceAll('\\', '/')} url=${pathToFileURL(target).href}`;
  const redacted = redactText(text, [[target, '<isolated>']]);
  assert.equal(redacted, 'path=<isolated> slash=<isolated> url=<isolated>');
});

test('driver reports must contain every required passing check', () => {
  const checks = REQUIRED_DRIVER_CHECKS.map(check => ({ check, status: 'passed' }));
  assert.deepEqual(validateDriverResult({ ok: true, checks }), checks);
  assert.throws(
    () => validateDriverResult({ ok: true, checks: checks.slice(1) }),
    new RegExp(`skipped checks: ${REQUIRED_DRIVER_CHECKS[0]}`),
  );
  assert.throws(
    () => validateDriverResult({ ok: false, checks: [{ check: 'sandbox-isolation', status: 'failed', message: 'unsafe' }], error: 'unsafe' }),
    /unsafe/,
  );
  assert.throws(() => validateDriverResult(null), /did not return/);
});

test('captured output stays bounded to the newest bytes', () => {
  let captured = '';
  for (let index = 0; index < 20; index += 1) captured = appendLimited(captured, Buffer.from('abcdefghij'), 25);
  assert.equal(captured.length, 25);
  assert.ok(captured.endsWith('abcdefghij'));
});

test('packaged inspection rejects asar archives beside the unpacked app directory', async t => {
  for (const archive of ['app.asar', 'default_app.asar']) {
    const fixture = packagedFixture(t);
    const resources = dirname(fixture.app);
    writeFileSync(join(resources, archive), 'asar');
    await assert.rejects(
      () => inspectPackagedApp(fixture.executable),
      error => error.message.includes(archive) && !error.message.includes(fixture.root),
    );
  }
});

test('inspection failures identify only the relative packaged file', async t => {
  const fixture = packagedFixture(t);
  rmSync(join(fixture.app, 'dist', 'preload.cjs'));
  await assert.rejects(
    () => inspectPackagedApp(fixture.executable),
    error => /dist\/preload\.cjs/.test(error.message) && !error.message.includes(fixture.root),
  );
});

test('waitForSandboxedRenderers polls until seccomp reaches 2', async () => {
  const reads = new Map();
  const result = await waitForSandboxedRenderers([10, 20], {
    timeoutMs: 1_000,
    read: pid => {
      const count = (reads.get(pid) ?? 0) + 1;
      reads.set(pid, count);
      if (pid === 20) return { seccomp: 2, noNewPrivs: 1 };
      return { seccomp: count === 1 ? 0 : 2, noNewPrivs: 1 };
    },
  });
  assert.equal(result, undefined);
  assert.equal(reads.get(10), 2);
  assert.equal(reads.get(20), 1);
});

test('waitForSandboxedRenderers rejects pending seccomp values at timeout', async () => {
  for (const seccomp of [0, 1, null]) {
    const calls = [];
    await assert.rejects(
      () => waitForSandboxedRenderers([10, 20], {
        timeoutMs: 0,
        read: pid => {
          calls.push(pid);
          return pid === 10 ? { seccomp: 2, noNewPrivs: 1 } : { seccomp, noNewPrivs: 1 };
        },
      }),
      { message: 'Packaged renderer is not seccomp sandboxed' },
    );
    assert.deepEqual(calls, [10, 20]);
  }
});

test('waitForSandboxedRenderers rejects immediately on null reads', async () => {
  for (const responses of [[null], [{ seccomp: 0, noNewPrivs: 1 }, null]]) {
    const reads = new Map();
    await assert.rejects(
      () => waitForSandboxedRenderers([10, 20], {
        timeoutMs: 1_000,
        read: pid => {
          const count = (reads.get(pid) ?? 0) + 1;
          reads.set(pid, count);
          if (pid === 20) return { seccomp: 2, noNewPrivs: 1 };
          return responses[count - 1];
        },
      }),
      { message: 'Packaged renderer is not seccomp sandboxed' },
    );
    assert.equal(reads.get(10), responses.length);
    assert.equal(reads.get(20), 1);
  }
});

test('waitForSandboxedRenderers polls a pending renderer until timeout', async () => {
  let reads = 0;
  await assert.rejects(
    () => waitForSandboxedRenderers([10], {
      timeoutMs: 30,
      read: () => {
        reads += 1;
        return { seccomp: 0, noNewPrivs: 1 };
      },
    }),
    { message: 'Packaged renderer is not seccomp sandboxed' },
  );
  assert.ok(reads > 1);
});
