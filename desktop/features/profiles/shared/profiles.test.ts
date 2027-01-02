import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {
  importedPolicyViolation, isValidControlId, isValidProfileSlug, parsePreparedButton, parseProfileButtonContext, parseProfileCreateResult, parseProfileLayout,
  parseProfileExportResult, parseProfileImportResult, parseProfilesSnapshot, MAX_CONTROL_ID,
  type ButtonAction, type ProfileBar, type ProfileButton, type ProfileLayout, type ProfilesSnapshot, type ProfileWindowTab,
  type ProfileCreateResult, type ProfileExportResult, type ProfileImportResult,
  profilesRequests,
} from './api';

const layout: ProfileLayout = {
  main: {
    split: 'row', ratio: 0.3,
    a: {tabs: ['sidebar'], active: 0},
    b: {tabs: ['chat', 'files'], active: 1},
  },
  hidden: [],
  windows: [],
};

const button: ProfileButton = {
  id: 'run', label: 'Run', icon: null, tooltip: null, keys: null, iconOnly: false,
  actions: [{kind: 'open', value: 'files'}], legacy: null,
};

const layoutRevision = 'a'.repeat(64);
const controlsRevision = 'b'.repeat(64);

const snapshot: ProfilesSnapshot = {
  activeSlug: 'work',
  profiles: [{slug: 'work', name: 'Work', isActive: true}, {slug: 'default', name: 'Default', isActive: false}],
  active: {
    slug: 'work', name: 'Work', origin: 'imported', layout,
    bars: [{id: 'top', place: 'topbar', buttons: ['run']}],
    buttons: [button],
    revisions: {layout: layoutRevision, controls: controlsRevision},
  },
  activeError: null,
  notices: ['A profile warning'],
};

function controlsSave(buttons: ProfileButton[], bars: ProfileBar[] = []) {
  return {slug: 'work', controls: {revision: controlsRevision, buttons, bars}};
}

function clone(value: ProfilesSnapshot): ProfilesSnapshot {
  return structuredClone(value);
}

test('profile snapshots round-trip and every control id must be a lowercase slug', () => {
  assert.deepEqual(parseProfilesSnapshot(clone(snapshot)), snapshot);
  const extra = {...button, workspace: '/not-authorized'};
  assert.throws(() => parseProfilesSnapshot({...snapshot, active: {...snapshot.active, buttons: [extra]}}),
    /Invalid profile button/);
  assert.deepEqual(parseProfilesSnapshot({...snapshot, active: null, activeError: 'Missing'}).active, null);
  assert.equal(isValidControlId('button-1'), true);
  assert.equal(MAX_CONTROL_ID, 128);
  assert.ok(isValidControlId('x'.repeat(MAX_CONTROL_ID)));
  assert.equal(isValidControlId('x'.repeat(MAX_CONTROL_ID + 1)), false);
  assert.equal(isValidControlId('Button'), false);
  assert.equal(isValidControlId(''), false);
  assert.equal(isValidProfileSlug('work'), true);
  for (const reserved of ['con', 'nul', 'com1', 'lpt9']) assert.equal(isValidProfileSlug(reserved), false, reserved);
  assert.throws(() => parseProfilesSnapshot({...clone(snapshot), activeSlug: 'Work'}), /Invalid profile slug/);
  assert.throws(() => parseProfilesSnapshot({...clone(snapshot), activeSlug: 'con'}), /Invalid profile slug/);
  assert.throws(() => parseProfilesSnapshot({...clone(snapshot), extra: true}), /Invalid profiles snapshot/);
  const revisions = snapshot.active!.revisions;
  for (const bad of ['A'.repeat(64), 'a'.repeat(63), 'g'.repeat(64)]) {
    assert.throws(() => parseProfilesSnapshot({
      ...clone(snapshot), active: {...snapshot.active!, revisions: {...revisions, layout: bad}},
    }), /Invalid layout revision/);
  }
  assert.throws(() => parseProfilesSnapshot({
    ...clone(snapshot), active: {...snapshot.active!, revisions: {...revisions, controls: null}},
  }), /Invalid controls revision/);
  assert.throws(() => parseProfilesSnapshot({
    ...clone(snapshot), active: {...snapshot.active!, revisions: {layout: layoutRevision}},
  }), /Invalid profile revisions/);
});

