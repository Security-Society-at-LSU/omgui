import assert from 'node:assert/strict';
import { test } from 'node:test';
import '../../../app/composition/extensions';
import type {ProfileLayout} from '../../profiles/shared/api';
import {builtinTiles, builtinKind, nextBuiltinInstance, isBuiltinTile, LEGACY_TILE_IDS, type LayoutState, type Pane, type Split, type Tile, type Tree} from '../shared/api';
import {decodeLayout, defaultLayout, findNode, MAX_LAYOUT_TILES, repairLayout} from '../shared/layout';
import {parseLayout, parseSavedLayout} from '../shared/wiring';
import {tileMetadata, describeTile, tileScope} from './catalog';
import {adjacentPaneInDirection, minimumExtent, reducer, revealTileAction, tileLifecycle, updateLayout, visibleTiles, type LayoutAction} from './model';
import {electronLayoutToProfileLayout, profileLayoutForSave, profileLayoutToElectronLayout, profileTabToTile, restoreLayoutSnapshot, storedLayout} from './profileLayout';

test('visible tiles include detached tabs even when their pane shows a different tab', () => {
  const files: Pane = {type: 'pane', id: 'a', active: 'files', tabs: ['files', 'btw']};
  const chat: Pane = {type: 'pane', id: 'b', active: 'chat', tabs: ['chat']};
  const panes = [files, chat];
  assert.deepEqual([...visibleTiles(panes, undefined, false, ['btw'])], ['btw', 'files', 'chat']);
  assert.deepEqual([...visibleTiles(panes, files, false, ['files'])], ['files']);
  assert.deepEqual([...visibleTiles(panes, files, true, [])], ['chat']);
  assert.deepEqual([...visibleTiles(panes, undefined, true, ['btw'])], ['btw', 'chat']);
});

test('hidden terminals keep their first-visit order and copies retire after their final placement', () => {
  const pane: Pane = {type: 'pane', id: 'main', active: 'terminal', tabs: ['terminal', 'terminal#2', 'files']};
  const first = tileLifecycle({panes: [pane]});
  assert.deepEqual([...first.attachments], [['terminal', 'pane']]);
  const second = tileLifecycle({panes: [{...pane, active: 'terminal#2'}], mounted: first.attachments});
  assert.equal(second.canClose, true);
  assert.deepEqual(second.portals, ['terminal', 'terminal#2']);
  assert.equal(second.attachments.get('terminal'), 'hidden');

  const chat: Pane = {type: 'pane', id: 'chat', active: 'chat', tabs: ['chat']};
  const hidden = tileLifecycle({panes: [chat], hidden: [pane], mounted: second.attachments});
  assert.equal(hidden.canClose, false);
  assert.deepEqual(hidden.portals, ['terminal', 'terminal#2', 'chat']);
  assert.equal(hidden.attachments.get('terminal#2'), 'hidden');
  assert.equal(hidden.attachments.has('files'), false);
  const closed = tileLifecycle({panes: [chat], mounted: hidden.attachments});
  assert.deepEqual([...closed.attachments], [['terminal', 'hidden'], ['chat', 'pane']]);
});

test('detached windows win over maximized and compact panes without duplicating their portals', () => {
  const pane: Pane = {type: 'pane', id: 'main', active: 'terminal#2', tabs: ['terminal#2', 'files']};
  const windows = new Map<Tile, object>([['terminal#2', {}], ['files', {}]]);
  const maximized = tileLifecycle({panes: [pane], maximized: pane, windows});
  assert.deepEqual([...maximized.attachments], [['terminal#2', 'window'], ['files', 'window']]);
  assert.deepEqual(maximized.portals, ['terminal#2', 'files']);
  const compact = tileLifecycle({panes: [pane], maximized: pane, compact: true, windows, mounted: maximized.attachments});
  assert.deepEqual([...compact.visible], ['terminal#2', 'files', 'chat']);
  assert.equal(compact.placed.has('chat'), false);
  assert.equal(compact.attachments.get('chat'), 'pane');
  const detached = tileLifecycle({panes: [], windows, mounted: compact.attachments});
  assert.equal(detached.attachments.get('terminal#2'), 'window');
  assert.equal(detached.portals.filter(tile => tile === 'terminal#2').length, 1);
  const closed = tileLifecycle({panes: [], mounted: detached.attachments});
  assert.equal(closed.attachments.has('terminal#2'), false);
  assert.equal(closed.portals.includes('terminal#2'), false);
  const redocked = tileLifecycle({panes: [pane], mounted: compact.attachments});
  assert.equal(redocked.hostsChanged, false);
  assert.deepEqual([...redocked.attachments], [['terminal#2', 'pane'], ['files', 'hidden'], ['chat', 'hidden']]);
});

test('a discarded render cannot register visits or remove the current user host', () => {
  const tile = 'user:status:00000000-0000-0000-0000-000000000001';
  const pane: Pane = {type: 'pane', id: 'main', active: tile, tabs: [tile, 'files']};
  const current = tileLifecycle({panes: [pane]});
  assert.equal(current.instanceIds.get(tile), 'status');
  assert.deepEqual(current.portals, [tile]);
  const abandoned = tileLifecycle({
    panes: [{...pane, active: 'files', tabs: ['files']}],
    mounted: current.attachments,
  });
  assert.equal(abandoned.hostsChanged, true);
  assert.deepEqual([...abandoned.attachments], [['files', 'pane']]);
  assert.deepEqual([...current.attachments], [[tile, 'pane']]);
  const compact = tileLifecycle({panes: [pane], compact: true, mounted: current.attachments});
  assert.deepEqual([...compact.attachments], [[tile, 'hidden'], ['chat', 'pane']]);
  assert.deepEqual(compact.portals, ['chat']);
  const restored = tileLifecycle({panes: [pane], mounted: compact.attachments});
  assert.equal(restored.hostsChanged, false);
  assert.deepEqual(restored.portals, ['chat', tile]);
});

function pane(tree: Tree): Pane {
  assert.ok(tree.type === 'pane');
  return tree;
}

function split(tree: Tree): Split {
  assert.ok(tree.type === 'split');
  return tree;
}

test('a blank pane survives reload and is filled, not stacked, by the first open or drop', () => {
  const layout = {main: {tabs: ['blank'], active: 0}, hidden: [], windows: []};
  const state = decodeLayout(profileLayoutToElectronLayout(layout));
  assert.deepEqual(electronLayoutToProfileLayout(state), layout);
  const opened = reducer(state, {type: 'open', pane: state.focus, tile: 'chat'});
  assert.deepEqual(pane(opened.root).tabs, ['chat']);
  const beside = reducer(state, {type: 'move', pane: state.focus, tile: 'files', zone: 'right'});
  const dropped = reducer(beside, {type: 'move', pane: state.focus, tile: 'files', zone: 'center'});
  assert.deepEqual(pane(dropped.root).tabs, ['files']);
  assert.deepEqual(electronLayoutToProfileLayout(state), layout);
});

test('same-pane drops insert before the named tab in either direction', () => {
  let state = defaultLayout();
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'profiles'});
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'session'});
  const original = state;
  state = reducer(state, {type: 'move', tile: 'chat', pane: 'chat', zone: 'center', before: 'session'});
  assert.deepEqual(pane(split(state.root).second).tabs, ['profiles', 'chat', 'session']);
  state = reducer(state, {type: 'move', tile: 'session', pane: 'chat', zone: 'center', before: 'profiles'});
  assert.deepEqual(pane(split(state.root).second).tabs, ['session', 'profiles', 'chat']);
  state = reducer(state, {type: 'move', tile: 'session', pane: 'chat', zone: 'center'});
  assert.deepEqual(pane(split(state.root).second).tabs, ['profiles', 'chat', 'session']);
  state = reducer(state, {type: 'move', tile: 'chat', pane: 'chat', zone: 'center', before: 'chat'});
  assert.deepEqual(pane(split(state.root).second).tabs, ['profiles', 'chat', 'session']);
  assert.equal(pane(split(state.root).second).active, 'chat');
  assert.deepEqual(pane(split(original.root).second).tabs, ['chat', 'profiles', 'session']);
});

test('cross-pane drops that empty the source collapse the divider without losing the destination', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'chat', tile: 'profiles'});
  state = reducer(state, {type: 'move', pane: 'chat', tile: 'sidebar', zone: 'center', before: 'profiles'});
  assert.deepEqual(state.root, {type: 'pane', id: 'chat', tabs: ['chat', 'sidebar', 'profiles'], active: 'sidebar'});
  assert.equal(state.focus, 'chat');
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'profiles'});
  assert.deepEqual(pane(state.root).tabs, ['chat', 'sidebar', 'profiles']);
  assert.equal(pane(state.root).active, 'profiles');
});

