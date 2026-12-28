import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {Owners} from '../../../app/host/api';
import type {Request} from '../../../app/shared/request';
import {peersRequests} from '../shared/wiring';
import {registerPeers, tailscaleLoginUrl, type PeersNative} from './peers';

type Handler = (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>;

const idleSnapshot = JSON.stringify({
  now: 0,
  node: {running: false, startError: null, notice: null},
  tailscale: {
    mode: 'off', hostname: '', sshRouting: false, applying: false, notice: null, systemDetected: false, ready: false,
    builtin: {state: 'stopped', text: 'Stopped', tone: 'faint', hasAuthUrl: false},
    system: {text: 'off', tone: 'faint'}, systemOff: true,
  },
  peers: [], nearby: [], remoteSessions: [], sharedFolders: [], grants: [], resources: [], screen: {kind: 'panel'},
});

function ownerTokens(): Owners {
  const tokens = new Map<object, string>();
  let next = 0;
  return {
    get(owner) {
      if (!tokens.has(owner)) tokens.set(owner, (++next).toString(16).padStart(32, '0'));
      return tokens.get(owner)!;
    },
    release(owner) {
      const token = tokens.get(owner);
      tokens.delete(owner);
      return token;
    },
  };
}

function harness(native: Partial<PeersNative>) {
  const handlers = new Map<string, Handler>();
  const clipboard: string[] = [];
  const folders = ['C:\\shared', 'C:\\other'];
  const handle = (request: Request<unknown[]>, run: Handler) => {
    handlers.set(request.channel, run);
  };
  const release = registerPeers(handle as never, handle as never, native as PeersNative, 'C:\\data', ownerTokens(), {
    chooseFolder: async () => folders.shift() ?? null,
    openExternal: async () => {},
    writeClipboard: text => { clipboard.push(text); },
  });
  const window = {} as BrowserWindow;
  const callFrom = async (win: BrowserWindow, name: keyof typeof peersRequests, ...args: unknown[]) => {
    const handler = handlers.get(peersRequests[name].channel);
    assert.ok(handler, `missing handler for ${name}`);
    return handler(win, ...args);
  };
  const call = (name: keyof typeof peersRequests, ...args: unknown[]) => callFrom(window, name, ...args);
  return {handlers, clipboard, window, call, callFrom, release};
}

const screen = (id: string) => ({kind: 'remote', id, peer: 'peer', peerName: 'Home', session: 's', title: 'Chat',
  canDrive: true, canFork: true, notice: null});

test('parallel owners hold independent native screens and release once per owner', async () => {
  const screens = new Map<string, ReturnType<typeof screen>>();
  const released: string[] = [];
  const calls: {op: string; args: unknown[]}[] = [];
  let nextId = 0;
  const snap = (owner: string) => JSON.stringify({...JSON.parse(idleSnapshot), screen: screens.get(owner) ?? {kind: 'panel'}});
  const {window, call, callFrom, release} = harness({
    peersOpenRemoteSession: async (_dataDir, owner) => {
      calls.push({op: 'open', args: [_dataDir, owner]});
      const opened = screen(String(++nextId));
      screens.set(owner, opened);
      return snap(owner);
    },
    peersSnapshot: async (_dataDir, owner) => {
      calls.push({op: 'snapshot', args: [_dataDir, owner]});
      return snap(owner);
    },
    peersCloseScreen: async (_dataDir, owner, id) => {
      calls.push({op: 'close', args: [_dataDir, owner, id]});
      if (screens.get(owner)?.id !== id) throw new Error('This Peers screen is no longer open');
      screens.delete(owner);
      return snap(owner);
    },
    peersScanTailnet: async (_dataDir, owner) => {
      calls.push({op: 'scan', args: [_dataDir, owner]});
      return JSON.stringify({found: 0, snapshot: JSON.parse(snap(owner))});
    },
    peersForkRemoteSession: async (_dataDir, owner) => {
      calls.push({op: 'fork', args: [_dataDir, owner]});
      return JSON.stringify({sessionId: 'forked', snapshot: JSON.parse(snap(owner))});
    },
    peersTailscaleAuthUrl: async _dataDir => {
      calls.push({op: 'authUrl', args: [_dataDir]});
      return 'https://login.tailscale.com/a/abc';
    },
    peersRelease: async (_dataDir, owner) => {
      released.push(owner);
      screens.delete(owner);
    },
  });
  const other = {} as BrowserWindow;
  const firstOpen = await call('peersOpenRemoteSession', 'peer', 's') as {screen: unknown};
  const secondOpen = await callFrom(other, 'peersOpenRemoteSession', 'peer', 's') as {screen: unknown};
  assert.deepEqual(firstOpen.screen, screen('1'));
  assert.deepEqual(secondOpen.screen, screen('2'));
  assert.deepEqual((await call('peersSnapshot') as {screen: unknown}).screen, screen('1'));
  assert.deepEqual((await callFrom(other, 'peersSnapshot') as {screen: unknown}).screen, screen('2'));

  const firstToken = calls[0]!.args[1] as string;
  const secondToken = calls[1]!.args[1] as string;
  assert.match(firstToken, /^[0-9a-f]{32}$/);
  assert.match(secondToken, /^[0-9a-f]{32}$/);
  assert.notEqual(firstToken, secondToken);

  await assert.rejects(callFrom(other, 'peersCloseScreen', '1'), /no longer open/);
  await call('peersScanTailnet');
  await call('peersForkRemoteSession', 'peer', 's');
  await call('peersCopyTailscaleLogin');
  assert.equal(calls.find(row => row.op === 'scan')!.args[1], firstToken);
  assert.equal(calls.find(row => row.op === 'fork')!.args[1], firstToken);
  assert.deepEqual(calls.find(row => row.op === 'authUrl')!.args, ['C:\\data']);

  release(window);
  release(window);
  assert.deepEqual(released, [firstToken]);
  assert.deepEqual((await callFrom(other, 'peersSnapshot') as {screen: unknown}).screen, screen('2'));

  await call('peersSnapshot');
  const freshToken = calls.at(-1)!.args[1] as string;
  assert.match(freshToken, /^[0-9a-f]{32}$/);
  assert.notEqual(freshToken, firstToken);
  release(other);
  assert.deepEqual(released, [firstToken, secondToken]);
});

test('peer keys reach the host clipboard through the registered handler', async () => {
  const key = 'a'.repeat(64);
  const {clipboard, call} = harness({});
  await call('peersCopyKey', key);
  assert.deepEqual(clipboard, [key]);
});

test('a grant may only share the single, window-bound folder picker result', async () => {
  const key = 'a'.repeat(64);
  const tokenGrant = (resource: string) => ({
    peer: key, resource, permission: 'view', ttlHours: 1, reshare: false, futureSessions: false, sshConfirmed: false,
  });
  const issueGrant = mock.fn(async (_dataDir: string, _owner: string, _input: string, _folder: string | null) => idleSnapshot);
  const {call, callFrom, window} = harness({peersIssueGrant: issueGrant});

  await assert.rejects(call('peersIssueGrant', tokenGrant('folder')), /Choose a folder to share first/);
  await assert.rejects(call('peersIssueGrant', tokenGrant('pick-unknown')), /Choose a folder to share first/);
  assert.equal(issueGrant.mock.callCount(), 0);

  const picked = await call('peersChooseFolder') as {token: string; folder: string};
  assert.equal(picked.folder, 'C:\\shared');
  assert.match(picked.token, /^pick-[0-9a-f-]{36}$/);

  await call('peersIssueGrant', tokenGrant(picked.token));
  assert.equal(issueGrant.mock.callCount(), 1);
  assert.match(issueGrant.mock.calls[0]!.arguments[1] as string, /^[0-9a-f]{32}$/);
  assert.equal(issueGrant.mock.calls[0]!.arguments[3], 'C:\\shared');
  assert.deepEqual(JSON.parse(issueGrant.mock.calls[0]!.arguments[2] as string), tokenGrant('folder'));

  await assert.rejects(call('peersIssueGrant', tokenGrant(picked.token)), /Choose a folder to share first/);
  assert.equal(issueGrant.mock.callCount(), 1);

  const other = await call('peersChooseFolder') as {token: string; folder: string};
  const otherWindow = {} as BrowserWindow;
  await assert.rejects(callFrom(otherWindow, 'peersIssueGrant', tokenGrant(other.token)), /Choose a folder to share first/);
  assert.equal(issueGrant.mock.callCount(), 1);
  await assert.rejects(callFrom(window, 'peersIssueGrant', tokenGrant(other.token)), /Choose a folder to share first/);

  await call('peersIssueGrant', tokenGrant('{"Prompt":{}}'));
  assert.equal(issueGrant.mock.callCount(), 2);
  assert.equal(issueGrant.mock.calls[1]!.arguments[3], null);
});

test('a picker token expires without ever reaching the native layer', async () => {
  mock.timers.enable({apis: ['Date'], now: 1_000});
  try {
    const key = 'a'.repeat(64);
    const issueGrant = mock.fn(async () => idleSnapshot);
    const {call} = harness({peersIssueGrant: issueGrant});
    const picked = await call('peersChooseFolder') as {token: string};
    mock.timers.tick(10 * 60_000 + 1);
    await assert.rejects(call('peersIssueGrant', {
      peer: key, resource: picked.token, permission: 'view', ttlHours: 1, reshare: false, futureSessions: false, sshConfirmed: false,
    }), /Choose a folder to share first/);
    assert.equal(issueGrant.mock.callCount(), 0);
  } finally {
    mock.timers.reset();
  }
});

test('only an https Tailscale login link is opened or copied', () => {
  assert.equal(tailscaleLoginUrl('https://login.tailscale.com/a/abc'), 'https://login.tailscale.com/a/abc');
  for (const bad of [null, undefined, '', 'http://login.tailscale.com/a/abc', 'javascript:alert(1)', 'not a url']) {
    assert.throws(() => tailscaleLoginUrl(bad), /sign-in link/, String(bad));
  }
});
