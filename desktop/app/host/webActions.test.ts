import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import {bridgeRequests, requests} from '../composition/ipc';
import {webActions} from './webActions';

function setup() {
  const answer = mock.fn(async (..._args: unknown[]) => {});
  const native = {answer} as unknown as Parameters<typeof webActions>[0];
  const actions = webActions(native, '/data', () => ({}) as BrowserWindow, {requests, bridgeRequests});
  return {actions, answer};
}

test('browser answers reach native as non-local so local-only cards stay on the desktop', async () => {
  const {actions, answer} = setup();
  const desktop = mock.fn(async () => {});
  actions.share(requests.answer, desktop as never);
  await actions.invoke({}, requests.answer.channel, ['session-1', '7', ['allow_once'], '']);
  assert.deepEqual(answer.mock.calls.map(call => call.arguments), [['/data', 'session-1', '7', ['allow_once'], '', false]]);
  assert.equal(desktop.mock.callCount(), 0);
});

test('browser input to Docker surfaces is refused while other surfaces still receive it', async () => {
  const {actions} = setup();
  const run = mock.fn(async () => {});
  actions.share(requests.surfacesInput, run as never);
  const input = {kind: 'mouseMove', x: 1, y: 2};
  await assert.rejects(actions.invoke({}, requests.surfacesInput.channel, ['s1', 'surface://docker/exec/abc', input]), /desktop computer/);
  assert.equal(run.mock.callCount(), 0);
  await actions.invoke({}, requests.surfacesInput.channel, ['s1', 'surface://browser/1', input]);
  assert.equal(run.mock.callCount(), 1);
});

test('a browser cannot close a container shell but can close other surfaces', async () => {
  const {actions} = setup();
  const run = mock.fn(async () => {});
  actions.share(requests.surfacesClose, run as never);
  await assert.rejects(actions.invoke({}, requests.surfacesClose.channel, ['s1', 'surface://docker/exec/abc']), /desktop computer/);
  assert.equal(run.mock.callCount(), 0);
  await actions.invoke({}, requests.surfacesClose.channel, ['s1', 'surface://docker/logs/abc']);
  assert.equal(run.mock.callCount(), 1);
});
