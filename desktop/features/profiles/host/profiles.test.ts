import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow, MessageBoxOptions, MessageBoxReturnValue} from 'electron';
import {browserActions, watchMainRenderer, type DesktopHandle} from '../../../app/host/api';
import type {Request} from '../../../app/shared/request';
import {profilesRequests, type ProfileButton} from '../shared/api';
import {registerProfiles, shownShellCommand, type ButtonPlanOptions, type ProfileDialogs, type ProfilesNative} from './profiles';

type Handler = (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>;

const button: ProfileButton = {
  id: 'run', label: 'Run', icon: null, tooltip: null, keys: null, iconOnly: false,
  actions: [{kind: 'open', value: 'files'}], legacy: null,
};

const snapshot = {
  activeSlug: 'work',
  profiles: [{slug: 'work', name: 'Work', isActive: true}],
  active: null,
  activeError: null,
  notices: [],
};

const frame = {url: 'file:///desktop/dist/renderer/index.html'};
function windowWith(id: number, mainFrame = frame, isDestroyed = () => false) {
  return {
    isDestroyed,
    webContents: {id, isDestroyed, mainFrame},
  } as unknown as BrowserWindow;
}
const window = windowWith(1);

function setup(
  native: Partial<ProfilesNative>,
  dialogs: Partial<ProfileDialogs> = {},
  openPath = async (_folder: string) => '',
  plans: ButtonPlanOptions = {},
  share?: DesktopHandle,
) {
  const handlers = new Map<string, Handler>();
  const complete: ProfilesNative = {
    profilesSnapshot: async () => JSON.stringify(snapshot),
    profilesSwitch: async () => JSON.stringify(snapshot),
    profilesCreate: async () => JSON.stringify({createdSlug: 'work', snapshot}),
    profilesRename: async () => JSON.stringify(snapshot),
    profilesDelete: async () => JSON.stringify(snapshot),
    profilesSaveLayout: async () => JSON.stringify(snapshot),
    profilesExport: async () => JSON.stringify({path: '/tmp/work.omgui-profile', warnings: []}),
    profilesImport: async () => JSON.stringify({slug: 'work', warnings: [], snapshot}),
    profilesActiveFolder: async () => '/data/profiles/work',
    profilesSaveButton: async () => JSON.stringify(snapshot),
    profilesDeleteButton: async () => JSON.stringify(snapshot),
    profilesSaveBar: async () => JSON.stringify(snapshot),
    profilesPrepareButton: async () => prepared([{kind: 'notify', value: 'done'}]),
    profilesRunButtonShell: async () => null,
    profilesFinishButton: async () => {},
    ...native,
  };
  const profiles = registerProfiles(share ?? (<Args extends unknown[]>(request: Request<Args>, run: (window: BrowserWindow, ...args: Args) => Promise<unknown>) => {
    handlers.set(request.channel, async (sender, ...args) => run(sender, ...request.parse(args)));
  }), complete, '/data', openPath, {
    showSaveDialog: async () => ({canceled: true, filePath: ''}),
    showOpenDialog: async () => ({canceled: true, filePaths: []}),
    showMessageBox: async () => ({response: 0, checkboxChecked: false}),
    ...dialogs,
  }, () => false, plans);
  const callFrom = (sender: BrowserWindow, channel: string, ...args: unknown[]) =>
    handlers.get(`omgui:${channel}`)!(sender, ...args);
  const call = (channel: string, ...args: unknown[]) => callFrom(window, channel, ...args);
  return {call, callFrom, profiles};
}

test('profile edits pass validated JSON to the native module and return a parsed snapshot', async () => {
  const profilesSaveButton = mock.fn(async (_dir: string, _json: string) => JSON.stringify(snapshot));
  const profilesSaveBar = mock.fn(async (_dir: string, _json: string) => JSON.stringify(snapshot));
  const {call} = setup({profilesSaveButton, profilesSaveBar});

  assert.deepEqual(await call('profilesSnapshot'), snapshot);
  assert.deepEqual(await call('profilesSaveButton', {previousId: null, button, bars: []}), snapshot);
  assert.deepEqual(profilesSaveButton.mock.calls[0].arguments, [
    '/data', JSON.stringify({previousId: null, button, bars: []}),
  ]);
  assert.deepEqual(await call('profilesSaveBar', {kind: 'add', id: 'top', place: 'topbar'}), snapshot);
  assert.equal(profilesSaveBar.mock.calls[0].arguments[1], JSON.stringify({kind: 'add', id: 'top', place: 'topbar'}));

  await assert.rejects(call('profilesSaveButton', {previousId: null, button, bars: []}, 'extra'), /expects 1 arguments/);
  await assert.rejects(call('profilesDeleteButton', 'Run'), /Invalid button ID/);
  assert.equal(profilesSaveButton.mock.callCount(), 1);
});

test('the active folder opens only after the native module resolves it', async () => {
  const profilesActiveFolder = mock.fn(async (_dir: string) => '/data/profiles/work');
  const open = mock.fn(async (_folder: string) => '');
  const {call} = setup({profilesActiveFolder}, {}, open);
  assert.equal(await call('profilesOpenFolder'), undefined);
  assert.deepEqual(profilesActiveFolder.mock.calls[0].arguments, ['/data']);
  assert.deepEqual(open.mock.calls[0].arguments, ['/data/profiles/work']);

  const failing = setup({}, {}, async () => 'no file manager');
  await assert.rejects(failing.call('profilesOpenFolder'), /Could not open the profile folder: no file manager/);
});

test('export uses the host save dialog and never takes a destination from the renderer', async () => {
  const profilesExport = mock.fn(async (_dir: string, _slug: string, _path: string) =>
    JSON.stringify({path: '/tmp/out.omgui-profile', warnings: ['a warning']}));
  const showSaveDialog = mock.fn(async () => ({canceled: false, filePath: '/tmp/out.omgui-profile'}));
  const {call} = setup({profilesExport}, {showSaveDialog});

  assert.deepEqual(await call('profilesExport', 'work'), {path: '/tmp/out.omgui-profile', warnings: ['a warning']});
  assert.deepEqual(profilesExport.mock.calls[0].arguments, ['/data', 'work', '/tmp/out.omgui-profile']);
  await assert.rejects(call('profilesExport', 'work', '/tmp/elsewhere'), /expects 1 arguments/);

  const cancelled = setup({profilesExport}, {showSaveDialog: async () => ({canceled: true, filePath: ''})});
  assert.equal(await cancelled.call('profilesExport', 'work'), null);
  assert.equal(profilesExport.mock.callCount(), 1);
});

test('a window that closes during the dialog gets no import or export', async () => {
  const profilesImport = mock.fn(async () => JSON.stringify({slug: 'work', warnings: [], snapshot}));
  const profilesExport = mock.fn(async () => JSON.stringify({path: '/tmp/x', warnings: []}));
  const {call} = setup({profilesImport});
  let exportDestroyed = false;
  let importDestroyed = false;
  const exporting = {
    isDestroyed: () => exportDestroyed,
    webContents: {isDestroyed: () => false, mainFrame: frame},
  } as unknown as BrowserWindow;
  const importing = {
    isDestroyed: () => importDestroyed,
    webContents: {isDestroyed: () => false, mainFrame: frame},
  } as unknown as BrowserWindow;
  const {callFrom} = setup({profilesImport, profilesExport}, {
    showSaveDialog: async () => {
      assert.equal(exportDestroyed, false);
      exportDestroyed = true;
      return {canceled: false, filePath: '/tmp/x.omgui-profile'};
    },
    showOpenDialog: async () => {
      assert.equal(importDestroyed, false);
      importDestroyed = true;
      return {canceled: false, filePaths: ['/tmp/in.omgui-profile']};
    },
    showMessageBox: async () => ({response: 1, checkboxChecked: false}),
  });

  assert.equal(await callFrom(exporting, 'profilesExport', 'work'), null);
  assert.equal(await callFrom(importing, 'profilesImport'), null);
  assert.equal(exportDestroyed, true);
  assert.equal(importDestroyed, true);
  assert.equal(profilesExport.mock.callCount(), 0);
  assert.equal(profilesImport.mock.callCount(), 0);
  assert.equal(await call('profilesImport'), null, 'the default dialog cancels');
  assert.equal(profilesImport.mock.callCount(), 0);
});

const context = {session: 'local-session', project: 'Work'};

function prepared(actions: unknown[], shellCwd: string | null = null, origin = 'local') {
  return JSON.stringify({id: 'plan-1', origin, actions, shellCwd});
}

test('prepare compiles natively and a shell step runs once through its bound plan', async () => {
  const profilesPrepareButton = mock.fn(async () => prepared(
    [{kind: 'shell', value: 'echo hi'}, {kind: 'notify', value: 'done'}], '/tmp/work',
  ));
  const profilesRunButtonShell = mock.fn(async () => 'hi');
  const profilesFinishButton = mock.fn(async () => {});
  const showMessageBox = mock.fn(async (_window: BrowserWindow, _options: MessageBoxOptions) =>
    ({response: 0, checkboxChecked: false}));
  const {call} = setup({profilesPrepareButton, profilesRunButtonShell, profilesFinishButton}, {showMessageBox});

  assert.deepEqual(await call('profilesPrepareButton', 'work', 'run', context), {
    id: 'plan-1',
    origin: 'local',
    actions: [{kind: 'shell', value: 'echo hi'}, {kind: 'notify', value: 'done'}],
    shellCwd: '/tmp/work',
  });
  assert.deepEqual(profilesPrepareButton.mock.calls[0].arguments, [
    '/data', 'work', 'run', JSON.stringify(context),
  ]);

  assert.equal(await call('profilesRunButtonShell', 'plan-1', 0), 'hi');
  const options = showMessageBox.mock.calls[0].arguments[1];
  assert.deepEqual(options.buttons, ['Run once', 'Cancel']);
  assert.equal(options.defaultId, 1, 'the safe default declines');
  assert.equal(options.cancelId, 1);
  assert.match(options.detail ?? '', /echo hi/);
  assert.match(options.detail ?? '', /\/tmp\/work/);
  assert.deepEqual(profilesRunButtonShell.mock.calls[0].arguments, ['/data', 'plan-1', 0]);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /already ran/);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 1), /not a shell command/);
  assert.equal(profilesRunButtonShell.mock.callCount(), 1);

  assert.equal(await call('profilesFinishButton', 'plan-1'), undefined);
  assert.deepEqual(profilesFinishButton.mock.calls[0].arguments, ['/data', 'plan-1']);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /Unknown button run/);
});