test('stored labels and legacy buttons pass through a controls save', () => {
  const stored = clone(snapshot);
  stored.active!.buttons = [{...button, label: 'Line one\nLine two'}];
  assert.equal(parseProfilesSnapshot(stored).active?.buttons[0].label, 'Line one\nLine two');
  const edited = controlsSave([{...button, label: 'Line one\nLine two'}]);
  assert.deepEqual(profilesRequests.profilesSave.parse([edited]), [edited]);
  assert.throws(() => profilesRequests.profilesSave.parse([controlsSave([{...button, workspace: '/not'} as unknown as ProfileButton])]),
    /Invalid profile button/);
});

test('button edits accept only bounded, guarded actions and never legacy code', () => {
  const save = (change: object) =>
    profilesRequests.profilesSave.parse([controlsSave([{...button, ...change}])])[0].controls!.buttons[0];
  assert.deepEqual(save({}).actions, [{kind: 'open', value: 'files'}]);
  for (const when of ['session', 'no-session', 'project', 'no-project', 'busy', 'idle']) {
    const actions = [{kind: 'set', key: 'color.accent', value: 'blue', when}];
    assert.deepEqual(save({actions}).actions, actions);
  }
  const actions = Array.from({length: 64}, () => ({kind: 'notify', value: 'hi'}));
  assert.deepEqual(save({actions}).actions, actions);
  assert.throws(() => save({actions: [...actions, actions[0]]}), /Invalid button actions/);
  const large = Array.from({length: 5}, () => ({kind: 'shell', value: 'é'.repeat(32 * 1024)}));
  assert.throws(() => save({actions: large}), /256 KiB/);
  assert.throws(() => save({actions: []}), /actions only/);
  assert.deepEqual(save({actions: [], legacy: 'print(1)'}), {...button, actions: [], legacy: 'print(1)'});
  for (const field of ['steps', 'script', 'file']) assert.throws(() => save({[field]: 'code'}), /Invalid profile button/);
  for (const bad of [
    {kind: 'command', value: '  button.other'}, {kind: 'command', value: ''},
    {kind: 'open', value: 'files', when: 'busy || project'}, {kind: 'prompt', value: 'hi', when: null},
    {kind: 'set', value: 'x'}, {kind: 'notify', value: 'x', key: 'extra'},
    {kind: 'script', value: 'print(1)'}, {kind: 'shell', value: 'x'.repeat(65537)},
  ]) assert.throws(() => save({actions: [bad]}), TypeError);
  assert.throws(() => save({id: 'Run'}), /Invalid button ID/);
  assert.throws(() => profilesRequests.profilesSave.parse([{slug: 'work', controls: {revision: controlsRevision, buttons: [button]}}]),
    /Invalid controls save/);
  assert.throws(() => profilesRequests.profilesSave.parse([{
    slug: 'work', controls: {revision: controlsRevision, buttons: [], bars: [], extra: true},
  }]), /Invalid controls save/);
  const stored = clone(snapshot);
  stored.active!.buttons = [{...button, actions: [], legacy: 'print(1)'}];
  assert.deepEqual(parseProfilesSnapshot(stored), stored);
  stored.active!.buttons[0].actions = button.actions;
  assert.throws(() => parseProfilesSnapshot(stored), /actions only/);
});

