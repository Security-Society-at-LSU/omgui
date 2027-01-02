import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createProfileDraft, mergeThemeEdit, type DraftHost} from './profileDraft';
import type {ActiveProfile, CreateProfileInput, ProfileLayout, ProfileSaveInput, ProfilesSnapshot} from '../../profiles/shared/api';
import type {ThemeDraftRequest, ThemeSnapshot} from '../../theme/shared/api';
import type {LayoutState, Tile} from '../../tiling/shared/api';

const revision = (letter: string) => letter.repeat(64);
const arranged = (tile: Tile): LayoutState => ({root: {type: 'pane', id: 'pane-1', tabs: [tile], active: tile}, focus: 'pane-1', locked: false, maximized: null});
const stored = (tile: string): ProfileLayout => ({main: {tabs: [tile], active: 0}, hidden: [], windows: []});
const button = (id: string) => ({id, label: id, icon: null, tooltip: null, keys: null, iconOnly: false, legacy: null,
  actions: [{kind: 'notify' as const, value: id}]});

function theme(overrides: Record<string, string> = {}, rev = '1', active = 'system'): ThemeSnapshot {
  return {target: {profileSlug: 'work', revision: rev.repeat(16), systemDark: false}, schemaVersion: 1, revision: rev, active,
    profileName: 'Work', variant: 'light', choices: [], values: overrides, recipes: {}, overrides, sources: {}, notices: [], assets: []};
}

function fixture(overrides: Partial<DraftHost> = {}) {
  const profile: ActiveProfile = {slug: 'work', name: 'Work', origin: 'local', layout: stored('chat'), bars: [], buttons: [button('a')],
    revisions: {layout: revision('a'), controls: revision('b')}};
  const world = {
    profile: profile as ActiveProfile | null, theme: theme() as ThemeSnapshot | null,
    live: {layout: arranged('chat'), dirty: false, profileSlug: 'work'},
  };
  const saves: ProfileSaveInput[] = [];
  const created: CreateProfileInput[] = [];
  const previews: ThemeDraftRequest[] = [];
  const events: string[] = [];
  const snapshot = {} as ProfilesSnapshot;
  const draft = createProfileDraft({
    sources: () => world,
    toProfileLayout: layout => stored(layout.root.type === 'pane' ? layout.root.tabs[0] : 'split'),
    fromProfileLayout: layout => arranged(('tabs' in layout.main ? layout.main.tabs[0] : 'chat') as Tile),
    editable: layout => layout,
    sameArrangement: (a, b) => JSON.stringify(a.main) === JSON.stringify(b.main),
    async previewTheme(request) {
      previews.push(request);
      const next = {...world.theme!.overrides};
      let active = world.theme!.active;
      for (const command of request.commands) {
        if (command.kind === 'select') active = command.id;
        if (command.kind === 'override') {
          if (command.value === 'bad') throw new Error('Invalid theme override');
          if (command.value === null) delete next[command.key];
          else next[command.key] = command.value;
        }
      }
      return {...theme(next, 'preview', active), target: null};
    },
    async save(input) { saves.push(input); return snapshot; },
    async create(input) { created.push(input); return {createdSlug: 'copy', snapshot}; },
    adoptLayout: layout => events.push(`adopt ${layout.root.type === 'pane' ? layout.root.tabs[0] : ''}`),
    markSaved: () => events.push('saved'),
    refreshTheme: async () => { events.push('theme'); },
    ...overrides,
  });
  return {draft, world, saves, created, previews, events};
}
const changed = (f: ReturnType<typeof fixture>) => [...f.draft.view().changed];

test('one save carries every edited part with what it started from, then the draft is empty', async () => {
  const f = fixture();
  assert.deepEqual(changed(f), []);
  f.draft.editLayout(arranged('files'));
  f.draft.editControls({buttons: [button('b')], bars: []});
  await f.draft.editTheme({kind: 'override', key: 'color.accent', value: '#123456'});
  assert.deepEqual(changed(f), ['layout', 'buttons', 'appearance']);
  await f.draft.save();
  assert.deepEqual(f.saves, [{
    slug: 'work', layout: {revision: revision('a'), value: stored('files')},
    controls: {revision: revision('b'), buttons: [button('b')], bars: []},
    appearance: {target: f.world.theme!.target, commands: [{kind: 'override', key: 'color.accent', value: '#123456'}]},
  }]);
  assert.deepEqual(f.events, ['adopt files', 'theme']);
  assert.equal(f.draft.getState().edits, undefined);
});