function setupShell(output: string | null, dialogs: Partial<ProfileDialogs> = {}, plans: ButtonPlanOptions = {}) {
  const profilesPrepareButton = mock.fn(async () => prepared([{kind: 'shell', value: 'echo hi'}], '/tmp/work'));
  const profilesRunButtonShell = mock.fn(async () => output);
  const profilesFinishButton = mock.fn(async () => {});
  const host = setup({profilesPrepareButton, profilesRunButtonShell, profilesFinishButton}, dialogs, undefined, plans);
  return {...host, profilesRunButtonShell, profilesFinishButton};
}

test('canceling a plan frees it and prevents later shell calls', async () => {
  const {call, profilesRunButtonShell, profilesFinishButton} = setupShell(null);

  await call('profilesPrepareButton', 'work', 'run', context);
  await call('profilesFinishButton', 'plan-1');
  assert.equal(profilesFinishButton.mock.callCount(), 1);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /Unknown button run/);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);
});

test('expired plans are released and rejected', async () => {
  let at = 0;
  const {call, profilesRunButtonShell, profilesFinishButton} = setupShell(null, {}, {
    now: () => at,
    ttlMs: 1_000,
  });

  await call('profilesPrepareButton', 'work', 'run', context);
  at = 1_000;
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /expired/);
  assert.deepEqual(profilesFinishButton.mock.calls[0].arguments, ['/data', 'plan-1']);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /Unknown button run/);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);
});