test('each edge splits only its target and places the new tile on the requested side', () => {
  const state = defaultLayout();
  for (const [zone, axis, newFirst] of [
    ['left', 'row', true], ['right', 'row', false], ['top', 'column', true], ['bottom', 'column', false],
  ] as const) {
    const action = {type: 'move', tile: 'profiles', pane: 'chat', zone} as const;
    const moved = reducer(state, action);
    const root = split(moved.root);
    const nested = split(root.second);
    const jobs = pane(newFirst ? nested.first : nested.second);
    const chat = pane(newFirst ? nested.second : nested.first);
    assert.equal(nested.axis, axis, zone);
    assert.equal(chat.id, 'chat', zone);
    assert.equal(jobs.active, 'profiles', zone);
    assert.equal(moved.focus, jobs.id, zone);
    assert.equal(pane(root.first).active, 'sidebar', zone);
    assert.deepEqual(moved, reducer(state, action), zone);
  }
});

test('a saved Files split reopens beside Chat without replacing it', () => {
  const state = reducer(defaultLayout(), {type: 'move', tile: 'files', pane: 'chat', zone: 'right'});
  const restored = decodeLayout(JSON.parse(JSON.stringify(state)));
  const pair = split(split(restored.root).second);
  assert.equal(pane(pair.first).active, 'chat');
  assert.equal(pane(pair.second).active, 'files');
  assert.equal(pair.axis, 'row');
});

test('edge drops never leave an empty source pane or duplicate an existing tile', () => {
  const initial = defaultLayout();
  assert.strictEqual(reducer(initial, {type: 'move', tile: 'chat', pane: 'chat', zone: 'bottom'}), initial);
  let state = reducer(initial, {type: 'open', pane: 'chat', tile: 'profiles'});
  state = reducer(state, {type: 'move', tile: 'profiles', pane: 'chat', zone: 'bottom'});
  const splitChat = split(split(state.root).second);
  assert.deepEqual(pane(splitChat.first).tabs, ['chat']);
  assert.deepEqual(pane(splitChat.second).tabs, ['profiles']);
  state = reducer(state, {type: 'move', tile: 'sidebar', pane: 'chat', zone: 'top'});
  const root = split(state.root);
  assert.equal(root.id, splitChat.id);
  assert.deepEqual(pane(root.second), pane(splitChat.second));
  assert.deepEqual(pane(split(root.first).first).tabs, ['sidebar']);
  assert.deepEqual(pane(split(root.first).second).tabs, ['chat']);
});

test('closing a tab retains the active neighbor, and closing a pane hands focus to its sibling', () => {
  let state = defaultLayout();
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'profiles'});
  state = reducer(state, {type: 'open', pane: 'chat', tile: 'session'});
  state = reducer(state, {type: 'select', pane: 'chat', tile: 'profiles'});
  const closedInactive = reducer(state, {type: 'close', tile: 'chat'});
  assert.equal(pane(split(closedInactive.root).second).active, 'profiles');
  state = reducer(state, {type: 'close', tile: 'profiles'});
  assert.equal(pane(split(state.root).second).active, 'session');
  state = reducer(state, {type: 'close', tile: 'session'});
  assert.equal(pane(split(state.root).second).active, 'chat');
  state = reducer(state, {type: 'maximize', pane: 'chat'});
  state = reducer(state, {type: 'close', tile: 'chat'});
  assert.equal(pane(state.root).active, 'sidebar');
  assert.equal(state.focus, 'sidebar');
  assert.equal(state.maximized, null);
  assert.strictEqual(reducer(state, {type: 'close', tile: 'sidebar'}), state);
});

test('resizing a nested divider clamps the ratio while leaving its outer divider intact', () => {
  const state = reducer(defaultLayout(), {type: 'move', tile: 'profiles', pane: 'chat', zone: 'bottom'});
  const root = split(state.root);
  const nested = split(root.second);
  const small = reducer(state, {type: 'resize', split: nested.id, ratio: -0.1});
  const large = reducer(small, {type: 'resize', split: nested.id, ratio: 1.1});
  assert.equal(split(split(small.root).second).ratio, 0.05);
  assert.equal(split(split(large.root).second).ratio, 0.95);
  assert.equal(split(large.root).ratio, root.ratio);
  assert.strictEqual(reducer(large, {type: 'resize', split: nested.id, ratio: NaN}), large);
});

test('locked layouts still allow tab selection and pane focus but reject edit actions', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'chat', tile: 'profiles'});
  state = reducer(state, {type: 'move', pane: 'chat', tile: 'session', zone: 'bottom'});
  const root = split(state.root);
  const decisions = pane(split(root.second).second);
  state = reducer(state, {type: 'hide', pane: decisions.id});
  state = reducer(state, {type: 'lock'});
  const edits: LayoutAction[] = [
    {type: 'move', pane: 'sidebar', tile: 'profiles', zone: 'center'},
    {type: 'resize', split: root.id, ratio: 0.7},
    {type: 'open', pane: 'sidebar', tile: 'session'},
    {type: 'replace', pane: 'chat', tile: 'session'},
    {type: 'swap', pane: 'chat', target: 'sidebar'},
    {type: 'close', tile: 'profiles'},
    {type: 'maximize', pane: 'chat'},
    {type: 'hide', pane: 'sidebar'},
    {type: 'restore', pane: decisions.id},
    {type: 'reset'},
  ];
  for (const action of edits) assert.strictEqual(reducer(state, action), state, action.type);
  state = reducer(state, {type: 'select', pane: 'chat', tile: 'chat'});
  assert.equal(pane(split(state.root).second).active, 'chat');
  state = reducer(state, {type: 'focus', pane: 'sidebar'});
  assert.equal(state.focus, 'sidebar');
  assert.deepEqual(reducer(reducer(state, {type: 'lock'}), {type: 'reset'}), defaultLayout());
});

test('maximize toggles without flattening splits and focusing another pane restores the grid', () => {
  const state = defaultLayout();
  const maximized = reducer(state, {type: 'maximize', pane: 'sidebar'});
  assert.equal(maximized.maximized, 'sidebar');
  const restored = reducer(maximized, {type: 'maximize', pane: 'sidebar'});
  assert.equal(restored.maximized, null);
  assert.deepEqual(restored.root, state.root);
  const focused = reducer(maximized, {type: 'select', pane: 'chat', tile: 'chat'});
  assert.equal(focused.maximized, null);
  assert.equal(focused.focus, 'chat');
});

test('hiding and restoring a stack round-trips its order, active tile and original placement', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'sidebar', tile: 'profiles'});
  state = reducer(state, {type: 'move', pane: 'chat', tile: 'session', zone: 'bottom'});
  state = reducer(state, {type: 'resize', split: state.root.id, ratio: 0.37});
  state = reducer(state, {type: 'maximize', pane: 'sidebar'});
  const hidden = reducer(state, {type: 'hide', pane: 'sidebar'});
  assert.deepEqual(hidden.root, split(state.root).second);
  assert.equal(hidden.maximized, null);
  assert.equal(hidden.focus, 'chat');
  const fromDisk = parseLayout(JSON.parse(JSON.stringify(hidden)));
  assert.ok(fromDisk);
  const restored = reducer(fromDisk, {type: 'restore', pane: 'sidebar'});
  assert.deepEqual(restored.root, state.root);
  assert.equal(restored.focus, 'sidebar');
  assert.deepEqual(restored.hidden, []);
  const revealed = reducer(fromDisk, {type: 'open', pane: 'chat', tile: 'sidebar'});
  assert.deepEqual(pane(split(revealed.root).first).tabs, ['sidebar', 'profiles']);
  assert.equal(pane(split(revealed.root).first).active, 'sidebar');
});