test('only edited parts are saved, and undoing an edit by hand leaves nothing to save', async () => {
  const f = fixture();
  f.draft.editControls({buttons: [], bars: []});
  await f.draft.save();
  assert.deepEqual(Object.keys(f.saves[0]), ['slug', 'controls']);
  f.draft.editControls({buttons: [button('a')], bars: []});
  await f.draft.editTheme({kind: 'override', key: 'color.accent', value: '#123456'});
  await f.draft.editTheme({kind: 'override', key: 'color.accent', value: null});
  assert.deepEqual(changed(f), []);
  await f.draft.save();
  assert.equal(f.saves.length, 1);
});

test('tiles moved in the workspace count as a layout change until saved or discarded', async () => {
  const f = fixture();
  f.world.live = {layout: arranged('files'), dirty: true, profileSlug: 'work'};
  assert.deepEqual(changed(f), ['layout']);
  assert.equal(f.draft.view().pending.size, 0);
  await f.draft.save();
  assert.deepEqual(f.saves[0].layout, {revision: revision('a'), value: stored('files')});
  assert.deepEqual(f.events, ['saved']);
  f.draft.discard();
  assert.deepEqual(f.events, ['saved', 'adopt chat']);
  f.world.live = {layout: arranged('files'), dirty: true, profileSlug: 'other'};
  assert.deepEqual(changed(f), [], 'an arrangement from another profile is never offered as an edit');
});

test('a tile moved while the save is running is not marked as saved', async () => {
  let finish!: () => void;
  const f = fixture({save: () => new Promise(resolve => { finish = () => resolve({} as ProfilesSnapshot); })});
  f.world.live = {layout: arranged('files'), dirty: true, profileSlug: 'work'};
  const saving = f.draft.save();
  await new Promise(setImmediate);
  f.world.live = {...f.world.live, layout: arranged('terminal')};
  finish();
  await saving;
  assert.deepEqual(f.events, []);
  assert.deepEqual(changed(f), ['layout']);
});

test('a failed save keeps the draft and says why', async () => {
  const f = fixture({save: async () => { throw new Error('disk full'); }});
  f.draft.editLayout(arranged('files'));
  f.draft.editControls({buttons: [], bars: []});
  await assert.rejects(f.draft.save(), /disk full/);
  assert.equal(f.draft.view().error, 'disk full');
  assert.equal(f.draft.view().saving, false);
  assert.deepEqual(changed(f), ['layout', 'buttons']);
  assert.deepEqual(f.events, []);
});

test('a change made elsewhere blocks the save until one version is chosen', async () => {
  const f = fixture();
  f.draft.editControls({buttons: [button('mine')], bars: []});
  f.draft.editLayout(arranged('files'));
  f.world.profile = {...f.world.profile!, buttons: [button('theirs')], revisions: {layout: revision('a'), controls: revision('c')}};
  assert.deepEqual([...f.draft.view().conflicts], ['buttons']);
  await assert.rejects(f.draft.save(), /changed somewhere else/);
  assert.equal(f.saves.length, 0);
  await f.draft.useMine('buttons');
  await f.draft.save();
  assert.equal(f.saves[0].controls?.revision, revision('c'));
  assert.equal(f.saves[0].controls?.buttons[0].id, 'mine');

  f.draft.editControls({buttons: [button('mine')], bars: []});
  f.world.profile = {...f.world.profile!, revisions: {layout: revision('a'), controls: revision('d')}};
  f.draft.loadSaved('buttons');
  assert.equal(f.draft.view().controls?.buttons[0].id, 'theirs');
  assert.deepEqual(changed(f), []);
});

test('a theme edited in Settings conflicts only with theme edits, and unrelated theme changes are followed', async () => {
  const f = fixture();
  f.draft.editControls({buttons: [], bars: []});
  f.world.theme = theme({'color.accent': '#ffffff'}, '2');
  assert.equal(f.draft.view().conflicts.size, 0);
  await f.draft.editTheme({kind: 'override', key: 'color.text', value: '#000000'});
  f.world.theme = theme({'color.accent': '#ffffff'}, '3');
  await f.draft.syncTheme();
  assert.equal(f.previews.at(-1)?.target.revision, '3'.repeat(16));
  assert.equal(f.draft.view().conflicts.size, 0);
  f.world.theme = theme({'color.accent': '#eeeeee'}, '4');
  await f.draft.syncTheme();
  assert.deepEqual([...f.draft.view().conflicts], ['appearance']);
  await f.draft.useMine('appearance');
  assert.equal(f.draft.view().conflicts.size, 0);
  assert.deepEqual(f.draft.view().appearance?.overrides, {'color.accent': '#eeeeee', 'color.text': '#000000'});
});