test('another window cannot use or finish a plan', async () => {
  const {call, callFrom, profilesRunButtonShell, profilesFinishButton} = setupShell(null);
  const other = windowWith(2);

  await call('profilesPrepareButton', 'work', 'run', context);
  await assert.rejects(callFrom(other, 'profilesRunButtonShell', 'plan-1', 0), /Unknown button run/);
  assert.equal(await callFrom(other, 'profilesFinishButton', 'plan-1'), undefined);
  assert.equal(profilesFinishButton.mock.callCount(), 0);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);

  assert.equal(await call('profilesRunButtonShell', 'plan-1', 0), null);
  assert.equal(profilesRunButtonShell.mock.callCount(), 1);
});

test('a shell plan without a trusted folder and malformed native actions are refused', async () => {
  const profilesFinishButton = mock.fn(async () => {});
  const noFolder = setup({
    profilesPrepareButton: async () => prepared([{kind: 'shell', value: 'echo hi'}]),
    profilesFinishButton,
  });
  await assert.rejects(noFolder.call('profilesPrepareButton', 'work', 'run', context), /safe shell folder/);
  assert.deepEqual(profilesFinishButton.mock.calls[0].arguments, ['/data', 'plan-1']);

  const malformed = setup({
    profilesPrepareButton: async () => prepared([{kind: 'mystery', value: 'x'}]),
  });
  await assert.rejects(malformed.call('profilesPrepareButton', 'work', 'run', context), /Invalid button action/);

  const brokenJson = setup({profilesPrepareButton: async () => 'not json'});
  await assert.rejects(brokenJson.call('profilesPrepareButton', 'work', 'run', context));
});

