import assert from 'node:assert/strict';
import {test} from 'node:test';
import '../../../app/composition/extensions';
import {ExtensionRegistry, extensionRegistry, type ExtensionManifest} from '../../extensions/shared/api';
import {
  CORE_TILES, LEGACY_TILE_IDS, builtinKind, builtinTiles, isBuiltinTile, isCoreTile, resolveTileId, type Tile,
} from '../shared/api';
import {tileCategories, tileCategory, tileMetadata, tileScope} from './catalog';
import {tileChoices} from './model';

const first = 'user:clock:12345678-1234-1234-1234-123456789abc';
const second = 'user:clock:12345678-1234-1234-1234-123456789def';
const choices = [
  {value: 'chat#2'}, {value: 'files'}, {value: 'session'},
  {value: {id: 'clock'}}, {value: {id: 'chat'}},
] as const;

test('Hide open removes all copies of open kinds and distinguishes user tiles from built-ins', () => {
  const docked: Tile[] = ['chat', 'files#3'];
  const detached: Tile[] = [first, 'chat'];
  const hidden: Tile[] = [second];
  const placed = new Set([...docked, ...detached, ...hidden]);
  assert.deepEqual(tileChoices(choices, placed, 'chat', true), [{choice: choices[2]}, {choice: choices[4]}]);
  placed.delete(first);
  assert.equal(tileChoices(choices, placed, 'chat', true).length, 2);
  placed.delete(second);
  assert.equal(tileChoices(choices, placed, 'chat', true)[1].choice, choices[3]);
});

test('showing open kinds again restores quick switching between copies without changing catalog order', () => {
  const placed = new Set<Tile>(['chat', 'chat#3', first, second]);
  const visible = tileChoices(choices, placed, 'chat', false);
  assert.deepEqual(visible.map(({choice}) => choice), choices);
  assert.equal(visible[0].target, 'chat#3');
  assert.equal(visible[3].target, first);
  assert.equal(tileChoices(choices, placed, 'chat#3', false)[0].target, 'chat');
  assert.equal(tileChoices(choices, placed, first, false)[3].target, second);
});

test('the picker keeps the built-in order, categories, icons and lifecycles before extension tiles', () => {
  assert.deepEqual(tileCategories, ['View', 'Manage', 'Configuration']);
  assert.deepEqual(CORE_TILES.map(id => {
    const {icon, lifecycle} = tileMetadata(id);
    return [id, tileCategory(id), icon, lifecycle];
  }), [
    ['sidebar', 'View', 'viewColumns', 'retain'],
    ['chat', 'View', 'chat', 'slots'],
    ['files', 'View', 'folder', 'pause'],
    ['terminal', 'View', 'script', 'own'],
    ['process-manager', 'Manage', 'arrowsUpDown', 'own'],
    ['surfaces', 'View', 'viewColumns', 'own'],
    ['agents', 'Manage', 'viewColumns', 'own'],
    ['session', 'View', 'arrowsUpDown', 'own'],
    ['btw', 'View', 'chat', 'own'],
    ['tools', 'Configuration', 'wrench', 'pause'],
    ['sandbox', 'Configuration', 'folder', 'pause'],
    ['screen.models', 'Configuration', 'viewColumns', 'pause'],
    ['profiles', 'Configuration', 'wrench', 'pause'],
    ['peers', 'Manage', 'arrowsUpDown', 'pause'],
    ['blank', 'View', 'viewColumns', 'pause'],
  ]);
  const extensions = [...extensionRegistry.tileIds()];
  assert.ok(extensions.length);
  const tiles = builtinTiles();
  assert.deepEqual(tiles, [...CORE_TILES, ...extensions]);
  assert.equal(new Set(tiles).size, tiles.length);
  for (const id of tiles) {
    assert.ok(isBuiltinTile(id), id);
    assert.ok(tileScope(id)?.trim(), `missing scope for ${id}`);
    assert.ok(tileMetadata(id).title.trim(), `missing title for ${id}`);
    assert.ok(tileMetadata(id).icon.trim(), `missing icon for ${id}`);
  }
  assert.equal(tileMetadata('screen.models').title, 'OMP editor');
  assert.equal(tileCategory('process-manager#3'), 'Manage');
  assert.equal(tileCategory({id: 'profiles'}), 'View');
  for (const id of extensions) {
    assert.equal(isCoreTile(id), false);
    assert.equal(tileCategory(id), 'View');
    assert.equal(tileScope(id), 'Extension');
    for (const alias of extensionRegistry.tile(id)!.tile.legacyIds ?? []) assert.equal(resolveTileId(alias), id);
  }
});

test('every built-in ID is reserved against extension IDs and aliases', () => {
  const registry = new ExtensionRegistry();
  for (const id of CORE_TILES) {
    const owner = id.split('.')[0];
    const manifest = (tile: string, legacyIds?: string[]): ExtensionManifest => ({
      manifest: 1, id: owner, title: owner, version: '1', trust: 'bundled', enabledByDefault: true,
      entry: {runtime: 'js', main: 'index.js'}, permissions: [],
      contributes: {tiles: [{id: tile, legacyIds, title: tile, view: {kind: 'tree', entry: 'panel'}}]},
    });
    assert.throws(() => registry.register(manifest(id), CORE_TILES), /Reserved tile/);
    assert.throws(() => registry.register(manifest(owner + '.panel', [id]), CORE_TILES), /Invalid legacy tile/);
    assert.equal(registry.get(owner), undefined);
  }
});

test('legacy IDs resolve only through aliases and inherited object keys never become tiles', () => {
  for (const retired of ['appearance', 'buttons', 'screen.workflows', 'jobs', 'diff', 'screen.peers', 'composer', 'usage', 'harnesses', 'screen.updates', 'screen.agents', 'decisions', 'notes', 'remote-shell']) {
    assert.equal(isBuiltinTile(retired), false, retired);
  }
  assert.equal(LEGACY_TILE_IDS['screen.decisions'], 'session');
  for (const [alias, target] of Object.entries(LEGACY_TILE_IDS)) {
    assert.equal(isCoreTile(alias), false);
    assert.equal(resolveTileId(alias), target);
    assert.equal(isCoreTile(target), true);
    assert.ok(isBuiltinTile(target), `alias ${alias} points to unknown target ${target}`);
  }
  for (const key of ['__proto__', 'constructor', 'toString', 'hasOwnProperty']) {
    assert.equal(isCoreTile(key), false);
    assert.equal(resolveTileId(key), null);
    assert.equal(builtinKind(key + '#2'), undefined);
    assert.equal(tileScope(key), undefined);
    assert.equal(tileCategory(key), 'View');
  }
});
