import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {test, mock} from 'node:test';
import type {BrowserWindow} from 'electron';
import {accountsRequests, type AccountLoginState, type NativeAccountLoginState} from '../shared/api';
import {createOmguiBridge} from '../../../app/composition/bridge';
import {watchMainRenderer, type DesktopHandle} from '../../../app/host/api';
import {registerAccounts, type AccountsNative} from './accounts';

const dataDir = '/fixture';
const sessionId = '0123456789abcdef0123456789abcdef';
const ticket = 'fedcba9876543210fedcba9876543210';

function fakeWindow(id: number): BrowserWindow {
  const webContents = Object.assign(new EventEmitter(), {id});
  return Object.assign(new EventEmitter(), {id, webContents}) as unknown as BrowserWindow;
}

function setup(native: AccountsNative) {
  const handlers = new Map<string, (window: BrowserWindow, args: unknown[]) => Promise<unknown>>();
  const handle: DesktopHandle = (request, run) => {
    handlers.set(request.channel, async (window, args) => run(window, ...request.parse(args)));
  };
  const opened: string[] = [];
  const copied: string[] = [];
  const accounts = registerAccounts(handle, native, dataDir, {
    openExternal: async url => { opened.push(url); },
    writeClipboard: text => { copied.push(text); },
  });
  const invoke = (window: BrowserWindow, channel: string, ...args: unknown[]) =>
    handlers.get(channel)!(window, args);
  const watch = (window: BrowserWindow) => watchMainRenderer(window, {
    accounts, profiles() {}, terminal() {}, voice() {}, notes() {},
  });
  return {invoke, opened, copied, watch};
}

function loginState(overrides: Partial<NativeAccountLoginState> = {}) {
  return JSON.stringify({
    sessionId,
    seq: 2,
    phase: 'browser',
    url: 'https://auth.example/authorize',
    copyUrl: 'http://localhost:8123/launch-secret',
    urlSeq: 2,
    autoOpen: true,
    instructions: null,
    progress: null,
    prompt: null,
    account: null,
    error: null,
    ...overrides,
  });
}

function baseNative(overrides: Partial<AccountsNative> = {}): AccountsNative {
  return {
    accountsList: async () => '[]',
    accountsLogin: async () => loginState(),
    accountsLoginUpdates: async () => null,
    accountsLoginInput: async () => {},
    accountsLoginCancel: async () => {},
    accountsCredentials: async () => JSON.stringify([
      {ticket, label: 'Personal', detail: 'OAuth', active: true},
    ]),
    accountsSignOut: async () => JSON.stringify({remainingSource: null}),
    ...overrides,
  };
}

test('auto-opens login URL once via shell.openExternal, hides copyUrl from renderer, and opens/copies by session ID', async () => {
  const win1 = fakeWindow(1);
  const win2 = fakeWindow(2);
  let pollCount = 0;
  const {invoke, opened, copied} = setup(baseNative({
    accountsLoginUpdates: async () => {
      pollCount++;
      return loginState({
        seq: pollCount === 1 ? 3 : 4,
        phase: pollCount === 1 ? 'browser' : 'succeeded',
        urlSeq: pollCount === 1 ? 2 : 4,
        progress: 'Checking browser…',
        account: pollCount === 1 ? null : 'Personal',
      });
    },
  }));

  const state = await invoke(win1, accountsRequests.accountsLogin.channel, {harness: 'omp', provider: 'anthropic'}) as AccountLoginState;
  assert.equal(state.displayUrl, 'https://auth.example/authorize');
  assert.equal(state.hasCopyUrl, true);
  assert.deepEqual(state, {
    sessionId, seq: 2, phase: 'browser', displayUrl: 'https://auth.example/authorize', hasCopyUrl: true,
    instructions: null, progress: null, prompt: null, account: null, error: null,
  });
  assert.ok(!JSON.stringify(state).includes('launch-secret'));
  assert.deepEqual(opened, ['https://auth.example/authorize']);

  await assert.rejects(invoke(win2, accountsRequests.accountsLoginOpenUrl.channel, sessionId), /no longer available/);
  await assert.rejects(invoke(win2, accountsRequests.accountsLoginCopyUrl.channel, sessionId), /no longer available/);

  await invoke(win1, accountsRequests.accountsLoginOpenUrl.channel, sessionId);
  await invoke(win1, accountsRequests.accountsLoginCopyUrl.channel, sessionId);
  assert.deepEqual(opened, ['https://auth.example/authorize', 'https://auth.example/authorize']);
  assert.deepEqual(copied, ['http://localhost:8123/launch-secret']);

  const next = await invoke(win1, accountsRequests.accountsLoginUpdates.channel, sessionId, 2, 0) as AccountLoginState;
  assert.equal(next.progress, 'Checking browser…');
  assert.equal(opened.length, 2);

  const done = await invoke(win1, accountsRequests.accountsLoginUpdates.channel, sessionId, 3, 0) as AccountLoginState;
  assert.equal(done.phase, 'succeeded');
  assert.equal(opened.length, 2);
  await assert.rejects(invoke(win1, accountsRequests.accountsLoginOpenUrl.channel, sessionId), /already ended/);
});