test('fake shell calls never reach the native module', async () => {
  const profilesRunButtonShell = mock.fn(async () => null);
  const {call} = setup({profilesRunButtonShell});
  await assert.rejects(call('profilesRunButtonShell', 'plan-missing', 0), /Unknown button run/);
  await assert.rejects(Reflect.apply(call, undefined, ['profilesRunButtonShell', 'plan-1', 0, '/tmp/elsewhere']),
    /expects 2 arguments/);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);
});

test('waiting plans are capped per window and finishing one frees a slot', async () => {
  let next = 0;
  const profilesPrepareButton = mock.fn(async () => JSON.stringify({
    id: `plan-${++next}`, origin: 'local', actions: [], shellCwd: null,
  }));
  const {call} = setup({profilesPrepareButton}, {}, async () => '', {capacity: 2});

  await call('profilesPrepareButton', 'work', 'run', context);
  await call('profilesPrepareButton', 'work', 'run', context);
  await assert.rejects(call('profilesPrepareButton', 'work', 'run', context), /Too many button runs/);
  assert.equal(profilesPrepareButton.mock.callCount(), 2);

  await call('profilesFinishButton', 'plan-1');
  assert.equal((await call('profilesPrepareButton', 'work', 'run', context) as {id: string}).id, 'plan-3');
  assert.equal(profilesPrepareButton.mock.callCount(), 3);
});

test('a denied shell approval releases the plan and never runs the native command', async () => {
  const showMessageBox = mock.fn(async () => ({response: 1, checkboxChecked: false}));
  const {call, profilesRunButtonShell, profilesFinishButton} = setupShell('hi', {showMessageBox});

  await call('profilesPrepareButton', 'work', 'run', context);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /canceled/);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);
  assert.deepEqual(profilesFinishButton.mock.calls[0].arguments, ['/data', 'plan-1']);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /Unknown button run/);
  assert.equal(showMessageBox.mock.callCount(), 1);
});