test('profile layouts are bounded and ratios are clamped to the Electron limits', () => {
  const split = {split: 'row' as const, ratio: 0.99, a: {tabs: ['sidebar'], active: 0}, b: {tabs: ['chat'], active: 0}};
  assert.deepEqual(parseProfileLayout({...layout, main: split}).main, {...split, ratio: 0.95});
  assert.throws(() => parseProfileLayout({...layout, main: {...split, ratio: 1}}), /Invalid layout ratio/);
  assert.throws(() => parseProfileLayout({...layout, main: {tabs: [], active: 0}}), /Invalid layout tabs/);
  assert.throws(() => parseProfileLayout({...layout, main: {tabs: ['chat'], active: 1}}), /active tab index/);
  const many = Array.from({length: 64}, (_, index) => `tab${index}`);
  assert.throws(() => parseProfileLayout({
    ...layout,
    main: {split: 'row', ratio: 0.5, a: {tabs: many, active: 0}, b: {tabs: ['chat'], active: 0}},
  }), /too many tiles/);
  assert.throws(() => parseProfileLayout({
    ...layout,
    hidden: [{tabs: ['btw'], active: 0, beside: '', besideEnd: null, axis: 'row', after: true, ratio: 0.5}],
  }), /Invalid hidden anchor/);
  assert.throws(() => parseProfileLayout({...layout, hidden: [{tabs: []}]}), /Invalid hidden stack/);
  const windows: ProfileWindowTab[] = [{tab: 'files', width: 680, height: 420}];
  assert.deepEqual(parseProfileLayout({...layout, windows}).windows, windows);
  assert.throws(() => parseProfileLayout({...layout, windows: [{tab: 'files', width: 0, height: 10}]}),
    /Invalid detached window/);
});

test('profile requests enforce their arity and payload shapes before IPC', () => {
  assert.deepEqual(profilesRequests.profilesSwitch.parse(['work']), ['work']);
  const layoutSave = {slug: 'work', layout: {revision: layoutRevision, value: layout}};
  assert.deepEqual(profilesRequests.profilesSave.parse([layoutSave]), [layoutSave]);
  assert.throws(() => profilesRequests.profilesSave.parse([{...layoutSave, slug: 'WORK'}]), /Invalid profile slug/);
  assert.throws(() => profilesRequests.profilesSave.parse([{slug: 'work'}]), /Invalid profile save input/);
  assert.throws(() => profilesRequests.profilesSave.parse([{...layoutSave, extra: true}]), /Invalid profile save input/);
  assert.throws(() => profilesRequests.profilesSave.parse([
    {slug: 'work', layout: {...layoutSave.layout, extra: true}},
  ]), /Invalid layout save/);
  assert.throws(() => profilesRequests.profilesSave.parse([{slug: 'work', layout: {revision: 'short', value: layout}}]),
    /Invalid layout revision/);
  assert.throws(() => profilesRequests.profilesSave.parse([{
    slug: 'work', controls: {revision: controlsRevision, buttons: [], bars: [{id: 'top', place: 'dock', buttons: []}]},
  }]), /Invalid bar placement/);
  assert.throws(() => profilesRequests.profilesSave.parse([{
    slug: 'work', controls: {revision: controlsRevision, buttons: [{}], bars: []},
  }]), /Invalid profile button/);
  const controls = controlsSave([button], [{id: 'top', place: 'topbar', buttons: ['run']}]);
  assert.deepEqual(profilesRequests.profilesSave.parse([controls]), [controls]);
  const both = {...controls, layout: layoutSave.layout};
  assert.deepEqual(profilesRequests.profilesSave.parse([both]), [both]);
  assert.throws(() => profilesRequests.profilesSnapshot.parse([1]), /expects 0 arguments/);
  assert.throws(() => profilesRequests.profilesSwitch.parse(['WORK']), /Invalid profile slug/);
  assert.deepEqual(profilesRequests.profilesCreate.parse([{name: ' Work ', sourceSlug: 'default', chatFirstPreview: true}]),
    [{name: 'Work', sourceSlug: 'default', chatFirstPreview: true}]);
  assert.throws(() => profilesRequests.profilesCreate.parse([{name: '', sourceSlug: 'default', chatFirstPreview: true}]),
    /must not be empty/);
  assert.throws(() => profilesRequests.profilesCreate.parse([{name: 'Work', sourceSlug: 'default'}]),
    /Invalid create profile input/);
});

