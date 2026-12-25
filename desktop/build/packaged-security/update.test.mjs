import assert from 'node:assert/strict';
import { createHash, createPublicKey, verify } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import {
  artifactNameFor,
  buildActive,
  buildConfigToml,
  buildStagedManifest,
  createSigningKey,
  isPathContained,
  linkTree,
  nextVersion,
  readMarker,
} from './update.mjs';

test('managed update versions advance the packaged semantic version', () => {
  assert.equal(nextVersion('0.1.0'), '0.1.1');
  assert.equal(nextVersion('1.9.12'), '1.9.13');
  assert.throws(() => nextVersion('not-a-version'), /not a semantic version/);
});

test('desktop update archives exist only for Windows and Linux', () => {
  assert.equal(artifactNameFor('win32'), 'omgui-windows-x64.tar.gz');
  assert.equal(artifactNameFor('linux'), 'omgui-linux-x64.tar.gz');
  assert.throws(() => artifactNameFor('darwin'), /Windows and Linux/);
});

test('staged manifest matches the updater serde shape', () => {
  assert.deepEqual(buildStagedManifest({
    version: '0.2.0', artifactName: 'omgui-linux-x64.tar.gz', sha256: 'ab', size: 12, signatureName: 'omgui-linux-x64.tar.gz.sig',
  }), {
    product: 'app',
    version: '0.2.0',
    artifact_name: 'omgui-linux-x64.tar.gz',
    sha256: 'ab',
    size: 12,
    signature_name: 'omgui-linux-x64.tar.gz.sig',
    attestation_name: null,
    format: 'tar_gz',
  });
  assert.deepEqual(buildActive({ current: '0.2.0', previous: '0.1.0' }), {
    current: '0.2.0', previous: '0.1.0', restored_from: null,
  });
});

test('trusted updater keys are written as hex strings in the config schema', () => {
  assert.equal(
    buildConfigToml(['aa'.repeat(32)]),
    `version = 1\n\n[updater]\ntrusted_keys = ["${'aa'.repeat(32)}"]\n`,
  );
});

test('Ed25519 signatures are 64-byte hex over the 32-byte sha256 digest', () => {
  const key = createSigningKey();
  assert.match(key.publicKeyHex, /^[0-9a-f]{64}$/);
  const digest = createHash('sha256').update('managed artifact').digest();
  const signature = key.sign(digest);
  assert.match(signature, /^[0-9a-f]{128}$/);
  const spki = Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), Buffer.from(key.publicKeyHex, 'hex')]);
  const publicKey = createPublicKey({ key: spki, format: 'der', type: 'spki' });
  assert.equal(verify(null, digest, publicKey, Buffer.from(signature, 'hex')), true);
});

test('path containment folds Windows case and rejects sibling prefixes', () => {
  assert.equal(isPathContained('C:\\Temp\\root', 'C:\\Temp\\root\\payload\\omgui.exe', 'win32'), true);
  assert.equal(isPathContained('C:\\Temp\\ROOT', 'c:\\temp\\root\\payload\\omgui.exe', 'win32'), true);
  assert.equal(isPathContained('C:\\Temp\\root', 'C:\\Temp\\root-other\\omgui.exe', 'win32'), false);
  assert.equal(isPathContained('/tmp/root', '/tmp/root/payload/omgui', 'linux'), true);
  assert.equal(isPathContained('/tmp/root', '/tmp/root/../other/omgui', 'linux'), false);
  assert.equal(isPathContained('', '/tmp/root/omgui', 'linux'), false);
});

test('hard-linked trees keep source files safe from in-place writes in cases', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-update-tree-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const source = join(root, 'source');
  const dest = join(root, 'dest');
  mkdirSync(source);
  writeFileSync(join(source, 'file'), 'original');
  linkTree(source, dest, process.platform === 'win32' ? 'win32' : 'linux');
  writeFileSync(`${join(dest, 'file')}.replacement`, 'changed');
  renameSync(`${join(dest, 'file')}.replacement`, join(dest, 'file'));
  assert.equal(readFileSync(join(source, 'file'), 'utf8'), 'original');
  assert.equal(readFileSync(join(dest, 'file'), 'utf8'), 'changed');
});

test('markers are read only when they carry execPath, version and argv', t => {
  const root = mkdtempSync(join(tmpdir(), 'omgui-update-marker-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const file = join(root, 'marker.json');
  assert.equal(readMarker(file), null);
  writeFileSync(file, JSON.stringify({ execPath: '/x/omgui', version: '0.2.0', argv: ['/x/omgui'] }));
  assert.deepEqual(readMarker(file), { execPath: '/x/omgui', version: '0.2.0', argv: ['/x/omgui'] });
  writeFileSync(file, JSON.stringify({ execPath: '/x/omgui' }));
  assert.throws(() => readMarker(file), /invalid marker/);
  writeFileSync(file, '{');
  assert.throws(() => readMarker(file), /unreadable marker/);
});
