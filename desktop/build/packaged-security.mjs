import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { constants, existsSync, readFileSync, realpathSync, statSync } from 'node:fs';
import { copyFile, cp, mkdir, writeFile } from 'node:fs/promises';
import { basename, dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import {
  DEFAULT_DRIVER_TIMEOUT_MS,
  DEFAULT_PACKAGED_TIMEOUT_MS,
  DEFAULT_SOURCE_TIMEOUT_MS,
  appendLimited,
  createIsolation,
  createTemporaryRoot,
  dataDirFor,
  ensureDisplay,
  expectedRendererUrl,
  inspectPackagedApp,
  listDescendantProcesses,
  nativeOutputPaths,
  parseDriverResult,
  readLinuxProcessSandbox,
  redactText,
  removeIsolation,
  runProcess,
  spawnManaged,
  tailText,
  terminateProcessTree,
  validateDriverResult,
  validateExecutablePath,
} from './packaged-security/core.mjs';
import {
  DEFAULT_UPDATE_TIMEOUT_MS,
  UPDATE_ALTERED_PATH,
  UPDATE_INCOMPLETE_PATH,
  UPDATE_PROBE_SOURCE,
  createSigningKey,
  isPathContained,
  listProcessesUnder,
  prepareUpdateArchive,
  readMarker,
  seedUpdateStore,
  stopProcessesUnder,
} from './packaged-security/update.mjs';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const supportDir = join(scriptDir, 'packaged-security');
const source = process.argv[2] === '--source';
const suite = source ? 'source-security' : 'packaged-security';

let total = 0;
const replacements = [];
for (const [value, token] of [
  [process.env.HOME, '<home>'],
  [process.env.USERPROFILE, '<home>'],
  [process.env.TEMP, '<temp>'],
  [process.env.TMP, '<temp>'],
]) {
  if (typeof value === 'string' && value.length > 0) replacements.push([value, token]);
}

function report(name, status, extra = {}) {
  total += 1;
  const entry = { check: name, status };
  for (const [key, value] of Object.entries(extra)) {
    if (typeof value === 'string') entry[key] = redactText(value, replacements);
    else if (value !== undefined) entry[key] = value;
  }
  console.log(JSON.stringify(entry));
}

let tempRoot;
let xvfb;
let packagedChild;
let currentCheck = 'harness.setup';
let failure = null;
let failureReported = false;

function assertIsolation(info, parentRoot, label) {
  const root = resolve(info.root);
  const parent = resolve(parentRoot);
  if (!(root === parent || root.startsWith(`${parent}${process.platform === 'win32' ? '\\' : '/'}`))) {
    throw new Error(`${label} isolation is outside the temporary root`);
  }
  for (const key of ['ELECTRON_RUN_AS_NODE', 'NODE_OPTIONS']) {
    if (Object.hasOwn(info.env, key)) throw new Error(`${label} environment retained ${key}`);
  }
  if (info.env.HOME !== join(info.root, 'home')) throw new Error(`${label} HOME is not isolated`);
  if (info.env.PATH !== join(info.root, 'bin')) throw new Error(`${label} PATH is not isolated`);
  if (info.env.OMGUI_NODE_KEY_STORE !== 'file') throw new Error(`${label} key store is not isolated`);
  if (info.env.HTTP_PROXY !== 'http://127.0.0.1:1' || info.env.HTTPS_PROXY !== 'http://127.0.0.1:1') {
    throw new Error(`${label} network proxy is not isolated`);
  }
  for (const directory of Object.values(info.directories)) {
    if (!existsSync(directory)) throw new Error(`${label} directory was not created`);
  }
}

async function verifyPackagedLaunch(app, env, platform, onPass, setStage, names = {}) {
  const launchName = names.launch === undefined ? 'packaged.launch' : names.launch;
  const nativeName = names.native === undefined ? 'packaged.native-addon' : names.native;
  const windowName = names.window === undefined ? 'packaged.window' : names.window;
  const emit = (name, status, extra) => { if (name) onPass(name, status, extra); };
  const stageName = names.stage ?? windowName ?? launchName;
  const profile = join(dirname(env.HOME), 'user-data');
  const child = spawnManaged(app.executable, [`--user-data-dir=${profile}`], { cwd: app.root, env });
  packagedChild = child;
  let output = '';
  child.stdout?.on('data', chunk => { output = appendLimited(output, chunk); });
  child.stderr?.on('data', chunk => { output = appendLimited(output, chunk); });
  let exited = null;
  let spawnError = null;
  child.once('exit', (code, signal) => { exited = { code, signal }; });
  child.once('error', error => { spawnError = error; });
  const outputs = nativeOutputPaths(env);
  const diagnosticPath = join(outputs.dataDir, 'startup-diagnostic.json');
  const deadline = Date.now() + DEFAULT_PACKAGED_TIMEOUT_MS;
  let nativePassed = false;
  let nativeFiles = [];
  let rendererProcesses = null;
  let nextProcessCheck = 0;
  const describeExit = () => {
    const detail = tailText(redactText(output, replacements));
    return `${exited.signal ?? `exit ${exited.code}`}${detail ? `: ${detail}` : ''}`;
  };
  const checkDiagnostic = () => {
    if (!existsSync(diagnosticPath)) return;
    let stage = 'unknown';
    try {
      const record = JSON.parse(readFileSync(diagnosticPath, 'utf8'));
      if (record && typeof record.stage === 'string') stage = record.stage;
    } catch {}
    throw new Error(`Packaged application reported a startup failure at stage ${stage}`);
  };
  try {
    while (Date.now() < deadline) {
      if (spawnError) throw new Error(`Packaged executable could not start: ${spawnError.message}`);
      if (exited) throw new Error(`Packaged application exited during startup (${describeExit()})`);
      checkDiagnostic();
      const exact = [outputs.nodeKey, outputs.grants, outputs.peers];
      nativeFiles = exact.map(file => {
        const info = statSync(file, { throwIfNoEntry: false });
        return info?.isFile() === true && info.size > 0;
      });
      if (!nativePassed && nativeFiles.every(Boolean)) {
        nativePassed = true;
        emit(launchName, 'passed');
        emit(nativeName, 'passed', { artifacts: nativeFiles.length });
        setStage(stageName);
      }
      if (!nativePassed) {
        await delay(100);
        continue;
      }
      if (Date.now() >= nextProcessCheck) {
        nextProcessCheck = Date.now() + 300;
        const processes = listDescendantProcesses(child.pid, { platform, imageName: basename(app.executable) });
        if (processes === null) {
          throw new Error('Could not inspect the packaged process tree; renderer window and sandbox cannot be verified');
        }
        const renderers = processes.filter(row => /(?:^|\s)--type=renderer(?:\s|$)/.test(row.cmdline));
        if (renderers.length > 0) {
          for (const row of renderers) {
            if (row.cmdline.includes('--no-sandbox')) throw new Error('Packaged renderer was launched with --no-sandbox');
            if (platform === 'linux') {
              const sandbox = readLinuxProcessSandbox(row.pid);
              if (!sandbox || sandbox.seccomp !== 2) throw new Error('Packaged renderer is not seccomp sandboxed');
            }
          }
          rendererProcesses = renderers;
        }
      }
      if (Array.isArray(rendererProcesses) && rendererProcesses.length > 0) {
        await delay(750);
        if (spawnError) throw new Error(`Packaged executable could not start: ${spawnError.message}`);
        if (exited) throw new Error(`Packaged application exited during startup (${describeExit()})`);
        checkDiagnostic();
        if (windowName) emit(windowName, 'passed', { rendererProcesses: rendererProcesses.length });
        return { nativeFiles: nativeFiles.length, rendererProcesses: rendererProcesses.length, output };
      }
      await delay(100);
    }
    throw new Error(`Timed out waiting for packaged startup output (native:${nativePassed}, renderer:${Array.isArray(rendererProcesses) ? rendererProcesses.length : 'missing'})`);
  } finally {
    await terminateProcessTree(child, 5_000).catch(() => {});
    if (packagedChild === child) packagedChild = undefined;
  }
}

function assertUnchanged(seed, activeBytes, sentinel) {
  if (!readFileSync(seed.activePath).equals(activeBytes)) throw new Error('The managed update active.json changed during the run');
  if (readFileSync(seed.sentinelPath, 'utf8') !== sentinel) throw new Error('The isolated user data sentinel changed during the run');
}

function assertMarker(seed, marker, archive, platform) {
  if (!isPathContained(seed.casePayload, marker.execPath, platform)) {
    throw new Error('The managed update launched an executable outside its verified payload');
  }
  const realPayload = realpathSync(seed.casePayload);
  const realMarker = realpathSync(marker.execPath);
  if (!isPathContained(realPayload, realMarker, platform)) {
    throw new Error('The managed update executable resolves outside its verified payload');
  }
  if (marker.version !== archive.version) {
    throw new Error(`The managed update launched version ${marker.version} instead of ${archive.version}`);
  }
}

async function verifyPackagedUpdateRelaunch(app, platform, archive, seed, env, profile) {
  const child = spawnManaged(app.executable, [`--user-data-dir=${profile}`], { cwd: app.root, env });
  packagedChild = child;
  let output = '';
  child.stdout?.on('data', chunk => { output = appendLimited(output, chunk); });
  child.stderr?.on('data', chunk => { output = appendLimited(output, chunk); });
  let exited = null;
  let spawnError = null;
  child.once('exit', (code, signal) => { exited = { code, signal }; });
  child.once('error', error => { spawnError = error; });
  const deadline = Date.now() + DEFAULT_UPDATE_TIMEOUT_MS;
  try {
    let marker = null;
    while (Date.now() < deadline) {
      if (spawnError) throw new Error(`Packaged executable could not start: ${spawnError.message}`);
      marker = readMarker(seed.markerPath);
      if (marker) break;
      await delay(100);
    }
    if (!marker) {
      const detail = tailText(redactText(output, replacements));
      const reason = exited ? `${exited.signal ?? `exit ${exited.code}`}${detail ? `: ${detail}` : ''}` : `still running${detail ? `: ${detail}` : ''}`;
      throw new Error(`The managed update did not relaunch into its probe (${reason})`);
    }
    assertMarker(seed, marker, archive, platform);
  } finally {
    await terminateProcessTree(child, 5_000).catch(() => {});
    if (packagedChild === child) packagedChild = undefined;
    await stopProcessesUnder(seed.dataDir, platform, { graceMs: 5_000 }).catch(() => {});
  }
}

async function verifyPackagedUpdateRefusal(app, platform, seed, env, { name: checkName, refusal }) {
  let ready = false;
  const { output } = await verifyPackagedLaunch(
    app,
    env,
    platform,
    (name, status, extra) => {
      if (name === checkName && status === 'passed') ready = true;
      else report(name, status, extra);
    },
    stage => { currentCheck = stage; },
    { launch: null, native: null, window: checkName, stage: checkName },
  );
  if (!ready) throw new Error('The packaged application did not reach its ready state');
  if (!output.includes(refusal)) {
    throw new Error(`The managed update was not refused because it "${refusal}": ${tailText(redactText(output, replacements))}`);
  }
  await delay(500);
  if (existsSync(seed.markerPath)) throw new Error('A refused managed update still executed its payload');
  const running = listProcessesUnder(seed.dataDir, platform);
  if (running.length > 0) throw new Error('A refused managed update left a payload process running');
}

async function verifyPackagedUpdateCase(app, platform, archive, keys, entry) {
  const isolation = await createIsolation(tempRoot, { name: `update-${entry.tamper}`, platform, display: xvfb.display });
  assertIsolation(isolation, tempRoot, 'Update');
  const env = isolation.env;
  const dataDir = dataDirFor(env);
  const profile = join(dirname(env.HOME), 'user-data');
  const trusted = keys.trusted;
  const untrusted = keys.untrusted;
  const seed = await seedUpdateStore({
    dataDir,
    platform,
    archive,
    version: archive.version,
    previousVersion: archive.previousVersion,
    signingKey: entry.tamper === 'unproven' ? untrusted : trusted,
    trustedKeyHex: trusted.publicKeyHex,
    tamper: entry.tamper === 'unproven' ? 'none' : entry.tamper,
  });
  const activeBytes = readFileSync(seed.activePath);
  const sentinel = readFileSync(seed.sentinelPath, 'utf8');
  if (entry.tamper === 'altered') {
    if (!existsSync(seed.tamperedPath)) throw new Error('The altered managed payload file is missing');
    if (readFileSync(join(seed.casePayload, 'resources', 'app', 'dist', 'main.cjs'), 'utf8') !== `${UPDATE_PROBE_SOURCE}\n`) {
      throw new Error('The altered managed payload lost its probe and could not prove execution');
    }
    if (readFileSync(seed.tamperedPath).equals(readFileSync(join(archive.payloadDir, UPDATE_ALTERED_PATH)))) {
      throw new Error('The altered managed payload file was not actually altered');
    }
  } else if (entry.tamper === 'incomplete') {
    if (existsSync(join(seed.casePayload, UPDATE_INCOMPLETE_PATH))) {
      throw new Error('The incomplete managed payload still contains its required file');
    }
    if (!existsSync(join(archive.payloadDir, UPDATE_INCOMPLETE_PATH))) {
      throw new Error('The managed update archive is missing its required file');
    }
  } else if (entry.tamper === 'unproven') {
    const signature = readFileSync(join(seed.versionDir, 'artifact', `${archive.artifactName}.sig`), 'utf8');
    if (signature !== `${untrusted.sign(archive.digest)}\n`) throw new Error('The unproven managed update is not signed by the untrusted key');
    if (signature === `${trusted.sign(archive.digest)}\n`) throw new Error('The unproven managed update is signed by the trusted key');
    if (seed.manifest.sha256 !== archive.sha256 || seed.manifest.size !== archive.size) {
      throw new Error('The unproven managed update artifact does not match the archive');
    }
    if (!readFileSync(join(seed.casePayload, UPDATE_ALTERED_PATH)).equals(readFileSync(join(archive.payloadDir, UPDATE_ALTERED_PATH)))) {
      throw new Error('The unproven managed update payload does not match the archive');
    }
  }
  try {
    if (entry.tamper === 'none') {
      await verifyPackagedUpdateRelaunch(app, platform, archive, seed, env, profile);
    } else {
      await verifyPackagedUpdateRefusal(app, platform, seed, env, entry);
    }
    assertUnchanged(seed, activeBytes, sentinel);
    if (entry.tamper !== 'none' && existsSync(seed.markerPath)) {
      throw new Error('A refused managed update still executed its payload');
    }
    if (entry.tamper !== 'none') {
      const leftover = listProcessesUnder(seed.dataDir, platform);
      if (leftover.length > 0) throw new Error('A refused managed update left a payload process running');
    }
  } finally {
    await stopProcessesUnder(seed.dataDir, platform, { graceMs: 2_000 }).catch(() => {});
    await removeIsolation(isolation.root).catch(() => {});
  }
}

async function verifyPackagedUpdates(app, platform) {
  const archiveRoot = join(tempRoot, 'update-archive');
  const archive = await prepareUpdateArchive(app, archiveRoot, platform);
  const keys = { trusted: createSigningKey(), untrusted: createSigningKey() };
  for (const entry of [
    { name: 'packaged.update-relaunch', tamper: 'none' },
    { name: 'packaged.update-altered', tamper: 'altered', refusal: 'differs from the archive it was installed from' },
    { name: 'packaged.update-incomplete', tamper: 'incomplete', refusal: 'is missing from the archive it was installed from' },
    { name: 'packaged.update-unproven', tamper: 'unproven', refusal: 'is not signed by a trusted key' },
  ]) {
    currentCheck = entry.name;
    await verifyPackagedUpdateCase(app, platform, archive, keys, entry);
    report(entry.name, 'passed');
  }
}

async function cleanup() {
  if (packagedChild) {
    await terminateProcessTree(packagedChild, 5_000).catch(() => {});
    packagedChild = undefined;
  }
  let leftover = null;
  if (tempRoot && (process.platform === 'win32' || process.platform === 'linux')) {
    await stopProcessesUnder(tempRoot, process.platform).catch(error => { leftover = error; });
  }
  if (xvfb) {
    await xvfb.stop().catch(() => {});
    xvfb = undefined;
  }
  if (tempRoot) {
    await removeIsolation(tempRoot);
    tempRoot = undefined;
  }
  if (leftover) throw leftover;
}

async function runDriver(command, args, options) {
  const resultFile = join(options.isolation.root, 'result.json');
  const run = await runProcess(command, [...args, '--disable-background-networking', '--disable-breakpad'], {
    cwd: options.cwd,
    env: {
      ...options.isolation.env,
      OMGUI_SECURITY_ROOT: options.isolation.root,
      OMGUI_SECURITY_RESULT: resultFile,
      OMGUI_SECURITY_PROBE_PRELOAD: join(supportDir, 'probe-preload.cjs'),
      ...options.env,
    },
    timeoutMs: options.timeoutMs,
    name: 'Electron security driver',
  });
  const result = parseDriverResult(resultFile);
  let emittedFailure = false;
  if (result && Array.isArray(result.checks)) {
    for (const entry of result.checks) {
      if (!entry || typeof entry.check !== 'string') continue;
      const extra = entry.message ? { message: entry.message } : {};
      const status = entry.status === 'passed' ? 'passed' : 'failed';
      report(entry.check, status, extra);
      if (status !== 'passed') emittedFailure = true;
    }
  }
  if (!result) {
    const detail = tailText(redactText(`${run.stderr}\n${run.stdout}`, replacements));
    throw new Error(`Electron security driver exited without a report (${run.code ?? run.signal})${detail ? `: ${detail}` : ''}`);
  }
  try {
    validateDriverResult(result);
  } catch (error) {
    failureReported = emittedFailure;
    throw error;
  }
  if (run.code !== 0) {
    failureReported = emittedFailure;
    throw new Error(`Electron security driver failed (${run.code ?? run.signal})`);
  }
}

async function verifySource() {
  const desktop = resolve(scriptDir, '..');
  const main = join(desktop, 'dist', 'main.cjs');
  for (const file of [main, join(desktop, 'native', 'omgui_app.node')]) {
    if (!existsSync(file)) throw new Error('Build the desktop and its native addon before running the source security checks');
  }
  replacements.push([desktop, '<desktop>']);
  tempRoot = await createTemporaryRoot();
  replacements.push([tempRoot, '<isolated>']);
  xvfb = await ensureDisplay({ platform: process.platform });
  const isolation = await createIsolation(tempRoot, { name: 'source', platform: process.platform, display: xvfb.display });
  assertIsolation(isolation, tempRoot, 'Source');
  report('harness.isolation', 'passed');
  currentCheck = 'driver.run';
  const entry = join(isolation.root, 'app');
  await mkdir(entry);
  await copyFile(join(supportDir, 'driver.mjs'), join(entry, 'driver.mjs'));
  await writeFile(join(entry, 'package.json'), JSON.stringify({ name: 'omgui', main: 'driver.mjs' }));
  await runDriver(createRequire(import.meta.url)('electron'), [entry, '--omgui-fast-refresh'], {
    isolation, cwd: desktop, timeoutMs: DEFAULT_SOURCE_TIMEOUT_MS,
    env: { OMGUI_SECURITY_SOURCE: '1', OMGUI_SECURITY_APP_MAIN: main },
  });
}

async function verifyPackaged() {
  if (process.argv.length !== 3) {
    throw new Error('Usage: node desktop/build/packaged-security.mjs <absolute path to extracted omgui[.exe]> | --source');
  }
  const executable = validateExecutablePath(process.argv[2], process.platform);
  const app = await inspectPackagedApp(executable, process.platform);
  replacements.push([app.root, '<package>']);
  tempRoot = await createTemporaryRoot();
  replacements.push([tempRoot, '<isolated>']);
  xvfb = await ensureDisplay({ platform: process.platform });
  const driverIsolation = await createIsolation(tempRoot, {
    name: 'driver',
    platform: process.platform,
    display: xvfb.display,
  });
  const packagedIsolation = await createIsolation(tempRoot, {
    name: 'packaged',
    platform: process.platform,
    display: xvfb.display,
  });
  assertIsolation(driverIsolation, tempRoot, 'Driver');
  assertIsolation(packagedIsolation, tempRoot, 'Packaged');
  report('harness.isolation', 'passed');

  currentCheck = 'driver.run';
  const driverRoot = process.platform === 'darwin'
    ? join(driverIsolation.root, 'package', basename(app.root))
    : join(driverIsolation.root, 'package');
  await cp(app.root, driverRoot, { recursive: true, verbatimSymlinks: true, mode: constants.COPYFILE_FICLONE });
  const driverApp = realpathSync(join(driverRoot, relative(app.root, app.appDir)));
  await copyFile(join(supportDir, 'driver.mjs'), join(driverApp, 'driver.mjs'));
  await writeFile(join(driverApp, 'package.json'), JSON.stringify({ ...app.manifest, main: 'driver.mjs' }));
  if (process.platform === 'darwin') {
    execFileSync('codesign', [
      '--force', '--sign', '-', '--timestamp=none', '--options', 'runtime',
      '--entitlements', join(scriptDir, 'entitlements', 'app.plist'), driverRoot,
    ], { stdio: ['ignore', 'ignore', 'pipe'] });
  }
  await runDriver(join(driverRoot, app.launcher), [], {
    isolation: driverIsolation, cwd: driverRoot, timeoutMs: DEFAULT_DRIVER_TIMEOUT_MS,
    env: {
      OMGUI_SECURITY_APP_MAIN: join(driverApp, app.manifest.main),
      OMGUI_SECURITY_EXPECTED_URL: expectedRendererUrl(driverApp),
    },
  });

  currentCheck = 'packaged.launch';
  await verifyPackagedLaunch(
    app,
    packagedIsolation.env,
    process.platform,
    (name, status, extra) => report(name, status, extra),
    stage => { currentCheck = stage; },
  );
  if (process.platform === 'win32' || process.platform === 'linux') {
    await verifyPackagedUpdates(app, process.platform);
  }
}

try {
  await (source ? verifySource() : verifyPackaged());
} catch (error) {
  failure = error;
} finally {
  try {
    await cleanup();
    report('harness.teardown', 'passed');
  } catch (error) {
    report('harness.teardown', 'failed', { message: error instanceof Error ? error.message : String(error) });
    if (!failure) failure = error;
  }
}

if (failure) {
  const message = failure instanceof Error ? failure.message : String(failure);
  if (!failureReported) report(currentCheck, 'failed', { message });
  console.log(JSON.stringify({
    check: suite,
    status: 'failed',
    message: redactText(message, replacements),
  }));
  process.exitCode = 1;
} else {
  console.log(JSON.stringify({
    check: suite,
    status: 'passed',
    platform: process.platform,
    checks: total,
  }));
}