test('appearance drafts reach both saves whole and are refused when they are not aimed at one exact theme', () => {
  const appearance = {
    target: {profileSlug: 'work', revision: '0123456789abcdef', systemDark: true},
    commands: [{kind: 'select', id: 'aurora'}, {kind: 'override', key: 'color.accent', value: null}],
  };
  const save = {slug: 'work', appearance};
  const create = {name: 'Copy', sourceSlug: 'work', chatFirstPreview: false, controls: {buttons: [button], bars: []}, appearance};
  assert.deepEqual(profilesRequests.profilesSave.parse([save]), [save]);
  assert.deepEqual(profilesRequests.profilesCreate.parse([create]), [create]);
  for (const bad of [
    {...appearance, extra: 1}, {...appearance, commands: 'select'}, {...appearance, commands: [1]},
    {...appearance, target: {...appearance.target, revision: 'latest'}},
    {...appearance, target: {...appearance.target, profileSlug: '../work'}},
    {...appearance, target: {...appearance.target, systemDark: 'yes'}},
  ]) {
    assert.throws(() => profilesRequests.profilesSave.parse([{slug: 'work', appearance: bad}]), TypeError);
    assert.throws(() => profilesRequests.profilesCreate.parse([{...create, appearance: bad}]), TypeError);
  }
});

test('create results wrap a parsed snapshot and reject malformed nests', () => {
  assert.deepEqual(parseProfileCreateResult({createdSlug: 'work', snapshot: clone(snapshot)}),
    {createdSlug: 'work', snapshot} satisfies ProfileCreateResult);
  assert.throws(() => parseProfileCreateResult({createdSlug: 'Work', snapshot: clone(snapshot)}), /Invalid profile slug/);
  assert.throws(() => parseProfileCreateResult({createdSlug: 'work', snapshot: {...clone(snapshot), notices: [1]}}),
    /Invalid profile notices/);
});

test('profile file results keep their warnings and validate imported layouts', () => {
  const exported: ProfileExportResult = {path: 'work.zip', warnings: ['Skipped a missing icon']};
  const imported: ProfileImportResult = {slug: 'work', warnings: [], snapshot};
  assert.deepEqual(parseProfileExportResult(exported), exported);
  assert.deepEqual(parseProfileImportResult(imported), imported);
  assert.throws(() => parseProfileExportResult({...exported, warnings: [0]}), TypeError);
  assert.throws(() => parseProfileImportResult({...imported, snapshot: {...snapshot, activeSlug: 'Work'}}), TypeError);
});

test('button context only accepts bounded session and project identifiers, never workspace authority', () => {
  const context = {session: 'local-session', project: 'Work'};
  assert.deepEqual(parseProfileButtonContext(context), context);
  assert.deepEqual(profilesRequests.profilesPrepareButton.parse(['work', 'run', context]), ['work', 'run', context]);
  for (const field of ['busy', 'cwd', 'profile', 'tiles', 'draft', 'theme']) {
    assert.throws(() => parseProfileButtonContext({...context, [field]: true}), /Invalid button context/);
  }
  assert.throws(() => parseProfileButtonContext({...context, session: 'x'.repeat(257)}), /Invalid button context session/);
  assert.throws(() => parseProfileButtonContext({...context, project: 'a\nb'}), /Invalid button context project/);
});