test('a rejected theme value keeps the earlier edits, and a save waits for a pending one', async () => {
  const f = fixture();
  await f.draft.editTheme({kind: 'override', key: 'color.text', value: '#000000'});
  await assert.rejects(f.draft.editTheme({kind: 'override', key: 'color.accent', value: 'bad'}), /Invalid theme/);
  assert.deepEqual(f.draft.view().appearance?.overrides, {'color.text': '#000000'});
  void f.draft.editTheme({kind: 'select', id: 'dark'});
  await f.draft.save();
  assert.deepEqual(f.saves[0].appearance?.commands, [{kind: 'select', id: 'dark'}, {kind: 'override', key: 'color.text', value: '#000000'}]);
});

test('saving as a new profile takes the draft and never writes the original', async () => {
  const f = fixture();
  f.draft.editControls({buttons: [button('b')], bars: []});
  assert.equal(await f.draft.saveAs('Copy'), 'copy');
  assert.deepEqual(f.created, [{name: 'Copy', sourceSlug: 'work', chatFirstPreview: false, controls: {buttons: [button('b')], bars: []}}]);
  assert.equal(f.saves.length, 0);
  assert.deepEqual(changed(f), []);
});

test('switching asks about every change, quitting only about edits that would be lost', async () => {
  const f = fixture();
  assert.equal(await f.draft.confirmLeave('switch'), true);
  f.world.live = {layout: arranged('files'), dirty: true, profileSlug: 'work'};
  assert.equal(await f.draft.confirmLeave('quit'), true);
  const cancelled = f.draft.confirmLeave('switch');
  await new Promise(setImmediate);
  assert.equal(await f.draft.confirmLeave('switch'), false, 'a second switch does not replace the question');
  await f.draft.leave('cancel');
  assert.equal(await cancelled, false);
  assert.deepEqual(changed(f), ['layout']);

  f.draft.editControls({buttons: [], bars: []});
  const quit = f.draft.confirmLeave('quit');
  await new Promise(setImmediate);
  await f.draft.leave('discard');
  assert.equal(await quit, true);
  assert.deepEqual(f.events, [], 'leaving without saving does not rearrange the workspace');
  assert.equal(f.saves.length, 0);
});

test('a save that fails while leaving keeps the question open', async () => {
  let fail = true;
  const f = fixture({save: async () => { if (fail) throw new Error('disk full'); return {} as ProfilesSnapshot; }});
  f.draft.editControls({buttons: [], bars: []});
  const leaving = f.draft.confirmLeave('switch');
  await new Promise(setImmediate);
  await f.draft.leave('save');
  assert.equal(f.draft.getState().leaving?.reason, 'switch');
  assert.equal(f.draft.getState().error, 'disk full');
  fail = false;
  await f.draft.leave('save');
  assert.equal(await leaving, true);
});

test('an unreadable profile can be left without saving but not edited', async () => {
  const f = fixture();
  f.world.profile = null;
  f.world.live.dirty = true;
  assert.throws(() => f.draft.editControls({buttons: [], bars: []}), /could not be loaded/);
  const leaving = f.draft.confirmLeave('switch');
  await new Promise(setImmediate);
  await f.draft.leave('save');
  assert.match(f.draft.getState().error ?? '', /could not be loaded/);
  await f.draft.leave('discard');
  assert.equal(await leaving, true);
});

test('repeated theme edits collapse to the last one', () => {
  const saved = theme({'color.accent': '#111111'});
  const first = mergeThemeEdit([], {kind: 'override', key: 'color.accent', value: '#222222'}, saved);
  assert.deepEqual(mergeThemeEdit(first, {kind: 'override', key: 'color.accent', value: null}, saved),
    [{kind: 'override', key: 'color.accent', value: null}]);
  assert.deepEqual(mergeThemeEdit([{kind: 'select', id: 'dark'}], {kind: 'select', id: 'system'}, saved), []);
  assert.deepEqual(mergeThemeEdit([{kind: 'override', key: 'window.plain', value: 'true'}], {kind: 'plain', value: false}, saved),
    [{kind: 'plain', value: false}]);
});
