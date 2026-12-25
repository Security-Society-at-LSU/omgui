import { spawnSync } from 'node:child_process';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import {
  chmodSync,
  copyFileSync,
  existsSync,
  linkSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { join, posix, relative, win32 } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

export const DEFAULT_UPDATE_TIMEOUT_MS = 180_000;
export const UPDATE_PROBE_MARKER = 'update-probe-marker.json';
export const UPDATE_ALTERED_PATH = join('resources', 'app', 'dist', 'preload.cjs');
export const UPDATE_INCOMPLETE_PATH = join('resources', 'app', 'LICENSE-omp');
export const UPDATE_PROBE_SOURCE = [
  "const {app} = require('electron');",
  "const fs = require('node:fs');",
  "const path = require('node:path');",
  'const base = process.env.XDG_DATA_HOME;',
  "const dir = base ? path.join(base, 'omgui') : app.getPath('userData');",
  'fs.mkdirSync(dir, {recursive: true});',
  "const target = path.join(dir, 'update-probe-marker.json');",
  "fs.writeFileSync(`${target}.tmp`, JSON.stringify({",
  '  execPath: process.execPath,',
  '  version: app.getVersion(),',
  '  argv: process.argv,',
  '}));',
  'fs.renameSync(`${target}.tmp`, target);',
  'app.whenReady().then(() => app.quit());',
].join('\n');

function pathModule(platform) {
  return platform === 'win32' ? win32 : posix;
}

export function nextVersion(version) {
  const match = /^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$/.exec(String(version ?? ''));
  if (!match) throw new Error(`Packaged manifest version ${version} is not a semantic version`);
  return `${match[1]}.${match[2]}.${Number(match[3]) + 1}`;
}

export function artifactNameFor(platform) {
  if (platform !== 'win32' && platform !== 'linux') {
    throw new Error(`Desktop updates are supported only on Windows and Linux, not ${platform}`);
  }
  return `omgui-${platform === 'win32' ? 'windows' : 'linux'}-x64.tar.gz`;
}

export function buildStagedManifest({ version, artifactName, sha256, size, signatureName }) {
  return {
    product: 'app',
    version,
    artifact_name: artifactName,
    sha256,
    size,
    signature_name: signatureName,
    attestation_name: null,
    format: 'tar_gz',
  };
}

export function buildActive({ current, previous }) {
  return { current, previous, restored_from: null };
}

export function buildConfigToml(trustedKeys) {
  const keys = trustedKeys.map(key => JSON.stringify(key)).join(', ');
  return `version = 1\n\n[updater]\ntrusted_keys = [${keys}]\n`;
}

export function createSigningKey() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  const spki = publicKey.export({ format: 'der', type: 'spki' });
  if (spki.length !== 44) throw new Error('Ed25519 public key has an unexpected encoding');
  return {
    publicKeyHex: spki.subarray(spki.length - 32).toString('hex'),
    sign(digest) {
      return sign(null, digest, privateKey).toString('hex');
    },
  };
}

export function isPathContained(root, candidate, platform = process.platform) {
  if (typeof root !== 'string' || typeof candidate !== 'string' || root.length === 0 || candidate.length === 0) return false;
  const paths = pathModule(platform);
  const base = paths.resolve(root);
  const target = paths.resolve(candidate);
  const fold = value => platform === 'win32' ? value.toLowerCase() : value;
  const normalizedBase = fold(base);
  const normalizedTarget = fold(target);
  const prefix = normalizedBase.endsWith(paths.sep) ? normalizedBase : `${normalizedBase}${paths.sep}`;
  return normalizedTarget.startsWith(prefix);
}

export function linkTree(source, dest, platform = process.platform) {
  const meta = lstatSync(source);
  if (meta.isSymbolicLink()) {
    symlinkSync(readlinkSync(source), dest);
    return;
  }
  if (meta.isDirectory()) {
    mkdirSync(dest, { recursive: true, mode: (meta.mode & 0o777) | 0o700 });
    for (const entry of readdirSync(source)) linkTree(join(source, entry), join(dest, entry), platform);
    return;
  }
  if (!meta.isFile()) throw new Error('Packaged file is not a file, link or directory');
  try {
    linkSync(source, dest);
  } catch (error) {
    if (error.code !== 'EXDEV' && error.code !== 'EPERM' && error.code !== 'EMLINK') throw error;
    copyFileSync(source, dest);
    if (platform !== 'win32') chmodSync(dest, meta.mode & 0o777);
  }
}

