import assert from 'node:assert/strict';
import { test } from 'node:test';
import {allowsDetachedGesture, isDetachedGestureAction} from '../../../app/composition/detachedGestures';
import {createDetachedGestureGrants, DETACHED_GESTURE_MS} from './detachedGesture';

function gestureFixture() {
  let at = 1_000;
  return {
    grants: createDetachedGestureGrants(allowsDetachedGesture, () => at),
    advance(ms: number) {
      at += ms;
    },
  };
}

test('a detached tile gesture needs native input and only authorizes that tile action once', () => {
  const {grants} = gestureFixture();
  grants.register(7, 'surfaces');

  assert.equal(grants.authorize(7, 'surfacesOpenFile'), false, 'no native input yet');
  assert.equal(grants.authorize(null, 'surfacesOpenFile'), false, 'no focused popup');

  grants.nativeInput(7);
  assert.equal(grants.authorize(7, 'peersCopyKey'), false);
  assert.equal(grants.authorize(8, 'surfacesOpenFile'), false);
  assert.equal(grants.authorize(7, 'surfacesOpenLink'), true);
  assert.equal(grants.authorize(7, 'surfacesOpenFile'), false);
});

test('detached tile gestures expire quickly and are discarded on blur or close', () => {
  const {grants, advance} = gestureFixture();
  grants.register(1, 'peers');
  grants.register(2, 'profiles');

  grants.nativeInput(1);
  advance(DETACHED_GESTURE_MS);
  assert.equal(grants.authorize(1, 'peersCopyKey'), false, 'expired');

  grants.nativeInput(2);
  advance(DETACHED_GESTURE_MS - 1);
  assert.equal(grants.authorize(2, 'profilesExport'), true);

  grants.nativeInput(1);
  grants.blur(1);
  assert.equal(grants.authorize(1, 'peersCopyKey'), false, 'blurred');

  grants.register(3, 'profiles');
  grants.nativeInput(3);
  grants.release(3);
  assert.equal(grants.authorize(3, 'profilesExport'), false, 'closed');
});

test('native input in one popup cannot authorize another popup', () => {
  const {grants} = gestureFixture();
  grants.register(1, 'surfaces');
  grants.register(2, 'peers');

  grants.nativeInput(2);
  assert.equal(grants.authorize(1, 'surfacesOpenFile'), false);
  assert.equal(grants.authorize(2, 'peersRenewGrant'), true);
});

test('each detached tile owns only its narrowed gesture actions', () => {
  const remote = ['remoteShellOpen', 'remoteShellSubmit', 'remoteShellKey', 'remoteShellAnswerHostKey'];
  const rust = ['processManagerRustTrust', 'processManagerRustRevoke'];
  for (const [tile, allowed, denied] of [
    ['tools', ['toolsSaveLimits', 'sandboxRunApply'], []],
    ['sandbox', ['sandboxSave', 'sandboxRunApply'], ['toolsPluginRun']],
    ['surfaces', ['surfacesOpenLink', 'surfacesOpenSessionFile'], ['sandboxRunApply', 'surfacesFrame']],
    ['chat', ['surfacesOpenSessionFile'], [
      'surfacesOpenUrl', 'surfacesOpenFile', 'surfacesOpenAvailable', 'surfacesConnect', 'surfacesClose', 'surfacesPreview',
      ...rust,
    ]],
    ['terminal', remote, [
      'toolsAddServer', 'surfacesOpenSessionFile', 'terminalStart', 'terminalSubmit', 'peersCopyKey', 'surfacesOpenFile',
    ]],
    ['screen.peers', [], ['peersRenewGrant']],
    ['peers', ['peersRenewGrant', 'peersAnswerRemoteDecision'], ['remoteShellOpen']],
    ['remote-shell', [], [...remote, 'peersCopyKey']],
    ['process-manager', rust, ['processManagerConfirmStop']],
    ['profiles', ['profilesDelete'], ['profilesSwitch']],
  ] as const) {
    for (const action of allowed) assert.equal(allowsDetachedGesture(tile, action), true, tile + ' allows ' + action);
    for (const action of denied) assert.equal(allowsDetachedGesture(tile, action), false, tile + ' denies ' + action);
  }
  for (const action of ['terminalStart', 'deleteSession', 'authorizeTileWindow', 'surfacesFrame', 'profilesCreate']) {
    assert.equal(isDetachedGestureAction(action), false);
  }
});

test('tiles that show profile buttons may borrow a gesture only to prepare a run', () => {
  for (const tile of ['profiles', 'chat']) {
    assert.equal(allowsDetachedGesture(tile, 'profilesPrepareButton'), true, tile);
    assert.equal(allowsDetachedGesture(tile, 'profilesRunButtonShell'), false, tile);
    assert.equal(allowsDetachedGesture(tile, 'profilesFinishButton'), false, tile);
  }
  for (const tile of ['composer', 'buttons', 'terminal']) {
    assert.equal(allowsDetachedGesture(tile, 'profilesPrepareButton'), false, tile);
  }
});

test('a numbered tile borrows only its own kind’s gestures after native input', () => {
  const {grants} = gestureFixture();
  grants.register(7, 'surfaces#2');
  grants.register(8, 'surfaces#02');
  grants.nativeInput(7);
  grants.nativeInput(8);
  assert.equal(grants.authorize(7, 'peersCopyKey'), false);
  assert.equal(grants.authorize(8, 'surfacesOpenLink'), false);
  assert.equal(grants.authorize(7, 'surfacesOpenLink'), true);
  assert.equal(grants.authorize(7, 'surfacesOpenLink'), false);
});
