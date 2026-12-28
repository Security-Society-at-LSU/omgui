import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {Owners} from '../../../app/host/api';
import type {Request} from '../../../app/shared/request';
import {remoteShellRequests} from '../shared/wiring';
import {registerRemoteShell, type RemoteShellNative} from './remoteShell';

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

function harness(operator?: object) {
  const released: string[] = [];
  const calls: {op: string; args: unknown[]}[] = [];
  let nextId = 0;
  const handlers = new Map<string, (owner: object, ...args: unknown[]) => Promise<unknown>>();
  function handle(request: Request<unknown[]>, run: (owner: object, ...args: unknown[]) => Promise<unknown>) {
    handlers.set(request.channel, run);
  }
  const native: RemoteShellNative = {
    remoteShellState: async (...args) => {
      calls.push({op: 'state', args});
      return JSON.stringify({hosts: ['work'], problems: [], hostKeys: [], shells: []});
    },
    remoteShellOpen: async (...args) => {
      calls.push({op: 'open', args});
      return String(++nextId);
    },
    remoteShellRead: async (...args) => {
      calls.push({op: 'read', args});
      return JSON.stringify({state: 'running', message: null, output: '', cursor: 0, truncated: false});
    },
    remoteShellWrite: async (...args) => { calls.push({op: 'write', args}); },
    remoteShellClose: async (...args) => { calls.push({op: 'close', args}); },
    remoteShellAnswerHostKey: async (...args) => { calls.push({op: 'answer', args}); },
    remoteShellRelease: async (_dataDir, owner) => { released.push(owner); },
  };
  const release = registerRemoteShell(handle as never, handle as never, native, 'data', ownerTokens(), owner => owner === operator);
  const call = (owner: object, name: keyof typeof remoteShellRequests, ...args: unknown[]) =>
    handlers.get(remoteShellRequests[name].channel)!(owner, ...args);
  return {released, calls, call, release};
}

test('parallel owners pass distinct tokens, operator flag, and release once per owner', async () => {
  const desktop = {}, web = {};
  const {released, calls, call, release} = harness(desktop);

  await call(desktop, 'remoteShellState');
  await call(web, 'remoteShellState');
  const firstToken = calls[0]!.args[1] as string;
  const secondToken = calls[1]!.args[1] as string;
  assert.match(firstToken, /^[0-9a-f]{32}$/);
  assert.match(secondToken, /^[0-9a-f]{32}$/);
  assert.notEqual(firstToken, secondToken);
  assert.equal(calls[0]!.args[2], true);
  assert.equal(calls[1]!.args[2], false);

  await call(desktop, 'remoteShellOpen', 'work');
  await call(web, 'remoteShellOpen', 'work');
  await call(desktop, 'remoteShellRead', '1', 0);
  await call(desktop, 'remoteShellSubmit', '1', 'ls');
  await call(desktop, 'remoteShellKey', '1', 'interrupt');
  await call(desktop, 'remoteShellClose', '1');
  await call(desktop, 'remoteShellAnswerHostKey', '7', true);

  assert.deepEqual(calls[2]!.args, ['data', firstToken, 'work']);
  assert.deepEqual(calls[3]!.args, ['data', secondToken, 'work']);
  assert.deepEqual(calls[4]!.args, ['data', firstToken, '1', 0]);
  assert.deepEqual(calls[5]!.args, ['data', firstToken, '1', 'ls\r']);
  assert.deepEqual(calls[6]!.args, ['data', firstToken, '1', '\x03']);
  assert.deepEqual(calls[7]!.args, ['data', firstToken, '1']);
  assert.deepEqual(calls[8]!.args, ['data', firstToken, '7', true]);

  release(desktop);
  release(desktop);
  assert.deepEqual(released, [firstToken]);

  await call(desktop, 'remoteShellState');
  const freshToken = calls[9]!.args[1] as string;
  assert.match(freshToken, /^[0-9a-f]{32}$/);
  assert.notEqual(freshToken, firstToken);

  release(web);
  assert.deepEqual(released, [firstToken, secondToken]);
});
