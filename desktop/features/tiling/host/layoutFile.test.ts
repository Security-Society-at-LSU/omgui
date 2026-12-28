import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';
import { mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import '../../../app/composition/extensions';
import { MAX_LAYOUT_BYTES, parseStoredLayout } from '../../../app/composition/ipc';
import { loadLayout as loadLayoutFile, saveLayout } from './layoutFile';

const loadLayout = (dataDir: string, path: string) => loadLayoutFile({ dataDir, path, maxBytes: MAX_LAYOUT_BYTES, parse: parseStoredLayout });

const layout = {
  root: { type: 'pane', id: 'main', tabs: ['chat'], active: 'chat' },
  focus: 'main',
  locked: true,
  maximized: null,
};

async function layoutFile(t: TestContext, contents?: string) {
  const dir = await mkdtemp(join(tmpdir(), 'omgui-layout-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const path = join(dir, 'electron-layout.json');
  if (contents !== undefined) await writeFile(path, contents);
  return { dir, path };
}

test('a missing layout file loads nothing and reports nothing', async t => {
  const { dir, path } = await layoutFile(t);
  assert.deepEqual(await loadLayout(dir, path), { layout: null, recovery: null });
  assert.deepEqual(await readdir(dir), []);
});

test('a valid layout file loads unchanged without a copy', async t => {
  const { dir, path } = await layoutFile(t, JSON.stringify(layout));
  assert.deepEqual(await loadLayout(dir, path), { layout, recovery: null });
  assert.deepEqual(await readdir(dir), ['electron-layout.json']);
});

test('an unreadable layout file is moved aside before the default can overwrite it', async t => {
  const corrupt = '{"root": {"type": "pane"';
  const { dir, path } = await layoutFile(t, corrupt);
  const { layout: loaded, recovery } = await loadLayout(dir, path);
  assert.equal(loaded, null);
  assert.equal(recovery?.kind, 'unreadable');
  assert.ok(recovery.backup);
  assert.match(basename(recovery.backup), /^electron-layout\.json\.invalid-/);
  assert.deepEqual(await readdir(dir), [basename(recovery.backup)]);
  assert.equal(await readFile(recovery.backup, 'utf8'), corrupt);
  assert.deepEqual(await loadLayout(dir, path), { layout: null, recovery: null });
});

test('a repaired layout keeps the original file and saves the repair once', async t => {
  const original = JSON.stringify({ ...layout, theme: 'dark', root: { ...layout.root, tabs: ['chat', 'retired-tile'] } });
  const { dir, path } = await layoutFile(t, original);
  const { layout: loaded, recovery } = await loadLayout(dir, path);
  assert.deepEqual(loaded, layout);
  assert.equal(recovery?.kind, 'repaired');
  assert.ok(recovery.backup);
  assert.match(basename(recovery.backup), /^electron-layout\.json\.before-repair-/);
  assert.equal(await readFile(recovery.backup, 'utf8'), original);
  assert.deepEqual(JSON.parse(await readFile(path, 'utf8')), layout);
  assert.deepEqual(await loadLayout(dir, path), { layout, recovery: null });
  assert.equal((await readdir(dir)).length, 2);
});

test('an over-limit layout is moved aside with every byte intact before parsing', async t => {
  const original = JSON.stringify(layout);
  const { dir, path } = await layoutFile(t, original);
  const { recovery } = await loadLayoutFile({
    dataDir: dir,
    path,
    maxBytes: Buffer.byteLength(original) - 1,
    parse: () => assert.fail('oversized layout reached the parser'),
  });
  assert.equal(recovery?.kind, 'unreadable');
  assert.ok(recovery.backup);
  assert.equal(await readFile(recovery.backup, 'utf8'), original);
  assert.deepEqual(await readdir(dir), [basename(recovery.backup)]);
});

test('failure while encoding a layout retains the old file and removes the temporary', async t => {
  const original = JSON.stringify(layout);
  const { dir, path } = await layoutFile(t, original);
  const broken = {
    root: { type: 'pane' as const, id: 'main', tabs: ['chat' as const], active: 'chat' as const },
    focus: 'main',
    locked: false,
    maximized: null,
    toJSON() { throw new Error('layout encoding failed'); },
  };
  await assert.rejects(saveLayout(dir, path, broken), /layout encoding failed/);
  assert.equal(await readFile(path, 'utf8'), original);
  assert.deepEqual(await readdir(dir), [basename(path)]);
});