test('a reserved shell index blocks a concurrent approval', async () => {
  let approve: ((value: MessageBoxReturnValue) => void) | undefined;
  const showMessageBox = mock.fn(() => new Promise<MessageBoxReturnValue>(resolve => { approve = resolve; }));
  const {call, profilesRunButtonShell} = setupShell('hi', {showMessageBox});

  await call('profilesPrepareButton', 'work', 'run', context);
  const first = call('profilesRunButtonShell', 'plan-1', 0);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /waiting for approval/);
  assert.equal(showMessageBox.mock.callCount(), 1);
  approve!({response: 0, checkboxChecked: false});
  assert.equal(await first, 'hi');
  assert.equal(profilesRunButtonShell.mock.callCount(), 1);
});

for (const [name, id, change] of [
  ['a window destroyed during approval cannot approve the shell step', 9, 'destroy'],
  ['a navigation during approval invalidates the shell step', 10, 'navigate'],
  ['a navigation before the shell call invalidates the plan', 11, 'before'],
] as const) {
  test(name, async () => {
    let destroyed = false;
    const customFrame = {...frame};
    const custom = windowWith(id, customFrame, () => destroyed);
    const navigate = () => { customFrame.url = 'file:///other/index.html'; };
    const showMessageBox = mock.fn(async () => {
      if (change === 'destroy') destroyed = true;
      else navigate();
      return {response: 0, checkboxChecked: false};
    });
    const {callFrom, profilesRunButtonShell, profilesFinishButton} = setupShell('hi', {showMessageBox});

    await callFrom(custom, 'profilesPrepareButton', 'work', 'run', context);
    if (change === 'before') navigate();
    const reason = change === 'before' ? /no longer belongs/ : /changed while/;
    await assert.rejects(callFrom(custom, 'profilesRunButtonShell', 'plan-1', 0), reason);
    assert.equal(showMessageBox.mock.callCount(), change === 'before' ? 0 : 1);
    assert.equal(profilesRunButtonShell.mock.callCount(), 0);
    assert.deepEqual(profilesFinishButton.mock.calls[0].arguments, ['/data', 'plan-1']);
  });
}

test('a plan that expires during approval cannot run', async () => {
  let at = 0;
  const showMessageBox = mock.fn(async () => {
    at = 2_000;
    return {response: 0, checkboxChecked: false};
  });
  const {call, profilesRunButtonShell, profilesFinishButton} = setupShell('hi', {showMessageBox}, {
    now: () => at,
    ttlMs: 1_000,
  });

  await call('profilesPrepareButton', 'work', 'run', context);
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /expired while/);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);
  assert.deepEqual(profilesFinishButton.mock.calls[0].arguments, ['/data', 'plan-1']);
});

test('finishing during approval prevents the pending shell step', async () => {
  let approve: ((value: MessageBoxReturnValue) => void) | undefined;
  const showMessageBox = mock.fn(() => new Promise<MessageBoxReturnValue>(resolve => { approve = resolve; }));
  const {call, profilesRunButtonShell, profilesFinishButton} = setupShell('hi', {showMessageBox});

  await call('profilesPrepareButton', 'work', 'run', context);
  const pending = call('profilesRunButtonShell', 'plan-1', 0);
  await call('profilesFinishButton', 'plan-1');
  approve!({response: 0, checkboxChecked: false});
  await assert.rejects(pending, /ended while/);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);
  assert.equal(profilesFinishButton.mock.callCount(), 1);
});

test('each shell step needs its own approval with its retained command', async () => {
  const showMessageBox = mock.fn(async (_window: BrowserWindow, _options: MessageBoxOptions) =>
    ({response: 0, checkboxChecked: false}));
  const profilesRunButtonShell = mock.fn(async (_dir: string, _plan: string, _index: number) => null);
  const {call} = setup({
    profilesPrepareButton: async () => prepared(
      [{kind: 'shell', value: 'echo one'}, {kind: 'notify', value: 'middle'}, {kind: 'shell', value: 'echo two'}],
      '/tmp/work',
    ),
    profilesRunButtonShell,
  }, {showMessageBox});

  await call('profilesPrepareButton', 'work', 'run', context);
  await call('profilesRunButtonShell', 'plan-1', 0);
  await call('profilesRunButtonShell', 'plan-1', 2);
  assert.equal(showMessageBox.mock.callCount(), 2);
  assert.match(showMessageBox.mock.calls[0].arguments[1].detail ?? '', /echo one/);
  assert.match(showMessageBox.mock.calls[1].arguments[1].detail ?? '', /echo two/);
  assert.deepEqual(profilesRunButtonShell.mock.calls.map(entry => entry.arguments[2]), [0, 2]);
});

