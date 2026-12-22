import {execFileSync, spawnSync} from 'node:child_process';
import {closeSync, lstatSync, openSync, readFileSync, readSync, readdirSync, readlinkSync, realpathSync} from 'node:fs';
import {join, relative, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';

const layoutPath = fileURLToPath(new URL('../../crates/omgui-updater/src/darwin-layout.json', import.meta.url));
const entitlementsDir = fileURLToPath(new URL('./entitlements/', import.meta.url));
const BUNDLE_ID = 'io.github.security-society-at-lsu.omgui';
const ARM64 = 0x0100000c;
const MH_MAGIC_64 = 0xfeedfacf;
const LC_BUILD_VERSION = 0x32;
const MACHO_MAGICS = new Set([0xfeedfacf, 0xfeedface, 0xcffaedfe, 0xcefaedfe, 0xcafebabe, 0xbebafeca]);

function header(path) {
  const fd = openSync(path, 'r');
  const bytes = Buffer.alloc(8);
  try {
    return readSync(fd, bytes, 0, 8, 0) === 8 ? bytes : null;
  } finally {
    closeSync(fd);
  }
}

function isMacho(path) {
  const bytes = header(path);
  return !!bytes && MACHO_MAGICS.has(bytes.readUInt32LE(0));
}

function machoArm64(path) {
  const bytes = header(path);
  return !!bytes && bytes.readUInt32LE(0) === MH_MAGIC_64 && bytes.readUInt32LE(4) === ARM64;
}

function minimumSystem(path) {
  const bytes = readFileSync(path);
  for (let index = 0, offset = 32; index < bytes.readUInt32LE(16); index += 1, offset += bytes.readUInt32LE(offset + 4)) {
    if (bytes.readUInt32LE(offset) === LC_BUILD_VERSION) {
      const version = bytes.readUInt32LE(offset + 12);
      return [version >>> 16, (version >>> 8) & 0xff];
    }
  }
  return null;
}

function codesignDetails(path) {
  const result = spawnSync('codesign', ['-dv', path], {encoding: 'utf8'});
  return result.status === 0 ? result.stderr : '';
}

function asJson(xml) {
  if (!xml.trim()) return {};
  return JSON.parse(execFileSync('plutil', ['-convert', 'json', '-o', '-', '-'], {input: xml, encoding: 'utf8'}));
}

function signedEntitlements(path) {
  return asJson(execFileSync('codesign', ['-d', '--entitlements', '-', '--xml', path], {encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore']}));
}

function policyEntitlements(name) {
  return asJson(readFileSync(join(entitlementsDir, `${name}.plist`), 'utf8'));
}

function canonical(value) {
  return JSON.stringify(Object.keys(value).sort().map(key => [key, value[key]]));
}

function plist(path, key) {
  return execFileSync('/usr/libexec/PlistBuddy', ['-c', `Print :${key}`, path], {encoding: 'utf8'}).trim();
}

function* regularFiles(dir) {
  for (const entry of readdirSync(dir, {withFileTypes: true})) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) yield* regularFiles(path);
    else if (entry.isFile()) yield path;
  }
}

function owningPolicy(rel, policy) {
  if (rel === 'Contents/MacOS/omgui') return '';
  const helper = /^(Contents\/Frameworks\/[^/]+\.app)\/Contents\/MacOS\/[^/]+$/.exec(rel);
  return helper && Object.hasOwn(policy, helper[1]) ? helper[1] : null;
}

function verifyMacosLayout(root) {
  const layout = JSON.parse(readFileSync(layoutPath, 'utf8'));
  const problems = [];
  const entries = readdirSync(root).filter(name => name !== '.DS_Store');
  if (entries.length !== 1 || entries[0] !== layout.bundle) {
    problems.push(`expected only ${layout.bundle} at the archive root, found ${entries.join(', ') || 'nothing'}`);
  }
  const bundle = join(root, layout.bundle);
  const [major, minor] = layout.minimumSystemVersion.split('.').map(Number);
  const code = (rel, path) => {
    if (!machoArm64(path)) {
      problems.push(`${rel} is not thin arm64 Mach-O`);
      return;
    }
    const needs = minimumSystem(path);
    if (!needs) problems.push(`${rel} does not state the macOS version it needs`);
    else if (needs[0] > major || (needs[0] === major && needs[1] > minor)) {
      problems.push(`${rel} needs macOS ${needs.join('.')}, but the app supports ${layout.minimumSystemVersion}`);
    }
  };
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
  for (const rel of layout.libraries) regular(rel, path => code(rel, path));
  for (const rel of layout.executables) {
    regular(rel, (path, stat) => {
      if ((stat.mode & 0o111) !== 0o111) problems.push(`${rel} is not executable`);
      if (stat.mode & 0o6000) problems.push(`${rel} is setuid or setgid`);
      code(rel, path);
      if (!/flags=0x[0-9a-f]+\([^)]*\bruntime\b/.test(codesignDetails(path))) problems.push(`${rel} is not signed with Hardened Runtime`);
      const owner = owningPolicy(rel, layout.entitlements);
      const expected = owner === null ? {} : policyEntitlements(layout.entitlements[owner]);
      const actual = signedEntitlements(path);
      if (canonical(actual) !== canonical(expected)) {
        problems.push(`${rel} is signed with entitlements ${canonical(actual)}, expected ${canonical(expected)}`);
      }
    });
  }
  const listed = new Set([...layout.executables, ...layout.libraries]);
  for (const path of regularFiles(bundle)) {
    const rel = relative(bundle, path);
    if (!listed.has(rel) && isMacho(path)) problems.push(`${rel} is Mach-O code that the layout does not list`);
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
  if (plist(info, 'LSMinimumSystemVersion') !== layout.minimumSystemVersion) problems.push(`minimum macOS is not ${layout.minimumSystemVersion}`);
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
