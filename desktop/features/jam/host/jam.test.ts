import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import {browserActions} from '../../../app/host/api';
import {requests} from '../../../app/composition/ipc';
import {registerExtension} from '../../extensions/host/api';
import {extensionRegistry} from '../../extensions/shared/api';
import {jamExtension} from './wiring';
import type {JamNative} from './jam';

test('a registered browser action rechecks bundled extension enablement on each invocation', async () => {
  const unexpected = () => assert.fail('Unexpected workspace effect');
  const actions = browserActions(() => ({} as BrowserWindow), unexpected, unexpected);
  const snapshot = mock.fn(async () => 'null');
  registerExtension(jamExtension, actions.share, {jamSnapshot: snapshot} as unknown as JamNative, '/data');
  const enabled = extensionRegistry.isEnabled('jam');
  const invoke = () => actions.invoke({}, requests.jamSnapshot.channel, ['session-1', null, null, 0]);
  try {
    extensionRegistry.setEnabled('jam', true);
    await invoke();
    extensionRegistry.setEnabled('jam', false);
    await assert.rejects(invoke(), /Extension disabled/);
    assert.equal(snapshot.mock.callCount(), 1);
  } finally {
    extensionRegistry.setEnabled('jam', enabled);
  }
});