test('restoring beside a missing sibling uses current focus, not a new pane with a recycled ID', () => {
  let state = reducer(defaultLayout(), {type: 'move', pane: 'chat', tile: 'profiles', zone: 'top'});
  const formerSibling = pane(split(split(state.root).second).first).id;
  state = reducer(state, {type: 'hide', pane: 'chat'});
  state = reducer(state, {type: 'close', tile: 'profiles'});
  assert.strictEqual(reducer(state, {type: 'hide', pane: 'sidebar'}), state);
  state = reducer(state, {type: 'move', pane: 'sidebar', tile: 'session', zone: 'right'});
  assert.notEqual(pane(split(state.root).second).id, formerSibling);
  state = reducer(state, {type: 'focus', pane: 'sidebar'});
  const restored = reducer(state, {type: 'restore', pane: 'chat'});
  const root = split(restored.root);
  const restoredBranch = split(root.first);
  assert.equal(restoredBranch.axis, 'column');
  assert.equal(pane(restoredBranch.first).active, 'sidebar');
  assert.equal(pane(restoredBranch.second).active, 'chat');
  assert.equal(pane(root.second).active, 'session');
});

test('swap moves stacks without changing their divider; replace affects only the active slot', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'sidebar', tile: 'profiles'});
  const root = split(state.root);
  state = reducer(state, {type: 'swap', pane: 'sidebar', target: 'chat'});
  assert.deepEqual(state.root, {...root, first: root.second, second: root.first});
  assert.strictEqual(reducer(state, {type: 'replace', pane: 'sidebar', tile: 'chat'}), state);
  state = reducer(state, {type: 'replace', pane: 'sidebar', tile: 'session'});
  assert.deepEqual(split(state.root).second, {type: 'pane', id: 'sidebar', tabs: ['sidebar', 'session'], active: 'session'});
});