test('imported confirmation returns the retained host plan', async () => {
  const allowedActions = [{kind: 'command', value: 'tab.diff'}, {kind: 'prompt', value: 'hello'}];
  const profilesPrepareButton = mock.fn(async () => prepared(allowedActions, null, 'imported'));
  const {call} = setup({profilesPrepareButton});
  await call('profilesPrepareButton', 'work', 'run', context);
  assert.deepEqual(await call('profilesConfirmButton', 'plan-1'), {
    id: 'plan-1', origin: 'imported', actions: allowedActions, shellCwd: null,
  });
  await assert.rejects(Reflect.apply(call, undefined, ['profilesConfirmButton', 'plan-1', 'extra']),
    /expects 1 arguments/);
});

test('imported preparation passes native policy rejection through without releasing a plan', async () => {
  const error = new Error('Command `session.new` is not allowed for imported profiles.');
  const profilesFinishButton = mock.fn(async () => {});
  const {call} = setup({
    profilesPrepareButton: async () => { throw error; },
    profilesFinishButton,
  });
  await assert.rejects(
    call('profilesPrepareButton', 'work', 'run', context),
    {message: error.message},
  );
  assert.equal(profilesFinishButton.mock.callCount(), 0);
  await assert.rejects(call('profilesConfirmButton', 'plan-1'), /Unknown button run/);
});

test('a shell request cannot bypass a native imported rejection', async () => {
  const error = new Error('Command `session.new` is not allowed for imported profiles.');
  const showMessageBox = mock.fn(async () => ({response: 0, checkboxChecked: false}));
  const profilesRunButtonShell = mock.fn(async () => null);
  const profilesFinishButton = mock.fn(async () => {});
  const {call} = setup({
    profilesPrepareButton: async () => { throw error; },
    profilesRunButtonShell,
    profilesFinishButton,
  }, {showMessageBox});
  await assert.rejects(
    call('profilesPrepareButton', 'work', 'run', context),
    {message: error.message},
  );
  await assert.rejects(call('profilesRunButtonShell', 'plan-1', 0), /Unknown button run/);
  assert.equal(profilesFinishButton.mock.callCount(), 0);
  assert.equal(showMessageBox.mock.callCount(), 0);
  assert.equal(profilesRunButtonShell.mock.callCount(), 0);
  await assert.rejects(call('profilesConfirmButton', 'plan-1'), /Unknown button run/);
});

test('imported confirmation allows the Diff command and denies after expiry or navigation', async () => {
  let at = 0;
  const profilesFinishButton = mock.fn(async () => {});
  const expired = setup({
    profilesPrepareButton: async () => prepared([{kind: 'command', value: 'tab.diff'}], null, 'imported'),
    profilesFinishButton,
  }, {}, async () => '', {now: () => at, ttlMs: 1_000});
  await expired.call('profilesPrepareButton', 'work', 'run', context);
  at = 1_000;
  await assert.rejects(expired.call('profilesConfirmButton', 'plan-1'), /expired/);
  assert.equal(profilesFinishButton.mock.callCount(), 1);

  const customFrame = {...frame};
  const custom = windowWith(12, customFrame);
  const navigated = setup({
    profilesPrepareButton: async () => prepared([{kind: 'open', value: 'diff'}], null, 'imported'),
  });
  await navigated.callFrom(custom, 'profilesPrepareButton', 'work', 'run', context);
  customFrame.url = 'file:///other/index.html';
  await assert.rejects(navigated.callFrom(custom, 'profilesConfirmButton', 'plan-1'), /no longer belongs/);
});