function deferredLogin() {
  let resolve!: (value: string) => void;
  const promise = new Promise<string>(done => { resolve = done; });
  return {promise, resolve};
}

for (const action of ['cancel', 'replace', 'continue']) {
  test(`a delayed login poll only opens a URL for a current session (${action})`, async () => {
    const window = fakeWindow(1);
    const key = {harness: 'omp', provider: 'anthropic'};
    const poll = deferredLogin();
    const updates = mock.fn(() => poll.promise);
    const {invoke, opened} = setup(baseNative({
      accountsLogin: async () => loginState({phase: 'starting', url: null, urlSeq: null}),
      accountsLoginUpdates: updates,
    }));
    await invoke(window, accountsRequests.accountsLogin.channel, key);
    const pending = invoke(window, accountsRequests.accountsLoginUpdates.channel, sessionId, 2, 1000);
    assert.equal(updates.mock.callCount(), 1);
    if (action === 'cancel') await invoke(window, accountsRequests.accountsLoginCancel.channel, sessionId);
    if (action === 'replace') await invoke(window, accountsRequests.accountsLogin.channel, key);
    poll.resolve(loginState({seq: 3, urlSeq: 3}));
    const result = await pending;
    if (action === 'continue') {
      assert.ok(result);
      assert.deepEqual(opened, ['https://auth.example/authorize']);
    } else {
      assert.equal(result, null);
      assert.deepEqual(opened, []);
    }
    if (action === 'cancel') {
      assert.equal(await invoke(window, accountsRequests.accountsLoginUpdates.channel, sessionId, 2, 0), null);
      assert.equal(updates.mock.callCount(), 1);
    }
  });
}

test('a pending login cannot open a URL after navigation', async () => {
  const window = fakeWindow(1);
  const cancelled: string[] = [];
  const start = deferredLogin();
  const {invoke, opened, watch} = setup(baseNative({
    accountsLogin: async () => start.promise,
    accountsLoginCancel: async (_, id) => { cancelled.push(id); },
  }));
  watch(window);
  const pending = invoke(window, accountsRequests.accountsLogin.channel, {harness: 'omp', provider: 'anthropic'});
  (window.webContents as EventEmitter).emit('did-start-navigation', {isMainFrame: true});
  start.resolve(loginState());
  await assert.rejects(pending, /no longer available/);
  assert.deepEqual(cancelled, [sessionId]);
  assert.deepEqual(opened, []);
});