test('placing a hidden tab in another pane keeps the remaining hidden tabs restorable', () => {
  let state = reducer(defaultLayout(), {type: 'open', pane: 'sidebar', tile: 'profiles'});
  state = reducer(state, {type: 'hide', pane: 'sidebar'});
  state = reducer(state, {type: 'replace', pane: 'chat', tile: 'profiles'});
  assert.deepEqual(pane(state.root).tabs, ['profiles']);
  state = reducer(state, {type: 'restore', pane: 'sidebar'});
  assert.deepEqual(split(state.root).first, {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'});
  assert.equal(pane(split(state.root).second).active, 'profiles');
});

test('a previously saved hidden stack without placement can be restored beside the focused pane', () => {
  const state = defaultLayout();
  const hidden = pane(split(state.root).first);
  const root = pane(split(state.root).second);
  const previous = parseLayout({...state, root, hidden: [hidden]});
  assert.ok(previous);
  const restored = reducer(previous, {type: 'restore', pane: hidden.id});
  assert.deepEqual(split(restored.root).first, root);
  assert.deepEqual(split(restored.root).second, hidden);
});

test('persistence rejects structurally invalid layouts and decode repairs what it can', () => {
  const state = defaultLayout();
  const root = split(state.root);
  const extra = {type: 'pane', id: 'extra', active: 'profiles', tabs: ['profiles']};
  const malformedCases: [string, unknown][] = [
    ['non-object root', null],
    ['array root', []],
    ['missing required state field', {root: state.root, focus: state.focus, locked: false}],
    ['invalid locked flag', {...state, locked: 'false'}],
    ['invalid maximized type', {...state, maximized: 42}],
    ['missing pane focus', {...state, focus: 'missing'}],
    ['split as focus', {...state, focus: root.id}],
    ['split as maximized pane', {...state, maximized: root.id}],
    ['empty pane', {...state, root: {...root, first: {...root.first, tabs: []}}}],
    ['non-string tab', {...state, root: {...root, second: {...root.second, tabs: [42], active: 'chat'}}}],
    ['empty string tab', {...state, root: {...root, second: {...root.second, tabs: [''], active: 'chat'}}}],
    ['oversized tab id', {...state, root: {...root, second: {...root.second, tabs: ['x'.repeat(257)], active: 'chat'}}}],
    ['non-string active', {...state, root: {...root, first: {...root.first, active: null}}}],
    ['empty string active', {...state, root: {...root, first: {...root.first, active: ''}}}],
    ['invalid split axis', {...state, root: {...root, axis: 'diagonal'}}],
    ['duplicate id across node kinds', {...state, root: {...root, first: {...root.first, id: root.id}}}],
    ['oversized id', {...state, root: {...root, id: 'a'.repeat(65)}}],
    ['invalid split ratio', {...state, root: {...root, ratio: 1}}],
    ['non-finite split ratio', {...state, root: {...root, ratio: Infinity}}],
    ['unknown state field', {...state, settingsPath: '/elsewhere'}],
    ['non-array hidden', {...state, hidden: {}}],
    ['id shared with a hidden pane', {...state, hidden: [{...extra, id: 'chat'}]}],
    ['hidden placement claims a visible split id', {...state, hidden: [{...extra, placement: {split: root.id, beside: 'chat', axis: 'row', ratio: 0.5, after: true}}]}],
    ['hidden placement with invalid ratio', {...state, hidden: [{...extra, placement: {split: 's1', beside: 'chat', axis: 'row', ratio: 0.01, after: true}}]}],
  ];
  for (const [reason, invalid] of malformedCases) {
    assert.equal(parseLayout(invalid), null, reason);
    if (reason === 'non-object root' || reason === 'array root') {
      assert.equal(repairLayout(invalid), null, reason);
      assert.deepEqual(decodeLayout(invalid), state, reason);
      continue;
    }
    const repaired = repairLayout(invalid);
    assert.equal(repaired?.repaired, true, reason);
    assert.deepEqual(parseLayout(repaired.layout), repaired.layout, reason);
  }

  const strictOnlyCases: [string, unknown][] = [
    ['unknown tile', {...state, root: {...root, second: {...root.second, tabs: ['mail'], active: 'mail'}}}],
    ['active tab absent from pane', {...state, root: {...root, first: {...root.first, active: 'session'}}}],
    ['duplicate tab in one pane', {...state, root: {...root, second: {...root.second, tabs: ['chat', 'chat']}}}],
    ['duplicate tile across panes', {...state, root: {...root, second: {...root.second, tabs: ['chat', 'sidebar']}}}],
    ['tab shared with a hidden pane', {...state, hidden: [{...extra, tabs: ['profiles', 'chat']}]}],
  ];
  for (const [reason, invalid] of strictOnlyCases) {
    assert.equal(parseLayout(invalid), null, reason);
  }
});

test('catalog entries have unique IDs, titles and icons, and aliases target catalog entries', () => {
  assert.equal(MAX_LAYOUT_TILES, 64);
  const tiles = builtinTiles();
  assert.equal(new Set(tiles).size, tiles.length);
  for (const requiredId of ['agents', 'session', 'btw', 'tools', 'sandbox', 'process-manager', 'surfaces', 'screen.models', 'profiles', 'peers']) {
    assert.ok(isBuiltinTile(requiredId), `missing catalog entry ${requiredId}`);
  }
  for (const id of builtinTiles()) {
    assert.ok(tileScope(id)?.trim(), `missing scope for ${id}`);
    assert.ok(tileMetadata(id).title.trim(), `missing title for ${id}`);
    assert.ok(tileMetadata(id).icon.trim(), `missing icon for ${id}`);
  }
  for (const retired of ['appearance', 'buttons', 'screen.workflows', 'jobs', 'diff', 'screen.peers', 'composer', 'usage', 'harnesses', 'screen.updates', 'screen.agents', 'decisions', 'notes', 'remote-shell']) {
    assert.equal(isBuiltinTile(retired), false, retired);
  }
  assert.equal(LEGACY_TILE_IDS['screen.decisions'], 'session');
  assert.equal(tileMetadata('screen.models').title, 'OMP editor');
  for (const [alias, target] of Object.entries(LEGACY_TILE_IDS)) {
    assert.ok(isBuiltinTile(target), `alias ${alias} points to unknown target ${target}`);
  }
});

test('picker descriptions explain the same scope when adding, revealing or restoring a tile', () => {
  for (const action of ['Add tile', 'In layout', 'Hidden', 'Detached']) {
    assert.equal(describeTile('btw', action), `OMP session: ${action}`);
    assert.equal(describeTile('agents', action), `Session: ${action}`);
    assert.equal(describeTile('screen.models', action), `Models, providers, agents and workflows: ${action}`);
    assert.equal(describeTile('sandbox', action), `App and OMP workers: ${action}`);
    assert.equal(describeTile('sidebar', action), `Workspace: ${action}`);
  }
  assert.equal(describeTile({id: 'agents', title: 'Agent Definitions'}, 'Add tile'), 'Add tile');
  assert.equal(describeTile('user:agents:12345678-1234-1234-1234-123456789abc', 'In layout'), 'In layout');
});

test('merged tiles restore once and save with canonical IDs', () => {
  for (const id of ['notes', 'decisions', 'jobs', 'session-activity', 'screen.sessions']) assert.equal(profileTabToTile(id), 'session');
  assert.equal(profileTabToTile('diff'), 'files');
  assert.equal(profileTabToTile('screen.peers'), 'peers');
  assert.equal(profileTabToTile('screen.projects'), 'sidebar');
  assert.equal(profileTabToTile('remote-shell'), 'terminal');
  const tabs = ['notes', 'decisions', 'session', 'screen.agents', 'screen.models', 'session-activity', 'screen.workflows', 'diff', 'files'];
  const state = profileLayoutToElectronLayout({main: {tabs, active: 3}, hidden: [], windows: []});
  assert.deepEqual(pane(state.root).tabs, ['session', 'screen.models', 'files']);
  assert.equal(pane(state.root).active, 'screen.models');
  assert.deepEqual(electronLayoutToProfileLayout(state).main, {tabs: ['session', 'screen.models', 'files'], active: 1});
  assert.equal(profileTabToTile('screen.workflows'), 'screen.models');
  assert.equal(profileTabToTile('screen.agents'), 'screen.models');
});

test('old Composer tabs give way to the existing Chat pane or restore Chat when it was missing', () => {
  const main: ProfileLayout['main'] = {split: 'column', ratio: 0.2,
    a: {tabs: ['composer'], active: 0}, b: {tabs: ['files', 'chat'], active: 0}};
  const restored = profileLayoutToElectronLayout({main, hidden: [], windows: []});
  assert.deepEqual(restored.root, {type: 'pane', id: 'pane-2', tabs: ['files', 'chat'], active: 'files'});
  assert.equal(restored.focus, 'pane-2');
  const root = {type: 'pane', id: 'input', active: 'composer', tabs: ['composer', 'composer#2']};
  const legacy = {root, focus: 'input', locked: false, maximized: null};
  assert.equal(parseLayout(legacy), null);
  assert.deepEqual(decodeLayout(legacy), {...legacy, root: {...root, tabs: ['chat'], active: 'chat'}});
  const split = {...legacy, root: {type: 'split', id: 'both', axis: 'row', ratio: 0.2,
    first: root, second: {type: 'pane', id: 'messages', active: 'chat#2', tabs: ['chat#2']}}};
  assert.deepEqual(decodeLayout(split), {...legacy, root: split.root.second, focus: 'messages'});
});

test('decodeLayout aliases legacy tile IDs while parseLayout stays strict', () => {
  const base = defaultLayout();
  const root = split(base.root);
  const raw = {
    ...base,
    root: {
      ...root,
      second: {type: 'pane', id: 'chat', tabs: ['chat', 'screen.decisions'], active: 'screen.decisions'},
    },
    hidden: [{type: 'pane', id: 'extra', tabs: ['btw'], active: 'btw'}],
  };
  assert.equal(parseLayout(raw), null);
  const decoded = decodeLayout(raw);
  assert.deepEqual(pane(split(decoded.root).second), {
    type: 'pane',
    id: 'chat',
    tabs: ['chat', 'session'],
    active: 'session',
  });

  const hiddenAlias = {
    ...base,
    hidden: [{type: 'pane', id: 'extra', tabs: ['screen.decisions'], active: 'screen.decisions'}],
  };
  assert.equal(parseLayout(hiddenAlias), null);
  assert.deepEqual(decodeLayout(hiddenAlias).hidden, [
    {type: 'pane', id: 'extra', tabs: ['session'], active: 'session'},
  ]);
});

test('decodeLayout drops duplicate tabs from aliases keeping first and repairs active', () => {
  const base = defaultLayout();
  const root = split(base.root);

  const aliasFirst = {
    ...base,
    root: {
      ...root,
      second: {type: 'pane', id: 'chat', tabs: ['screen.decisions', 'session'], active: 'screen.decisions'},
    },
  };
  assert.deepEqual(pane(split(decodeLayout(aliasFirst).root).second), {
    type: 'pane',
    id: 'chat',
    tabs: ['session'],
    active: 'session',
  });

  const canonicalFirst = {
    ...base,
    root: {
      ...root,
      second: {type: 'pane', id: 'chat', tabs: ['session', 'screen.decisions'], active: 'screen.decisions'},
    },
  };
  assert.deepEqual(pane(split(decodeLayout(canonicalFirst).root).second), {
    type: 'pane',
    id: 'chat',
    tabs: ['session'],
    active: 'session',
  });

  const crossPaneRepair = {
    ...base,
    root: {
      ...root,
      first: {type: 'pane', id: 'sidebar', tabs: ['sidebar', 'session'], active: 'sidebar'},
      second: {type: 'pane', id: 'chat', tabs: ['screen.decisions', 'chat'], active: 'screen.decisions'},
    },
  };
  const repaired = decodeLayout(crossPaneRepair);
  assert.deepEqual(pane(split(repaired.root).first).tabs, ['sidebar', 'session']);
  assert.deepEqual(pane(split(repaired.root).second), {
    type: 'pane',
    id: 'chat',
    tabs: ['chat'],
    active: 'chat',
  });

  const crossPaneCollapse = {
    ...base,
    focus: 'chat',
    root: {
      ...root,
      first: {type: 'pane', id: 'sidebar', tabs: ['session'], active: 'session'},
      second: {type: 'pane', id: 'chat', tabs: ['screen.decisions'], active: 'screen.decisions'},
    },
  };
  const collapsed = decodeLayout(crossPaneCollapse);
  assert.deepEqual(collapsed.root, {type: 'pane', id: 'sidebar', tabs: ['session'], active: 'session'});
  assert.equal(collapsed.focus, 'sidebar');

  const hiddenDuplicate = {
    ...base,
    root: {
      ...root,
      second: {type: 'pane', id: 'chat', tabs: ['chat', 'session'], active: 'chat'},
    },
    hidden: [
      {type: 'pane', id: 'h1', tabs: ['screen.decisions', 'btw'], active: 'screen.decisions'},
      {type: 'pane', id: 'h2', tabs: ['screen.decisions'], active: 'screen.decisions'},
    ],
  };
  const decodedHidden = decodeLayout(hiddenDuplicate);
  assert.deepEqual(decodedHidden.hidden, [
    {type: 'pane', id: 'h1', tabs: ['btw'], active: 'btw'},
  ]);
});

test('decodeLayout drops unknown tabs, collapses empty panes and splits, and keeps focus valid', () => {
  const base = defaultLayout();
  const root = split(base.root);

  const partial = {
    ...base,
    root: {
      ...root,
      second: {type: 'pane', id: 'chat', tabs: ['unknown.a', 'chat', 'unknown.b'], active: 'unknown.a'},
    },
  };
  assert.deepEqual(pane(split(decodeLayout(partial).root).second), {
    type: 'pane',
    id: 'chat',
    tabs: ['chat'],
    active: 'chat',
  });

  const focusedSecondCollapsed = {
    ...base,
    focus: 'chat',
    maximized: 'chat',
    root: {
      ...root,
      second: {type: 'pane', id: 'chat', tabs: ['mail'], active: 'mail'},
    },
  };
  assert.deepEqual(decodeLayout(focusedSecondCollapsed), {
    root: {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'},
    focus: 'sidebar',
    locked: false,
    maximized: null,
  });

  const focusedFirstNested = {
    ...base,
    focus: 'dead',
    maximized: 'notesPane',
    root: {
      type: 'split',
      id: 'outer',
      axis: 'row',
      ratio: 0.3,
      first: {type: 'pane', id: 'dead', tabs: ['unknown.models'], active: 'unknown.models'},
      second: {
        type: 'split',
        id: 'inner',
        axis: 'column',
        ratio: 0.5,
        first: {type: 'pane', id: 'chat', tabs: ['chat'], active: 'chat'},
        second: {type: 'pane', id: 'notesPane', tabs: ['btw'], active: 'btw'},
      },
    },
  };
  const collapsedLeft = decodeLayout(focusedFirstNested);
  assert.equal(collapsedLeft.focus, 'chat');
  assert.equal(collapsedLeft.maximized, 'notesPane');
  assert.equal(split(collapsedLeft.root).id, 'inner');

  const focusPreservedAcrossBranchCollapse = {
    ...base,
    focus: 'chat',
    root: {
      type: 'split',
      id: 'outer',
      axis: 'row',
      ratio: 0.3,
      first: {
        type: 'split',
        id: 'leftSplit',
        axis: 'column',
        ratio: 0.5,
        first: {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'},
        second: {type: 'pane', id: 'dead', tabs: ['unknown.only'], active: 'unknown.only'},
      },
      second: {type: 'pane', id: 'chat', tabs: ['chat'], active: 'chat'},
    },
  };
  const preserved = decodeLayout(focusPreservedAcrossBranchCollapse);
  assert.equal(preserved.focus, 'chat');
  assert.deepEqual(pane(split(preserved.root).first), {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'});

  const hiddenCollapsed = {
    ...base,
    hidden: [
      {type: 'pane', id: 'deadHidden', tabs: ['unknown.one'], active: 'unknown.one'},
      {type: 'pane', id: 'notesHidden', tabs: ['unknown.two', 'btw'], active: 'unknown.two'},
    ],
  };
  assert.deepEqual(decodeLayout(hiddenCollapsed).hidden, [
    {type: 'pane', id: 'notesHidden', tabs: ['btw'], active: 'btw'},
  ]);

  const allUnknown = {
    ...base,
    root: {
      ...root,
      first: {type: 'pane', id: 'sidebar', tabs: ['unknown.a'], active: 'unknown.a'},
      second: {type: 'pane', id: 'chat', tabs: ['unknown.b'], active: 'unknown.b'},
    },
  };
  assert.deepEqual(decodeLayout(allUnknown), base);
});

test('built-in copies retain their own tabs, placements and identity across both layout formats', () => {
  for (const kind of builtinTiles()) {
    if (kind === 'blank') continue;
    const copy = nextBuiltinInstance(kind, new Set([kind]))!;
    assert.equal(copy, `${kind}#2`);
    assert.equal(builtinKind(copy), kind);
    assert.equal(tileScope(copy), tileScope(kind));
    let state = reducer(defaultLayout(), {type: 'open', tile: kind});
    state = reducer(state, {type: 'move', pane: 'chat', tile: copy, zone: 'right'});
    assert.equal(pane(split(split(state.root).second).second).active, copy);
    state = reducer(state, {type: 'hide', pane: state.focus});
    assert.deepEqual(parseLayout(state), state);
    assert.deepEqual(decodeLayout(state), state);
    const profile = electronLayoutToProfileLayout(state);
    assert.deepEqual(electronLayoutToProfileLayout(profileLayoutToElectronLayout(profile)), profile);
    assert.equal(nextBuiltinInstance(kind, new Set([kind, copy])), `${kind}#3`);
    const closed = reducer(state, {type: 'close', tile: copy});
    assert.ok(!closed.hidden?.length);
    assert.ok(pane(kind === 'sidebar' ? split(closed.root).first : split(closed.root).second).tabs.includes(kind));
  }
  for (const invalid of ['blank#2', 'chat#1', 'chat#02', 'chat#2#2', 'chat#65', 'unknown#2', 'chat#2\n']) {
    assert.equal(builtinKind(invalid), undefined);
    assert.equal(profileTabToTile(invalid), null);
  }
});

test('all-catalog tiles round-trip through persistence and decode', () => {
  let state = defaultLayout();
  for (const tile of builtinTiles()) {
    if (tile === 'sidebar' || tile === 'chat') continue;
    state = reducer(state, {type: 'open', pane: 'chat', tile});
  }
  const serialized = JSON.parse(JSON.stringify(state));
  assert.deepEqual(parseLayout(serialized), state);
  assert.deepEqual(decodeLayout(serialized), state);
  const allPlaced = [...pane(split(state.root).first).tabs, ...pane(split(state.root).second).tabs];
  assert.deepEqual(new Set(allPlaced), new Set(builtinTiles()));
});

const counter = (n: number): Tile => `user:counter:d76a91e2-4dd9-4852-8a1e-${String(n).padStart(12, '0')}`;

test('copies of one definition move, hide and restore by instance key without a catalog', () => {
  const first = counter(1);
  const second = counter(2);
  let state = reducer(defaultLayout(), {type: 'open', pane: 'chat', tile: first});
  state = reducer(state, {type: 'open', pane: 'chat', tile: second});
  state = reducer(state, {type: 'move', pane: 'chat', tile: first, zone: 'right'});
  const stack = pane(split(split(state.root).second).second);
  assert.deepEqual(pane(split(split(state.root).second).first).tabs, ['chat', second]);
  const hidden = reducer(state, {type: 'hide', pane: stack.id});
  const restored = decodeLayout(JSON.parse(JSON.stringify(hidden)));
  assert.deepEqual(restored.hidden?.[0].tabs, [first]);
  assert.equal(pane(split(restored.root).second).active, second);
  const reopened = reducer(restored, {type: 'restore', pane: stack.id});
  assert.deepEqual(reopened.root, state.root);
  assert.equal(parseLayout({...restored, hidden: [{...stack, tabs: [second], active: second}]}), null);
  assert.equal(parseLayout({...restored, hidden: [{...stack, tabs: ['user:../counter:bad'], active: 'user:../counter:bad'}]}), null);
});

test('valid layouts with many nested instances round-trip and cannot grow past the tab budget', () => {
  let state = defaultLayout();
  for (let i = 0; i < MAX_LAYOUT_TILES - 2; i++) {
    state = reducer(state, {type: 'move', pane: 'chat', tile: counter(i), zone: 'right'});
  }
  assert.deepEqual(parseLayout(JSON.parse(JSON.stringify(state))), state);
  const hidden = reducer(state, {type: 'hide', pane: state.focus});
  const tile = counter(MAX_LAYOUT_TILES);
  assert.equal(reducer(hidden, {type: 'open', pane: 'chat', tile}), hidden);
  assert.equal(reducer(hidden, {type: 'move', pane: 'chat', tile, zone: 'bottom'}), hidden);
  assert.deepEqual(reducer(hidden, {type: 'restore', pane: state.focus}).root, state.root);

  const oversized = {
    ...state,
    focus: 'chat',
    root: {type: 'pane', id: 'chat', active: 'chat', tabs: ['chat', ...Array.from({length: MAX_LAYOUT_TILES}, (_, i) => counter(i))]},
  };
  assert.equal(parseLayout(oversized), null);
  assert.deepEqual(decodeLayout(oversized), defaultLayout());
});

test('persistence accepts four nested panes but rejects deep or cyclic untrusted input', () => {
  let valid = reducer(defaultLayout(), {type: 'move', pane: 'chat', tile: 'profiles', zone: 'left'});
  valid = reducer(valid, {type: 'move', pane: 'chat', tile: 'session', zone: 'bottom'});
  assert.deepEqual(parseLayout(JSON.parse(JSON.stringify(valid))), valid);
  const state: LayoutState = defaultLayout();
  const leaf = split(state.root).first;
  let deep: Tree = leaf;
  for (let i = 0; i < 20_000; i++) {
    deep = {type: 'split', id: `deep-${i}`, axis: 'row', ratio: 0.5, first: deep, second: leaf};
  }
  assert.equal(parseLayout({...state, root: deep}), null);
  assert.deepEqual(decodeLayout({...state, root: deep}), state);
  const cycle = {...split(state.root)};
  cycle.first = cycle;
  assert.equal(parseLayout({...state, root: cycle}), null);
  assert.deepEqual(decodeLayout({...state, root: cycle}), state);
});

test('adjacentPaneInDirection navigates split geometry without wrapping', () => {
  const single: Tree = {type: 'pane', id: 'only', tabs: ['chat'], active: 'chat'};
  for (const direction of ['left', 'right', 'up', 'down'] as const) {
    assert.equal(adjacentPaneInDirection(single, 'only', direction), null, direction);
  }
  assert.equal(adjacentPaneInDirection(defaultLayout().root, 'missing', 'right'), null);

  const twoPane = defaultLayout().root;
  assert.equal(adjacentPaneInDirection(twoPane, 'sidebar', 'right'), 'chat');
  assert.equal(adjacentPaneInDirection(twoPane, 'sidebar', 'left'), null);
  assert.equal(adjacentPaneInDirection(twoPane, 'sidebar', 'up'), null);
  assert.equal(adjacentPaneInDirection(twoPane, 'sidebar', 'down'), null);
  assert.equal(adjacentPaneInDirection(twoPane, 'chat', 'left'), 'sidebar');
  assert.equal(adjacentPaneInDirection(twoPane, 'chat', 'right'), null);

  const asymmetric: Tree = {
    type: 'split',
    id: 'root',
    axis: 'row',
    ratio: 0.5,
    first: {
      type: 'split',
      id: 'left-col',
      axis: 'column',
      ratio: 0.2,
      first: {type: 'pane', id: 'tl', tabs: ['sidebar'], active: 'sidebar'},
      second: {type: 'pane', id: 'bl', tabs: ['btw'], active: 'btw'},
    },
    second: {
      type: 'split',
      id: 'right-col',
      axis: 'column',
      ratio: 0.6,
      first: {type: 'pane', id: 'tr', tabs: ['chat'], active: 'chat'},
      second: {type: 'pane', id: 'br', tabs: ['files'], active: 'files'},
    },
  };
  assert.equal(adjacentPaneInDirection(asymmetric, 'tl', 'right'), 'tr');
  assert.equal(adjacentPaneInDirection(asymmetric, 'tl', 'down'), 'bl');
  assert.equal(adjacentPaneInDirection(asymmetric, 'tl', 'up'), null);
  assert.equal(adjacentPaneInDirection(asymmetric, 'tl', 'left'), null);

  assert.equal(adjacentPaneInDirection(asymmetric, 'bl', 'right'), 'br');
  assert.equal(adjacentPaneInDirection(asymmetric, 'bl', 'up'), 'tl');
  assert.equal(adjacentPaneInDirection(asymmetric, 'bl', 'down'), null);

  assert.equal(adjacentPaneInDirection(asymmetric, 'tr', 'left'), 'bl');
  assert.equal(adjacentPaneInDirection(asymmetric, 'tr', 'down'), 'br');
  assert.equal(adjacentPaneInDirection(asymmetric, 'br', 'left'), 'bl');
  assert.equal(adjacentPaneInDirection(asymmetric, 'br', 'up'), 'tr');
});

test('directional focus prefers adjacent panes, then breaks near ties by center and position', () => {
  const row = reducer(defaultLayout(), {type: 'move', pane: 'chat', tile: 'terminal', zone: 'right'});
  const middle = reducer(row, {type: 'move', pane: 'chat', tile: 'files', zone: 'bottom'});
  assert.equal(adjacentPaneInDirection(middle.root, 'sidebar', 'right'), 'chat');
  const stacked = reducer(defaultLayout(), {type: 'move', pane: 'chat', tile: 'files', zone: 'bottom'});
  const root = split(stacked.root);
  const right = split(root.second);
  const nearTie = {...root, second: {...right, ratio: 0.5 - 1e-10}};
  assert.equal(adjacentPaneInDirection(nearTie, 'sidebar', 'right'), 'chat');
  const transposed: Tree = {...nearTie, axis: 'column', second: {...nearTie.second, axis: 'row'}};
  assert.equal(adjacentPaneInDirection(transposed, 'sidebar', 'down'), 'chat');

  const grid = split(reducer(stacked, {type: 'move', pane: 'sidebar', tile: 'btw', zone: 'top'}).root);
  const offset = {...grid, first: {...split(grid.first), ratio: 0.25}, second: {...right, ratio: 0.625}};
  assert.equal(adjacentPaneInDirection(offset, 'sidebar', 'right'), right.second.id);
});

function uuid(n: number): string {
  return `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
}

test('profile tab ids map legacy, scripted and bar tiles through the single catalog', () => {
  assert.equal(profileTabToTile('screen.decisions'), 'session');
  assert.equal(tileMetadata('profiles').title, 'Workspace manager');
  const restored = profileLayoutToElectronLayout({main: {tabs: ['appearance', 'buttons', 'profiles', 'bar.review'], active: 1}, hidden: [], windows: []});
  assert.deepEqual(pane(restored.root).tabs, ['profiles']);
  assert.equal(profileTabToTile('bar.review'), 'profiles');
  assert.equal(profileTabToTile('tile.hello#2', () => uuid(9)), `user:hello:${uuid(9)}`);
  assert.equal(profileTabToTile('tile.hello', () => uuid(4)), `user:hello:${uuid(4)}`);
  assert.equal(profileTabToTile('tile.hello#02'), null, 'instance numbers must be canonical');
  assert.equal(profileTabToTile('tile.hello#0'), null);
  assert.equal(profileTabToTile('editor:/tmp/a.txt'), null);
  assert.equal(profileTabToTile('future.view'), null);
});

test('a profile layout becomes an Electron layout with hidden placement and folded windows', () => {
  let n = 0;
  const layout: ProfileLayout = {
    main: {split: 'row', ratio: 0.25, a: {tabs: ['sidebar'], active: 0}, b: {
      split: 'column', ratio: 0.6,
      a: {tabs: ['chat', 'screen.decisions'], active: 1},
      b: {tabs: ['tile.notes', 'tile.notes#2', 'bar.review'], active: 2},
    }},
    hidden: [{tabs: ['btw'], active: 0, beside: 'chat', besideEnd: null, axis: 'row', after: true, ratio: 0.7}],
    windows: [{tab: 'files', width: 900, height: 700}],
  };
  const state = profileLayoutToElectronLayout(layout, () => uuid(++n));
  const root = split(state.root);
  assert.equal(root.ratio, 0.25);
  assert.deepEqual(pane(root.first).tabs, ['sidebar']);
  const right = split(root.second);
  assert.equal(right.ratio, 0.6);
  assert.deepEqual(pane(right.first).tabs, ['chat', 'session', 'files']);
  assert.equal(pane(right.first).active, 'session');
  assert.deepEqual(pane(right.second).tabs, ['user:notes:' + uuid(1), 'user:notes:' + uuid(2), 'profiles']);
  assert.equal(pane(right.second).active, 'profiles');
  assert.equal(state.focus, 'pane-2');
  assert.deepEqual(state.hidden?.[0], {
    type: 'pane', id: 'pane-4', tabs: ['btw'], active: 'btw',
    placement: {split: 'split-3', beside: 'pane-2', axis: 'row', ratio: 0.7, after: true},
  });
});

test('a profile with only unknown tabs falls back to the default layout', () => {
  const layout: ProfileLayout = {main: {tabs: ['editor:/tmp/a.txt'], active: 0}, hidden: [], windows: []};
  assert.deepEqual(profileLayoutToElectronLayout(layout), defaultLayout());
});

test('the Electron layout converts back to profile tabs, hidden anchors and no detached windows', () => {
  const instance = `user:notes:${uuid(1)}` as Tile;
  const state: LayoutState = {
    root: {type: 'split', id: 'outer', axis: 'row', ratio: 0.3,
      first: {type: 'pane', id: 'side', tabs: ['sidebar'], active: 'sidebar'},
      second: {type: 'split', id: 'inner', axis: 'column', ratio: 0.5,
        first: {type: 'pane', id: 'main', tabs: ['chat', 'session', instance], active: 'session'},
        second: {type: 'pane', id: 'edge', tabs: ['btw'], active: 'btw'}}},
    focus: 'main',
    locked: true,
    maximized: null,
    hidden: [{type: 'pane', id: 'inspector', tabs: ['files'], active: 'files',
      placement: {split: 'old', beside: 'main', axis: 'row', ratio: 0.6, after: true}}],
  };
  assert.deepEqual(electronLayoutToProfileLayout(state), {
    main: {split: 'row', ratio: 0.3, a: {tabs: ['sidebar'], active: 0}, b: {
      split: 'column', ratio: 0.5,
      a: {tabs: ['chat', 'session', 'tile.notes'], active: 1},
      b: {tabs: ['btw'], active: 0},
    }},
    hidden: [{tabs: ['files'], active: 0, beside: 'session', besideEnd: null, axis: 'row', after: true, ratio: 0.6}],
    windows: [],
  });
});

test('revealing a docked tile never overwrites unsupported profile tabs or detached windows', () => {
  const layout = profileLayoutToElectronLayout({
    main: {tabs: ['chat', 'future.view', 'btw'], active: 0},
    hidden: [], windows: [{tab: 'files', width: 900, height: 700}],
  });
  assert.equal(profileLayoutForSave(undefined, 'work'), undefined);
  const revealed = updateLayout({layout, dirty: false}, {type: 'open', pane: layout.focus, tile: 'btw'});
  assert.equal(pane(revealed.layout.root).active, 'btw');
  assert.equal(profileLayoutForSave(revealed, 'work'), undefined);
  const locked = updateLayout(revealed, {type: 'lock'});
  const focused = updateLayout(locked, {type: 'open', tile: 'files'});
  assert.equal(pane(focused.layout.root).active, 'files');
  assert.equal(profileLayoutForSave(focused, 'work'), undefined);
  assert.equal(updateLayout(focused, {type: 'open', tile: 'terminal'}), focused);
});

test('only structural changes are saved, and navigation after an edit keeps the edit', () => {
  const layout = reducer(defaultLayout(), {type: 'open', tile: 'btw'});
  const dropped = updateLayout({layout, dirty: false, profileSlug: 'work'}, {
    type: 'move', pane: 'chat', tile: 'chat', zone: 'center', before: 'btw',
  });
  assert.equal(pane(split(dropped.layout.root).second).active, 'chat');
  assert.equal(profileLayoutForSave(dropped, 'work'), undefined);
  const maximized = updateLayout(dropped, {type: 'maximize', pane: 'chat'});
  const revealed = updateLayout(maximized, {type: 'open', pane: 'chat', tile: 'sidebar'});
  assert.equal(revealed.layout.focus, 'sidebar');
  assert.equal(revealed.layout.maximized, null);
  assert.equal(profileLayoutForSave(revealed, 'work'), undefined);
  const added = updateLayout(revealed, {type: 'open', tile: 'files'});
  const selected = updateLayout(added, {type: 'select', pane: 'chat', tile: 'btw'});
  assert.deepEqual(profileLayoutForSave(selected, 'work')?.main, {
    split: 'row', ratio: split(layout.root).ratio,
    a: {tabs: ['sidebar', 'files'], active: 1}, b: {tabs: ['chat', 'btw'], active: 1},
  });
});

test('reloading a structural edit retains the owner through focus changes and a profile round trip', () => {
  const initial = {layout: defaultLayout(), dirty: false, profileSlug: 'work'};
  const edited = updateLayout(initial, {type: 'resize', split: 'workspace', ratio: 0.4});
  const saved = parseLayout(storedLayout(edited));
  assert.ok(saved);
  const restored = restoreLayoutSnapshot(parseSavedLayout(JSON.parse(JSON.stringify(saved)))?.layout);
  assert.deepEqual(restored, edited);
  const focused = updateLayout(restored, {type: 'focus', pane: 'sidebar'});
  assert.throws(() => profileLayoutForSave(focused, 'other'), /another profile/);
  const profile = profileLayoutForSave(focused, 'work');
  assert.ok(profile);
  assert.equal(split(profileLayoutToElectronLayout(profile).root).ratio, 0.4);
});

test('manual saves check ownership even for clean layouts while Save as can copy a foreign layout', () => {
  const layout = defaultLayout();
  const snapshot = {layout, dirty: false, profileSlug: 'work'};
  assert.equal(profileLayoutForSave(snapshot, 'work'), undefined);
  assert.equal(profileLayoutForSave(undefined, 'work', false), undefined);
  assert.deepEqual(profileLayoutForSave(snapshot, 'work', false), electronLayoutToProfileLayout(layout));
  assert.throws(() => profileLayoutForSave(snapshot, 'other', false), /another profile/);
  assert.deepEqual(profileLayoutForSave(snapshot), electronLayoutToProfileLayout(layout));
  assert.deepEqual(profileLayoutForSave({...snapshot, dirty: true}), electronLayoutToProfileLayout(layout));
});

test('viewing, fresh startup and legacy layouts never schedule a profile write after reload', () => {
  const layout = reducer(defaultLayout(), {type: 'open', tile: 'files'});
  const viewed = updateLayout({layout, dirty: false, profileSlug: 'work'}, {type: 'select', pane: 'chat', tile: 'chat'});
  for (const raw of [storedLayout(viewed), layout, null]) {
    const loaded = restoreLayoutSnapshot(parseSavedLayout(raw)?.layout);
    assert.equal(profileLayoutForSave(loaded, 'work'), undefined);
    assert.deepEqual(loaded.layout, raw === null ? defaultLayout() : raw === layout ? layout : viewed.layout);
  }
  for (const profile of [{slug: '../bad', dirty: true}, {slug: 'work', dirty: 1}, {dirty: true}]) {
    assert.equal(parseLayout({...layout, profile}), null);
    assert.equal(profileLayoutForSave(restoreLayoutSnapshot({...layout, profile}), 'work'), undefined);
  }
});

test('opening a hidden stack is a structural change and obeys the layout lock', () => {
  const layout = reducer(defaultLayout(), {type: 'hide', pane: 'sidebar'});
  const locked = updateLayout({layout, dirty: false}, {type: 'lock'});
  assert.equal(updateLayout(locked, {type: 'open', tile: 'sidebar'}), locked);
  const restored = updateLayout({layout, dirty: false, profileSlug: 'work'}, {type: 'open', tile: 'sidebar'});
  assert.deepEqual(profileLayoutForSave(restored, 'work'), electronLayoutToProfileLayout(defaultLayout()));
});

test('revealing Surfaces splits it beside Chat, selects it elsewhere, and opens plainly when locked or full', () => {
  const open = {type: 'open', tile: 'surfaces'} as const;
  const base = defaultLayout();

  const beside = reducer(base, revealTileAction(base, 'surfaces', 'chat'));
  const pair = split(split(beside.root).second);
  assert.deepEqual([pane(pair.first).active, pane(pair.second).active], ['chat', 'surfaces']);
  assert.deepEqual(revealTileAction(beside, 'surfaces', 'chat'), open);

  const tabbed = reducer(base, {type: 'open', pane: 'chat', tile: 'surfaces'});
  const separated = reducer(tabbed, revealTileAction(tabbed, 'surfaces', 'chat'));
  const stacked = split(split(separated.root).second);
  assert.deepEqual([pane(stacked.first).tabs, pane(stacked.second).tabs], [['chat'], ['surfaces']]);

  const elsewhere = reducer(reducer(base, {type: 'open', pane: 'sidebar', tile: 'surfaces'}), {type: 'select', pane: 'sidebar', tile: 'sidebar'});
  assert.deepEqual(revealTileAction(elsewhere, 'surfaces', 'chat'), open);
  assert.equal(pane(findNode(reducer(elsewhere, open).root, 'sidebar')!).active, 'surfaces');

  const hidden = reducer(beside, {type: 'hide', pane: beside.focus});
  assert.equal(hidden.hidden?.length, 1);
  assert.deepEqual(revealTileAction(hidden, 'surfaces', 'chat'), open);
  assert.equal(reducer(hidden, open).hidden?.length, 0);
  const tabbedSidebar = reducer(reducer(base, {type: 'open', pane: 'sidebar', tile: 'files'}), {type: 'move', tile: 'surfaces', pane: 'sidebar', zone: 'center'});
  const parked = reducer(reducer(tabbedSidebar, {type: 'select', pane: 'sidebar', tile: 'sidebar'}), {type: 'hide', pane: 'sidebar'});
  assert.deepEqual(parked.hidden?.[0].tabs, ['sidebar', 'files', 'surfaces']);
  const restoredTabs = reducer(parked, revealTileAction(parked, 'surfaces', 'chat'));
  assert.equal(restoredTabs.hidden?.length, 0);
  assert.equal(pane(findNode(restoredTabs.root, 'sidebar')!).active, 'surfaces');
  assert.equal(restoredTabs.maximized, null);

  const locked = reducer(base, {type: 'lock'});
  assert.deepEqual(revealTileAction(locked, 'surfaces', 'chat'), open);
  assert.equal(reducer(locked, open), locked);

  let full = base;
  for (let i = 0; i < MAX_LAYOUT_TILES - 2; i++) full = reducer(full, {type: 'move', pane: 'chat', tile: counter(i), zone: 'right'});
  assert.deepEqual(revealTileAction(full, 'surfaces', 'chat'), open);

  const noChat = reducer(base, {type: 'close', tile: 'chat'});
  assert.deepEqual(revealTileAction(noChat, 'surfaces', 'chat'), open);
});

test('tile minimums follow the active instance, survive decoding and clear on close or reset', () => {
  const chat = reducer(defaultLayout(), {type: 'minimum', tile: 'chat', size: {width: 510, height: 320}});
  const duplicate = reducer(chat, {type: 'open', tile: 'chat#2'});
  assert.equal(minimumExtent(duplicate.root, 'row', duplicate.minimums, 4), 104);
  const resized = reducer(duplicate, {type: 'minimum', tile: 'chat#2', size: {width: 400, height: 0}});
  assert.deepEqual(parseLayout(resized), resized);
  assert.deepEqual(decodeLayout(resized), resized);
  assert.equal(minimumExtent(resized.root, 'row', resized.minimums, 4), 454);
  assert.equal(minimumExtent(resized.root, 'column', resized.minimums, 4), 50);
  const closed = reducer(resized, {type: 'close', tile: 'chat#2'});
  assert.deepEqual(closed.minimums, chat.minimums);
  assert.equal(minimumExtent(closed.root, 'column', closed.minimums, 4), 320);
  assert.equal(reducer(closed, {type: 'minimum', tile: 'chat', size: {width: 0, height: 0}}).minimums, undefined);
  assert.equal(parseLayout({...chat, minimums: {chat: {width: -1, height: 0}}}), null);
  assert.equal(reducer({...chat, locked: true}, {type: 'minimum', tile: 'chat', size: {width: 120, height: 0}}).minimums, chat.minimums);
});

const olderSavedLayout = () => ({
  root: {
    type: 'split', id: 'workspace', axis: 'row', ratio: 0.2,
    first: {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'},
    second: {
      type: 'split', id: 'main', axis: 'column', ratio: 0.6,
      first: {type: 'pane', id: 'chat', tabs: ['chat'], active: 'chat'},
      second: {
        type: 'split', id: 'tools', axis: 'row', ratio: 0.5,
        first: {type: 'pane', id: 'files', tabs: ['files'], active: 'files'},
        second: {type: 'pane', id: 'terminal', tabs: ['terminal'], active: 'terminal'},
      },
    },
  },
  focus: 'chat',
  locked: true,
  maximized: null,
} as const);

test('a saved layout with an unknown key keeps its arrangement and lock and is marked repaired', () => {
  const saved = olderSavedLayout();
  const withKeys = {...saved, theme: 'dark', root: {...saved.root, first: {...saved.root.first, pinned: true}}};
  assert.deepEqual(repairLayout(withKeys), {layout: saved, repaired: true});
  assert.deepEqual(repairLayout(saved), {layout: saved, repaired: false});
});

test('a saved layout with an unknown tile drops only that tile and is marked repaired', () => {
  const saved = olderSavedLayout();
  const chat = saved.root.second.first;
  const withTile = {...saved, root: {...saved.root, second: {...saved.root.second,
    first: {...chat, tabs: ['retired-tile', 'chat'], active: 'retired-tile'}}}};
  assert.deepEqual(repairLayout(withTile), {layout: saved, repaired: true});
  const legacy = {...saved, root: {...saved.root, second: {...saved.root.second,
    first: {...chat, tabs: ['chat', 'notes'], active: 'chat'}}}};
  assert.equal(repairLayout(legacy)?.repaired, false);
});

test('a saved layout with a malformed node keeps the rest of the arrangement and lock', () => {
  const saved = olderSavedLayout();
  const tools = saved.root.second.second;
  const malformed = {...saved, root: {...saved.root, second: {...saved.root.second,
    second: {...tools, second: {type: 'pane', id: 'terminal', tabs: 'terminal'}}}}};
  const repaired = repairLayout(malformed);
  assert.equal(repaired?.repaired, true);
  assert.deepEqual(repaired.layout, {...saved, root: {...saved.root, second: {...saved.root.second, second: tools.first}}});
  const badRatio = {...saved, root: {...saved.root, ratio: 2, id: 'bad id'}};
  const fixed = repairLayout(badRatio);
  assert.equal(fixed?.repaired, true);
  assert.equal(fixed.layout.locked, true);
  assert.equal(split(fixed.layout.root).ratio, 0.95);
  assert.deepEqual(split(fixed.layout.root).second, saved.root.second);
  assert.deepEqual(parseLayout(fixed.layout), fixed.layout);
  for (const unreadable of [null, [], 'layout', {focus: 'chat', locked: true}, {...saved, root: {type: 'pane', id: 'chat', tabs: []}}]) {
    assert.equal(repairLayout(unreadable), null);
  }
});

test('repair fills missing split metadata, never reuses a saved id, and flags a corrected active tab', () => {
  const saved = olderSavedLayout();
  const {ratio: _ratio, ...noRatio} = saved.root;
  const filled = repairLayout({...saved, root: noRatio});
  assert.equal(filled?.repaired, true);
  assert.deepEqual(filled.layout, {...saved, root: {...saved.root, ratio: 0.5}});

  const files = saved.root.second.second.first;
  const terminal = saved.root.second.second.second;
  const clash = {...saved, focus: 'pane-repaired-1', root: {...saved.root, second: {...saved.root.second,
    second: {...saved.root.second.second, first: {...files, id: 'bad id'}, second: {...terminal, id: 'pane-repaired-1'}}}}};
  const renamed = repairLayout(clash);
  assert.equal(renamed?.repaired, true);
  const tools = split(split(renamed.layout.root).second).second;
  assert.equal(pane(split(tools).second).id, 'pane-repaired-1');
  assert.notEqual(pane(split(tools).first).id, 'pane-repaired-1');
  assert.equal(renamed.layout.focus, 'pane-repaired-1');

  const chat = saved.root.second.first;
  const wrongActive = {...saved, root: {...saved.root, second: {...saved.root.second, first: {...chat, tabs: ['chat', 'btw'], active: 'retired-tile'}}}};
  assert.equal(repairLayout(wrongActive)?.repaired, true);
});

test('repair keeps a hidden legacy composer stack and still rejects an oversized hidden list', () => {
  const visible = {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'};
  const legacy = {root: visible, focus: 'sidebar', locked: true, maximized: null,
    hidden: [{type: 'pane', id: 'composer', tabs: ['composer'], active: 'composer'}]};
  assert.deepEqual(repairLayout(legacy), {layout: {...legacy, hidden: [{type: 'pane', id: 'composer', tabs: ['chat'], active: 'chat'}]}, repaired: false});
  const many = Array.from({length: MAX_LAYOUT_TILES + 1}, (_, i) => ({type: 'pane', id: `h${i}`, tabs: [counter(i)], active: counter(i)}));
  assert.equal(repairLayout({...legacy, hidden: many}), null);
});

test('repair reserves later hidden IDs and their placement splits before naming replacements', () => {
  const hidden = [{
    type: 'pane', id: 'pane-repaired-1', tabs: ['terminal'], active: 'terminal',
    placement: {split: 'split-repaired-1', beside: 'main', axis: 'row', ratio: 0.4, after: true},
  }];
  const original = {
    root: {
      type: 'split', id: 'bad split', axis: 'row', ratio: 0.5,
      first: {type: 'pane', id: 'main', tabs: ['sidebar'], active: 'sidebar'},
      second: {type: 'pane', id: 'main', tabs: ['chat'], active: 'chat'},
    },
    focus: 'main', locked: false, maximized: null, hidden,
  };
  assert.equal(parseLayout(original), null);
  const fixed = repairLayout(original);
  assert.equal(fixed?.repaired, true);
  const root = split(fixed.layout.root);
  assert.equal(root.id, 'split-repaired-2');
  assert.equal(root.first.id, 'main');
  assert.equal(root.second.id, 'pane-repaired-2');
  assert.deepEqual(fixed.layout.hidden, hidden);
  assert.deepEqual(parseLayout(fixed.layout), fixed.layout);
  assert.deepEqual(repairLayout(fixed.layout), {layout: fixed.layout, repaired: false});
});

test('repair reserves IDs from discarded branches and keeps the legacy fallback within the tile limit', () => {
  const original = {
    root: {
      type: 'split', id: 'root', axis: 'column', ratio: 0.5,
      first: {type: 'pane', id: '', tabs: ['composer'], active: 'composer'},
      second: {type: 'pane', id: 'pane-repaired-1', tabs: [], active: 'unknown'},
    },
    focus: 'pane-repaired-1', locked: false, maximized: null,
    hidden: Array.from({length: MAX_LAYOUT_TILES - 1}, (_, i) => ({
      type: 'pane', id: 'bad id', tabs: [counter(i)], active: counter(i),
    })),
  };
  const fixed = repairLayout(original);
  assert.equal(fixed?.repaired, true);
  assert.equal(fixed.layout.root.id, 'pane-repaired-2');
  assert.equal(fixed.layout.focus, 'pane-repaired-2');
  assert.deepEqual(pane(fixed.layout.root).tabs, ['chat']);
  assert.equal(fixed.layout.hidden?.at(-1)?.id, `pane-repaired-${MAX_LAYOUT_TILES + 1}`);
  assert.deepEqual(parseLayout(fixed.layout), fixed.layout);
  const extra = {type: 'pane', id: 'extra', tabs: ['terminal'], active: 'terminal'};
  assert.equal(repairLayout({...original, hidden: [...original.hidden, extra]}), null);
});