function replaceFile(target, content, platform) {
  const temporary = `${target}.replacement-${process.pid}`;
  writeFileSync(temporary, content, { mode: 0o644 });
  if (platform !== 'win32') chmodSync(temporary, 0o644);
  renameSync(temporary, target);
}

function sha256File(file) {
  const bytes = readFileSync(file);
  const digest = createHash('sha256').update(bytes).digest();
  return { sha256: digest.toString('hex'), size: bytes.length, digest };
}

function tarProgram() {
  const version = spawnSync('tar', ['--version'], { encoding: 'utf8', windowsHide: true });
  if (version.error || version.status !== 0) throw new Error('tar is required to build the managed update archive');
  return /bsdtar/i.test(`${version.stdout ?? ''}${version.stderr ?? ''}`) ? 'bsdtar' : 'gnu';
}

function runTar(args, cwd) {
  const result = spawnSync('tar', args, {
    cwd,
    encoding: 'utf8',
    stdio: ['ignore', 'ignore', 'pipe'],
    timeout: 300_000,
    windowsHide: true,
  });
  if (result.error) throw new Error(`tar could not start: ${result.error.message}`);
  if (result.status !== 0) {
    const detail = (result.stderr ?? '').trim().split(/\r?\n/).slice(-3).join('; ');
    throw new Error(`tar failed (${result.status ?? result.signal})${detail ? `: ${detail}` : ''}`);
  }
}

export async function prepareUpdateArchive(app, buildRoot, platform = process.platform) {
  if (app.manifest.main !== 'dist/main.cjs') throw new Error('Packaged manifest must load dist/main.cjs');
  const previousVersion = app.manifest.version;
  const version = nextVersion(previousVersion);
  const artifactName = artifactNameFor(platform);
  const sourceDir = join(buildRoot, 'payload-source');
  const payloadDir = join(buildRoot, 'payload');
  const archivePath = join(buildRoot, artifactName);
  mkdirSync(buildRoot, { recursive: true });
  linkTree(app.root, sourceDir, platform);
  const sourceAppDir = join(sourceDir, relative(app.root, app.appDir));
  replaceFile(join(sourceAppDir, 'package.json'), `${JSON.stringify({ ...app.manifest, version }, null, 2)}\n`, platform);
  replaceFile(join(sourceAppDir, 'dist', 'main.cjs'), `${UPDATE_PROBE_SOURCE}\n`, platform);
  const entries = readdirSync(sourceDir).sort();
  const archiveInSource = relative(sourceDir, archivePath).replaceAll('\\', '/');
  const program = tarProgram();
  const archiveArgs = program === 'bsdtar'
    ? ['--options', 'gzip:compression-level=1', '-czf', archiveInSource, '--', ...entries]
    : ['-I', 'gzip -1', '-cf', archiveInSource, '--', ...entries];
  runTar(archiveArgs, sourceDir);
  mkdirSync(payloadDir);
  const extractArgs = program === 'bsdtar'
    ? ['-xzf', artifactName, '-C', 'payload']
    : ['-xpzf', artifactName, '-C', 'payload'];
  runTar(extractArgs, buildRoot);
  const { sha256, size, digest } = sha256File(archivePath);
  return { version, previousVersion, artifactName, archivePath, payloadDir, sourceDir, sha256, size, digest };
}