test('prepared buttons parse native actions and reject unknown kinds', () => {
  const prepared = {
    id: 'plan-1',
    origin: 'imported',
    actions: [
      {kind: 'command', value: 'tab.diff'},
      {kind: 'shell', value: 'echo hi'},
      {kind: 'set', key: 'color.accent', value: '#fff'},
    ],
    shellCwd: '/tmp/work',
  };
  assert.deepEqual(parsePreparedButton(prepared), prepared);
  assert.throws(() => parsePreparedButton({...prepared, actions: [{kind: 'shell', value: 'echo hi', when: 'busy'}]}),
    /Invalid button action/);
  assert.throws(() => parsePreparedButton({...prepared, id: '../plan'}), /Invalid button run ID/);
  assert.throws(() => parsePreparedButton({...prepared, origin: 'other'}), /Invalid prepared button/);
  assert.throws(() => parsePreparedButton({...prepared, actions: [{kind: 'mystery', value: 'x'}]}),
    /Invalid button action/);
  assert.throws(() => parsePreparedButton({...prepared, actions: [{kind: 'command', value: 'x', extra: 1}]}),
    /Invalid button action/);
  assert.throws(() => parsePreparedButton({...prepared, shellCwd: ''}), /Invalid button shell folder/);
  assert.throws(() => parsePreparedButton({...prepared, shellCwd: 'a\0b'}), /Invalid button shell folder/);
  assert.throws(() => parsePreparedButton({...prepared, actions: Array.from({length: 65}, () => ({kind: 'notify', value: 'x'}))}),
    /Invalid prepared button actions/);
  assert.equal(parsePreparedButton({...prepared, shellCwd: null}).shellCwd, null);
});

test('plan requests take only an opaque plan id and an action index', () => {
  assert.deepEqual(profilesRequests.profilesRunButtonShell.parse(['plan-1', 3]), ['plan-1', 3]);
  assert.deepEqual(profilesRequests.profilesConfirmButton.parse(['plan-1']), ['plan-1']);
  assert.deepEqual(profilesRequests.profilesFinishButton.parse(['plan-1']), ['plan-1']);
  assert.throws(() => profilesRequests.profilesConfirmButton.parse(['plan/1']), /Invalid button run ID/);
  for (const index of [-1, 64, 1.5, '1', NaN]) {
    assert.throws(() => profilesRequests.profilesRunButtonShell.parse(['plan-1', index]), /Invalid button action index/);
  }
  for (const plan of ['', 'plan 1', 'plan/1', 'p'.repeat(129), null]) {
    assert.throws(() => profilesRequests.profilesFinishButton.parse([plan]), /Invalid button run ID/);
  }
  assert.throws(() => profilesRequests.profilesRunButtonShell.parse(['plan-1', 0, '/tmp']), /expects 2 arguments/);
  assert.throws(() => profilesRequests.profilesFinishButton.parse(['plan-1', 'run']), /expects 1 arguments/);
});

type PolicyCase = {kind: Exclude<ButtonAction['kind'], 'set'>; value: string; allowed: boolean};

function expectedImportedCommand(kind: PolicyCase['kind'], value: string): string {
  switch (kind) {
    case 'command': return value;
    case 'open': return `tab.${value}`;
    case 'theme': return `theme.${value}`;
    case 'profile': return `profile.${value}`;
    default: assert.fail(`Unexpected disallowed kind: ${kind}`);
  }
}

test('importedPolicyViolation matches the shared policy fixture', () => {
  const cases: readonly PolicyCase[] = JSON.parse(
    readFileSync(new URL('./fixtures/imported-policy.json', import.meta.url), 'utf8'),
  );
  assert.ok(cases.length > 0);
  for (const entry of cases) {
    const action: ButtonAction = {kind: entry.kind, value: entry.value};
    const actual = importedPolicyViolation(action);
    if (entry.allowed) {
      assert.equal(actual, null, JSON.stringify(entry));
    } else {
      assert.equal(
        actual,
        `Command \`${expectedImportedCommand(entry.kind, entry.value)}\` is not allowed for imported profiles.`,
        JSON.stringify(entry),
      );
    }
  }
});
