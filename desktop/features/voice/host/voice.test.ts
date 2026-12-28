import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {Request} from '../../../app/shared/request';
import {type VoiceStatus, voiceRequests as requests} from '../shared/api';
import {browserActions, watchMainRenderer, type DesktopHandle} from '../../../app/host/api';
import {registerVoice} from './voice';
import type {VoiceNative} from './api';

function harness(native: VoiceNative) {
  const handlers = new Map<string, (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>>();
  const handle: DesktopHandle = <Args extends unknown[]>(request: Request<Args>, run: (window: BrowserWindow, ...args: Args) => Promise<unknown>) => {
    handlers.set(request.channel, (window, ...args) => run(window, ...request.parse(args)));
  };
  const {takeMicrophone, releaseWindow} = registerVoice(handle, native, '/tmp/omgui-data');
  const call = (method: string, window: BrowserWindow, ...args: unknown[]) => {
    const handler = handlers.get(`omgui:${method}`);
    assert.ok(handler);
    return handler(window, ...args);
  };
  return {call, takeMicrophone, releaseWindow};
}

function focusedWindow(): BrowserWindow {
  return Object.assign(new EventEmitter(), {isFocused: () => true, webContents: new EventEmitter()}) as unknown as BrowserWindow;
}

const session = 'orchard';
const token = '1'.repeat(32);
const ended: VoiceStatus = {
  phase: 'ended', started: true, voice: null, input: 0, output: 0, muted: false, mutePending: false,
  turns: [{role: 'assistant', turn: '1', text: 'Last words', isFinal: true}], error: null,
};

test('a status read failure ends voice and delivers completed speech only to the owning window', async () => {
  const {call} = harness({
    voiceAvailable: async () => true,
    voiceStart: async () => {},
    voiceStatus: async () => { throw new Error('Status unavailable'); },
    voiceMute: async () => {},
    voiceStop: async () => JSON.stringify(ended),
  });
  const owner = focusedWindow();
  const other = focusedWindow();
  await call('voiceStart', owner, session, token);
  assert.equal(await call('voiceStatus', other, session, token), null);
  assert.deepEqual(await call('voiceStatus', owner, session, token), {...ended, error: 'Status unavailable'});
  assert.equal(await call('voiceStop', owner, session, token), null);
});

test('only the connected voice owner can consume a single microphone grant', async () => {
  const owner = focusedWindow();
  const {call, takeMicrophone} = harness({
    voiceAvailable: async () => true,
    voiceStart: async () => {},
    voiceStatus: async () => JSON.stringify({...ended, phase: 'listening', sdpAnswer: 'answer'}),
    voiceMute: async () => {},
    voiceStop: async () => JSON.stringify(ended),
  });
  assert.throws(() => call('voiceStart', owner, session, token, ''), /Invalid live voice offer/);
  await call('voiceStart', owner, session, token, 'v=0\r\n');
  assert.equal(takeMicrophone(owner.webContents), false);
  await call('voiceStatus', owner, session, token);
  assert.equal(takeMicrophone(focusedWindow().webContents), false);
  assert.equal(takeMicrophone(owner.webContents), true);
  await call('voiceStatus', owner, session, token);
  assert.equal(takeMicrophone(owner.webContents), false);
  await call('voiceStop', owner, session, token);
  await call('voiceStart', owner, session, token);
  await call('voiceStatus', owner, session, token);
  assert.equal(takeMicrophone(owner.webContents), false);
});

test('browser voice uses the caller identity for every operation and releases a pending capture once', async () => {
  const unexpected = () => assert.fail('Unexpected workspace effect');
  const actions = browserActions(() => ({} as BrowserWindow), unexpected, unexpected);
  const first = {}, second = {};
  const a = '1'.repeat(32), b = '2'.repeat(32);
  const status = {phase: 'listening', started: true, input: 0, output: 0, voice: null, muted: false,
    mutePending: false, turns: [], error: null};
  let ready!: () => void;
  const pending = new Promise<void>(resolve => { ready = resolve; });
  const stopped: string[] = [], muted: string[] = [];
  const {release} = registerVoice(actions.share, {
    voiceAvailable: async () => true,
    async voiceStart(_data, _id, token) { if (token === a) await pending; },
    async voiceStatus() { return JSON.stringify(status); },
    async voiceMute(_data, _id, token) { muted.push(token); },
    async voiceStop(_data, _id, token) { stopped.push(token); return null; },
  }, '/data');
  const start = (client: object, token: string) => actions.invoke(client, requests.voiceStart.channel, ['s1', token, 'v=0\r\n']);
  await assert.rejects(actions.invoke(first, requests.voiceStart.channel, ['s1', a]), /WebRTC/);
  const starting = start(first, a);
  await start(second, b);
  await assert.rejects(start(second, a), /already in use/);
  await assert.rejects(actions.invoke(first, requests.voiceStatus.channel, ['s1', b]), /ended/);
  await assert.rejects(actions.invoke(first, requests.voiceMute.channel, ['s1', b, true]), /ended/);
  await assert.rejects(actions.invoke(first, requests.voiceStop.channel, ['s1', b]), /ended/);
  await assert.rejects(actions.invoke(second, requests.voiceMute.channel, ['other', b, true]), /ended/);
  const muting = actions.invoke(first, requests.voiceMute.channel, ['s1', a, true]);
  release(first);
  release(first);
  ready();
  await starting;
  await assert.rejects(muting, /ended/);
  await assert.rejects(actions.invoke(first, requests.voiceStatus.channel, ['s1', a]), /ended/);
  assert.deepEqual(await actions.invoke(second, requests.voiceStatus.channel, ['s1', b]), status);
  await actions.invoke(second, requests.voiceMute.channel, ['s1', b, true]);
  assert.equal(await actions.invoke(second, requests.voiceStop.channel, ['s1', b]), null);
  release(second);
  assert.deepEqual(stopped, [a, b]);
  assert.deepEqual(muted, [b]);
});

test('a navigation during microphone admission stops once, only when the main document changes', async () => {
  const stops: string[] = [];
  let admit!: () => void;
  const promise = new Promise<void>(resolve => { admit = resolve; });
  let finish!: () => void;
  const stopped = new Promise<void>(resolve => { finish = resolve; });
  const {call, releaseWindow} = harness({
    voiceAvailable: async () => true,
    voiceStart: async () => promise,
    voiceStatus: async () => JSON.stringify(ended),
    voiceMute: async () => {},
    voiceStop: async (_, id) => { stops.push(id); finish(); return JSON.stringify(ended); },
  });
  const owner = focusedWindow();
  const contents = owner.webContents as EventEmitter;
  const events: string[] = [];
  watchMainRenderer(owner, {
    voice: releaseWindow, profiles() {}, accounts() {},
    terminal() { events.push('terminal'); }, notes() { events.push('notes'); },
  });
  const starting = call('voiceStart', owner, session, token);
  contents.emit('did-start-navigation', {isMainFrame: false, isSameDocument: false});
  contents.emit('did-start-navigation', {isMainFrame: true, isSameDocument: true});
  assert.deepEqual(events, []);
  contents.emit('did-start-navigation', {isMainFrame: true, isSameDocument: false});
  assert.deepEqual(events, ['notes', 'terminal']);
  await assert.rejects(call('voiceMute', owner, session, token, true), /has ended/);
  contents.emit('render-process-gone');
  contents.emit('render-process-gone');
  contents.emit('destroyed');
  assert.deepEqual(stops, []);
  admit();
  await starting;
  await stopped;
  assert.deepEqual(stops, [session]);
  assert.equal(events.filter(x => x === 'terminal').length, 4);
  assert.equal(events.filter(x => x === 'notes').length, 3);
});