test('an old sign-in cannot erase its replacement after navigation or cancel another window', async () => {
  const window = fakeWindow(1);
  const other = fakeWindow(2);
  const first = deferredLogin();
  const replacement = deferredLogin();
  const cancelled: string[] = [];
  const requests = [first, replacement];
  const {invoke, watch, opened} = setup(baseNative({
    accountsLogin: async () => requests.shift()?.promise ?? loginState({sessionId: 'f'.repeat(32)}),
    accountsLoginCancel: async (_, id) => { cancelled.push(id); },
  }));
  const key = {harness: 'omp', provider: 'anthropic'};
  watch(window);
  watch(other);
  const contents = window.webContents as EventEmitter;
  const stale = invoke(window, accountsRequests.accountsLogin.channel, key);
  contents.emit('did-start-navigation', {isMainFrame: false, isSameDocument: false});
  await assert.rejects(invoke(window, accountsRequests.accountsLogin.channel, key), /already starting/);
  contents.emit('did-start-navigation', {isMainFrame: true, isSameDocument: true});
  const active = invoke(window, accountsRequests.accountsLogin.channel, key);
  first.resolve(loginState());
  await assert.rejects(stale, /no longer available/);
  assert.deepEqual(cancelled, [sessionId]);
  assert.deepEqual(opened, []);
  await assert.rejects(invoke(window, accountsRequests.accountsLogin.channel, key), /already starting/);
  replacement.resolve(loginState({sessionId: ticket}));
  await active;
  await invoke(other, accountsRequests.accountsLogin.channel, key);
  contents.emit('render-process-gone');
  contents.emit('destroyed');
  assert.deepEqual(cancelled, [sessionId, ticket]);
  (other.webContents as EventEmitter).emit('destroyed');
  assert.deepEqual(cancelled, [sessionId, ticket, 'f'.repeat(32)]);
});

test('a duplicate start leaves the first pending login intact', async () => {
  const window = fakeWindow(1);
  const key = {harness: 'omp', provider: 'anthropic'};
  const start = deferredLogin();
  const accountsLogin = mock.fn(() => start.promise);
  const {invoke, opened} = setup(baseNative({accountsLogin}));
  const pending = invoke(window, accountsRequests.accountsLogin.channel, key);
  await assert.rejects(invoke(window, accountsRequests.accountsLogin.channel, key), /already starting/);
  start.resolve(loginState());
  await pending;
  assert.equal(accountsLogin.mock.callCount(), 1);
  assert.deepEqual(opened, ['https://auth.example/authorize']);
});

test('terminal login states may retain a URL but never launch it', async () => {
  const window = fakeWindow(1);
  const key = {harness: 'omp', provider: 'anthropic'};
  const {invoke, opened} = setup(baseNative({
    accountsLogin: async () => loginState({phase: 'cancelled'}),
  }));
  await invoke(window, accountsRequests.accountsLogin.channel, key);
  assert.deepEqual(opened, []);
});

test('sign-out tickets are window-scoped and single-use', async () => {
  const win1 = fakeWindow(1);
  const win2 = fakeWindow(2);
  const signOuts: string[] = [];
  const {invoke} = setup(baseNative({
    accountsSignOut: async (_dir, _harness, _provider, usedTicket) => {
      signOuts.push(usedTicket);
      return JSON.stringify({remainingSource: null});
    },
  }));

  const key = {harness: 'omp', provider: 'anthropic'};
  await invoke(win1, accountsRequests.accountsCredentials.channel, key);
  await assert.rejects(invoke(win2, accountsRequests.accountsSignOut.channel, key, ticket), /expired/);
  await invoke(win1, accountsRequests.accountsSignOut.channel, key, ticket);
  await assert.rejects(invoke(win1, accountsRequests.accountsSignOut.channel, key, ticket), /expired/);
  assert.deepEqual(signOuts, [ticket]);
});

test('bridge requires user activation for opening browser, copying URL, and signing out', async () => {
  let active = false;
  const invoke = mock.fn(async () => ({remainingSource: null}));
  const api = createOmguiBridge({invoke, sendSync: () => assert.fail('Unexpected sync IPC')}, () => active);
  const key = {harness: 'omp', provider: 'anthropic'};

  await assert.rejects(api.accountsLoginOpenUrl(sessionId), /user gesture/);
  await assert.rejects(api.accountsLoginCopyUrl(sessionId), /user gesture/);
  await assert.rejects(api.accountsSignOut(key, ticket), /user gesture/);
  assert.equal(invoke.mock.callCount(), 0);

  active = true;
  await api.accountsLoginOpenUrl(sessionId);
  await api.accountsLoginCopyUrl(sessionId);
  await api.accountsSignOut(key, ticket);
  assert.equal(invoke.mock.callCount(), 3);
});