test('window close, renderer loss and main-frame navigation release every plan', async () => {
  const {EventEmitter} = await import('node:events');
  function fakeWindow(id: number) {
    const web = Object.assign(new EventEmitter(), {
      id, isDestroyed: () => false, mainFrame: {...frame},
    });
    const win = Object.assign(new EventEmitter(), {isDestroyed: () => false, webContents: web});
    return {win: win as unknown as BrowserWindow, events: {window: win, web}};
  }

  for (const kind of ['closed', 'render-process-gone', 'navigation', 'same-document'] as const) {
    const {callFrom, profiles, profilesFinishButton} = setupShell(null);
    const fake = fakeWindow(20);
    watchMainRenderer(fake.win, {profiles, accounts() {}, voice() {}, terminal() {}, notes() {}});
    await callFrom(fake.win, 'profilesPrepareButton', 'work', 'run', context);
    fake.events.web.emit('did-start-navigation', {isMainFrame: false});
    assert.equal(profilesFinishButton.mock.callCount(), 0);
    if (kind === 'closed') fake.events.window.emit('closed');
    else if (kind === 'render-process-gone') fake.events.web.emit('render-process-gone');
    else fake.events.web.emit('did-start-navigation', {isMainFrame: true, isSameDocument: kind === 'same-document'});
    assert.equal(profilesFinishButton.mock.callCount(), 1, kind);
    await assert.rejects(callFrom(fake.win, 'profilesRunButtonShell', 'plan-1', 0), /Unknown button run/, kind);
    if (kind === 'render-process-gone') {
      await callFrom(fake.win, 'profilesPrepareButton', 'work', 'run', context);
      fake.events.web.emit('render-process-gone');
      assert.equal(profilesFinishButton.mock.callCount(), 2);
      await assert.rejects(callFrom(fake.win, 'profilesRunButtonShell', 'plan-1', 0), /Unknown button run/);
    }
  }
});

test('shell confirmation shows hidden characters and refuses commands too long to show whole', () => {
  assert.equal(shownShellCommand('echo hi\nls'), 'echo hi\nls');
  assert.equal(shownShellCommand('rm -rf x\u202Etxt.\tok\r'), 'rm -rf x\\u{202E}txt.\\u{9}ok\\u{D}');
  assert.equal(shownShellCommand('a\u200Bb\u2028c'), 'a\\u{200B}b\\u{2028}c');
  assert.equal(shownShellCommand('x'.repeat(2001)), null);
  assert.equal(shownShellCommand(Array(21).fill('ls').join('\n')), null);
});

test('a browser reads profiles but cannot switch them, run buttons or reach profile files', async () => {
  const changes: unknown[] = [];
  const actions = browserActions(() => window, () => assert.fail('a browser must not switch profiles'),
    (change, result) => {changes.push([change, result]);});
  const unexpected = () => assert.fail('a browser must not reach desktop-only profile actions');
  setup({
    profilesSwitch: unexpected, profilesDelete: unexpected, profilesSaveButton: unexpected,
    profilesPrepareButton: unexpected, profilesRunButtonShell: unexpected, profilesImport: unexpected,
  }, {}, unexpected, {}, actions.share);
  assert.deepEqual(await actions.invoke({}, profilesRequests.profilesSnapshot.channel, []), snapshot);
  assert.deepEqual(changes, [['snapshotProfile', snapshot]]);
  for (const [request, ...args] of [
    [profilesRequests.profilesSwitch, 'work'], [profilesRequests.profilesDelete, 'work'],
    [profilesRequests.profilesSaveButton, {previousId: null, button, bars: []}],
    [profilesRequests.profilesPrepareButton, 'work', 'run', {}], [profilesRequests.profilesRunButtonShell, 'plan-1', 0],
    [profilesRequests.profilesOpenFolder], [profilesRequests.profilesImport],
  ] as const) {
    await assert.rejects(actions.invoke({}, request.channel, args), /requires the desktop app/, request.channel);
  }
});