export async function seedUpdateStore(options) {
  const {
    dataDir, platform = process.platform, archive, version, previousVersion,
    signingKey, trustedKeyHex, tamper = 'none',
  } = options;
  const productDir = join(dataDir, 'electron-updates', 'versions', 'app');
  const versionDir = join(productDir, version);
  const artifactDir = join(versionDir, 'artifact');
  const casePayload = join(versionDir, 'payload');
  mkdirSync(dataDir, { recursive: true, mode: 0o700 });
  mkdirSync(artifactDir, { recursive: true, mode: 0o700 });
  writeFileSync(join(dataDir, 'config.toml'), buildConfigToml([trustedKeyHex]), { mode: 0o600 });
  const sentinelPath = join(dataDir, 'update-sentinel.txt');
  writeFileSync(sentinelPath, `update-sentinel-${process.pid}-${Date.now()}\n`, { mode: 0o600 });
  linkTree(archive.payloadDir, casePayload, platform);
  linkTree(archive.archivePath, join(artifactDir, archive.artifactName), platform);
  const signatureName = `${archive.artifactName}.sig`;
  writeFileSync(join(artifactDir, signatureName), `${signingKey.sign(archive.digest)}\n`, { mode: 0o600 });
  const manifest = buildStagedManifest({
    version, artifactName: archive.artifactName, sha256: archive.sha256, size: archive.size, signatureName,
  });
  writeFileSync(join(versionDir, 'staged.json'), `${JSON.stringify(manifest, null, 2)}\n`);
  const activePath = join(productDir, 'active.json');
  writeFileSync(activePath, `${JSON.stringify(buildActive({ current: version, previous: previousVersion }), null, 2)}\n`);
  let tamperedPath = null;
  if (tamper === 'altered') {
    const target = join(casePayload, UPDATE_ALTERED_PATH);
    replaceFile(target, `${readFileSync(target, 'utf8')}\nprocess.env.OMGUI_SECURITY_ALTERED = '1';\n`, platform);
    tamperedPath = target;
  } else if (tamper === 'incomplete') {
    const target = join(casePayload, UPDATE_INCOMPLETE_PATH);
    rmSync(target, { force: true });
    tamperedPath = target;
  } else if (tamper !== 'none') {
    throw new Error(`Unknown managed update tamper mode: ${tamper}`);
  }
  return {
    dataDir, productDir, versionDir, casePayload, activePath, sentinelPath, tamperedPath, manifest,
    markerPath: join(dataDir, UPDATE_PROBE_MARKER),
  };
}

export function readMarker(file) {
  if (!existsSync(file)) return null;
  let value;
  try {
    value = JSON.parse(readFileSync(file, 'utf8'));
  } catch (error) {
    throw new Error(`Managed update probe wrote an unreadable marker: ${error.message}`);
  }
  if (!value || typeof value !== 'object' || typeof value.execPath !== 'string' || typeof value.version !== 'string' || !Array.isArray(value.argv)) {
    throw new Error('Managed update probe wrote an invalid marker');
  }
  return value;
}

function listProcesses(platform) {
  if (platform === 'win32') {
    const script = "$ErrorActionPreference='Stop'; Get-CimInstance Win32_Process | Select-Object ProcessId,ExecutablePath | ConvertTo-Json -Compress";
    const result = spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
      encoding: 'utf8',
      timeout: 20_000,
      windowsHide: true,
      maxBuffer: 8 * 1024 * 1024,
    });
    if (result.error || result.status !== 0) return null;
    try {
      const text = (result.stdout ?? '').trim();
      const parsed = JSON.parse(text || '[]');
      const items = Array.isArray(parsed) ? parsed : [parsed];
      return items
        .filter(item => item && typeof item === 'object' && typeof item.ExecutablePath === 'string')
        .map(item => ({ pid: Number(item.ProcessId), executable: item.ExecutablePath }))
        .filter(row => Number.isInteger(row.pid));
    } catch {
      return null;
    }
  }
  if (platform === 'linux') {
    const rows = [];
    for (const entry of readdirSync('/proc')) {
      if (!/^\d+$/.test(entry)) continue;
      try {
        rows.push({ pid: Number(entry), executable: readlinkSync(`/proc/${entry}/exe`).replace(/ \(deleted\)$/, '') });
      } catch {}
    }
    return rows;
  }
  return null;
}

export function listProcessesUnder(root, platform = process.platform) {
  const rows = listProcesses(platform);
  if (rows === null) throw new Error('Could not inspect running processes for the isolated update checks');
  let base = root;
  try {
    base = realpathSync.native(base);
  } catch {}
  return rows.filter(row => row.pid !== process.pid && isPathContained(base, row.executable, platform));
}

function killProcess(row, platform) {
  if (platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(row.pid), '/F'], { stdio: 'ignore', windowsHide: true });
    return;
  }
  try {
    process.kill(row.pid, 'SIGKILL');
  } catch (error) {
    if (error.code !== 'ESRCH') throw error;
  }
}

export async function stopProcessesUnder(root, platform = process.platform, options = {}) {
  const { graceMs = 0, timeoutMs = 10_000 } = options;
  if (graceMs > 0) {
    const graceDeadline = Date.now() + graceMs;
    while (Date.now() < graceDeadline) {
      if (listProcessesUnder(root, platform).length === 0) return;
      await delay(200);
    }
  }
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const remaining = listProcessesUnder(root, platform);
    if (remaining.length === 0) return;
    for (const row of remaining) killProcess(row, platform);
    if (Date.now() >= deadline) throw new Error('Managed update processes did not exit after cleanup');
    await delay(200);
  }
}
