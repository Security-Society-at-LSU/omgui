import {execFileSync, spawnSync} from 'node:child_process';
import {lstatSync, openSync, readFileSync, readSync, closeSync, readdirSync, readlinkSync, realpathSync} from 'node:fs';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const layoutPath = fileURLToPath(new URL('../../crates/omgui-updater/src/darwin-layout.json', import.meta.url));
const BUNDLE_ID = 'io.github.security-society-at-lsu.omgui';
const ARM64 = 0x0100000c;
const MH_MAGIC_64 = 0xfeedfacf;

function machoArm64(path) {
  const fd = openSync(path, 'r');
  const header = Buffer.alloc(8);
  try {
    readSync(fd, header, 0, 8, 0);
  } finally {
    closeSync(fd);
  }
  return header.readUInt32LE(0) === MH_MAGIC_64 && header.readUInt32LE(4) === ARM64;
}

function codesignDetails(path) {
  const result = spawnSync('codesign', ['-dv', path], {encoding: 'utf8'});
  return result.status === 0 ? result.stderr : '';
}

function plist(path, key) {
  return execFileSync('/usr/libexec/PlistBuddy', ['-c', `Print :${key}`, path], {encoding: 'utf8'}).trim();
}

function verifyMacosLayout(root) {
  const layout = JSON.parse(readFileSync(layoutPath, 'utf8'));
  const problems = [];
  const entries = readdirSync(root).filter(name => name !== '.DS_Store');
  if (entries.length !== 1 || entries[0] !== layout.bundle) {
    problems.push(`expected only ${layout.bundle} at the archive root, found ${entries.join(', ') || 'nothing'}`);
  }
  const bundle = join(root, layout.bundle);
  const regular = (rel, check) => {
    const path = join(bundle, rel);
    let stat;
    try {
      stat = lstatSync(path);
    } catch {
      problems.push(`${rel} is missing`);
      return null;
    }
    if (!stat.isFile() || stat.size === 0) {
      problems.push(`${rel} is not a nonempty regular file`);
      return null;
    }
    check?.(path, stat);
    return path;
  };
  for (const rel of layout.files) regular(rel);
  for (const rel of layout.libraries) {
    regular(rel, path => {
      if (!machoArm64(path)) problems.push(`${rel} is not thin arm64 Mach-O`);
    });
  }
  for (const rel of layout.executables) {
    regular(rel, (path, stat) => {
      if ((stat.mode & 0o111) !== 0o111) problems.push(`${rel} is not executable`);
      if (stat.mode & 0o6000) problems.push(`${rel} is setuid or setgid`);
      if (!machoArm64(path)) problems.push(`${rel} is not thin arm64 Mach-O`);
      const details = codesignDetails(path);
      if (!/flags=0x[0-9a-f]+\([^)]*\bruntime\b/.test(details)) problems.push(`${rel} is not signed with Hardened Runtime`);
    });
  }
  for (const [rel, target] of Object.entries(layout.links)) {
    const path = join(bundle, rel);
    try {
      if (!lstatSync(path).isSymbolicLink()) problems.push(`${rel} is not a symlink`);
      else if (readlinkSync(path) !== target) problems.push(`${rel} points to ${readlinkSync(path)}, expected ${target}`);
    } catch {
      problems.push(`${rel} is missing`);
    }
  }
  const info = join(bundle, 'Contents/Info.plist');
  if (plist(info, 'CFBundleIdentifier') !== BUNDLE_ID) problems.push(`bundle identifier is not ${BUNDLE_ID}`);
  if (plist(info, 'CFBundleExecutable') !== 'omgui') problems.push('bundle executable is not omgui');
  try {
    execFileSync('codesign', ['--verify', '--deep', '--strict', bundle], {stdio: ['ignore', 'ignore', 'pipe']});
  } catch (error) {
    problems.push(`codesign --verify --deep --strict failed: ${error.stderr}`);
  }
  if (problems.length) throw new Error(`macOS bundle layout check failed:\n- ${problems.join('\n- ')}`);
}

const entry = process.argv[1] && realpathSync(resolve(process.argv[1])) === realpathSync(fileURLToPath(import.meta.url));
if (entry) {
  const [command, root] = process.argv.slice(2);
  if (command !== 'verify' || !root) throw new Error('Usage: node desktop/build/macos-layout.mjs verify <extracted archive root>');
  verifyMacosLayout(root);
  console.log(`macOS bundle layout verified: ${join(root, JSON.parse(readFileSync(layoutPath, 'utf8')).bundle)}`);
}
