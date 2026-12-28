import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import {bridgeRequests, requests} from '../composition/ipc';
import {webActions} from './webActions';

function setup() {
  const answer = mock.fn(async (..._args: unknown[]) => {});
  const effects: string[] = [];
  const actions = webActions({answer}, '/data', () => ({}) as BrowserWindow, {requests, bridgeRequests}, {
    notify(change) { effects.push(change); },
    placement: () => ({
      prepareProfileSwitch() { effects.push('prepare'); },
      completeProfileSwitch(slug) { effects.push('switch:' + String(slug)); return true; },
      syncProfileSlug(slug) { effects.push('snapshot:' + String(slug)); return true; },
      deleteProfile(slug) { effects.push('delete:' + String(slug)); return true; },
    }),
  });
  return {actions, answer, effects};
}

test('browser answers reach native as non-local so local-only cards stay on the desktop', async () => {
  const {actions, answer} = setup();
  const desktop = mock.fn(async () => {});
  actions.registerAnswer((request, _run, policy) => actions.share(request, desktop as never, policy));
  await actions.invoke({}, requests.answer.channel, ['session-1', '7', ['allow_once'], '']);
  assert.deepEqual(answer.mock.calls.map(call => call.arguments), [['/data', 'session-1', '7', ['allow_once'], '', false]]);
  assert.equal(desktop.mock.callCount(), 0);
});

test('unknown and desktop-only operations are denied and browser registrations cannot be overwritten', async () => {
  const {actions} = setup();
  const run = mock.fn(async () => {});
  actions.share(requests.modelsRefresh, run);
  for (const channel of ['omgui:unknown', requests.modelsRefresh.channel]) {
    await assert.rejects(actions.invoke({}, channel, []), /requires the desktop app/);
  }
  actions.share(requests.listSessions, run, {web: true});
  assert.throws(() => actions.share(requests.listSessions, run, {web: true}), /Duplicate browser/);
  await assert.rejects(actions.invoke({}, requests.listSessions.channel, ['extra']), /expects 0 arguments/);
  assert.equal(run.mock.callCount(), 0);
  await actions.invoke({}, requests.listSessions.channel, []);
  assert.equal(run.mock.callCount(), 1);
});

test('desktop and browser mutations publish effects once after success and never on rejection', async () => {
  const {actions, effects} = setup();
  const desktop = {} as BrowserWindow;
  const execute = actions.share(requests.setSessionPinned, async (_window, id, pinned) => {
    if (!pinned) throw new Error('write failed');
    effects.push(id);
  }, {web: true, effect: 'workspace'});
  await execute(desktop, 'one', true);
  await actions.invoke({}, requests.setSessionPinned.channel, ['two', true]);
  await assert.rejects(execute(desktop, 'one', false), /write failed/);
  await assert.rejects(actions.invoke({}, requests.setSessionPinned.channel, ['two', false]), /write failed/);
  assert.deepEqual(effects, ['one', 'workspace', 'two', 'workspace']);
  actions.share(requests.preferencesEditSetting, async (_window, _change) => null, {
    web: true, effect: change => change.kind === 'defaultHarness' ? 'harnesses' : undefined,
  });
  await actions.invoke({}, requests.preferencesEditSetting.channel, [{kind: 'colorScheme', value: 'dark'}]);
  await actions.invoke({}, requests.preferencesEditSetting.channel, [{kind: 'defaultHarness', value: 'codex'}]);
  assert.deepEqual(effects, ['one', 'workspace', 'two', 'workspace', 'harnesses']);
});

test('profile placement follows successful results and a rejected switch only prepares', async () => {
  const {actions, effects} = setup();
  const desktop = {} as BrowserWindow;
  const change = actions.share(requests.profilesSwitch, async (_window, slug) => {
    if (slug === 'missing') throw new Error('missing profile');
    return {activeSlug: 'current'};
  }, {effect: 'switchProfile'});
  await assert.rejects(actions.invoke({}, requests.profilesSwitch.channel, ['home']), /requires the desktop app/);
  await assert.rejects(change(desktop, 'missing'), /missing profile/);
  assert.deepEqual(effects, ['prepare']);
  await change(desktop, 'home');
  actions.share(requests.profilesSnapshot, async () => ({activeSlug: 'saved'}), {web: true, effect: 'snapshotProfile'});
  await actions.invoke({}, requests.profilesSnapshot.channel, []);
  const remove = actions.share(requests.profilesDelete, async (_window, slug) => ({activeSlug: slug}), {effect: 'deleteProfile'});
  await remove(desktop, 'old');
  assert.deepEqual(effects, ['prepare', 'prepare', 'workspace', 'switch:current', 'snapshot:saved', 'delete:old']);
});

test('alternate browser handlers cannot be combined with desktop effects', async () => {
  const {actions, effects} = setup();
  const run = mock.fn(async () => {});
  const invalid = {web: run, effect: 'workspace'};
  assert.throws(() => actions.share(requests.listSessions, run, invalid as never), /cannot bypass/);
  await assert.rejects(actions.invoke({}, requests.listSessions.channel, []), /requires the desktop app/);
  assert.equal(run.mock.callCount(), 0);
  assert.deepEqual(effects, []);
});
