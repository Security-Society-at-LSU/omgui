import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfilesSnapshot} from '../shared/api';
import {createProfilesStore, UnreadableProfile} from './profilesStore';

function snapshot(slug: string): ProfilesSnapshot {
  return {
    activeSlug: slug,
    profiles: [{slug, name: slug, isActive: true}],
    active: null,
    activeError: null,
    notices: [],
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((accept, decline) => { resolve = accept; reject = decline; });
  return {promise, resolve, reject};
}

test('refresh publishes loading, the snapshot, and a read error', async () => {
  const pending = deferred<ProfilesSnapshot>();
  const store = createProfilesStore(() => pending.promise);
  let notifications = 0;
  const unsubscribe = store.subscribe(() => { notifications++; });

  assert.equal(store.getState().loading, false);
  const refresh = store.refresh();
  assert.equal(store.getState().loading, true);
  pending.resolve(snapshot('work'));
  await refresh;
  assert.equal(store.getState().loading, false);
  assert.deepEqual(store.getState().snapshot, snapshot('work'));
  assert.ok(notifications >= 2);

  store.set(snapshot('other'));
  assert.equal(store.getState().snapshot?.activeSlug, 'other');
  unsubscribe();
});

test('a profile edit beats a refresh that started before it', async () => {
  const pending = deferred<ProfilesSnapshot>();
  const store = createProfilesStore(() => pending.promise);
  const refresh = store.refresh();
  store.set(snapshot('newer'));
  pending.resolve(snapshot('older'));
  await refresh;
  assert.equal(store.getState().snapshot?.activeSlug, 'newer');
  assert.equal(store.getState().error, undefined);
  assert.equal(store.getState().loading, false);
});

test('a failed refresh surfaces the message and later reads recover', async () => {
  let fail = true;
  const store = createProfilesStore(async () => {
    if (fail) throw new Error('No profiles');
    return snapshot('work');
  });
  await store.refresh();
  assert.equal(store.getState().error, 'No profiles');
  assert.equal(store.getState().loading, false);

  fail = false;
  await store.refresh();
  assert.equal(store.getState().error, undefined);
  assert.equal(store.getState().snapshot?.activeSlug, 'work');
});

test('a template owns the profile through creation and switch, even after its view leaves', async () => {
  const switching = deferred<ProfilesSnapshot>();
  const store = createProfilesStore(async () => snapshot('original'));
  const leave = store.subscribe(() => {});
  const create = store.edit(async () => {
    store.set(snapshot('original'));
    await store.refresh();
    store.set(await switching.promise);
  });
  leave();
  await store.refresh();
  assert.equal(store.getState().busy, true);
  const saveButton = () => store.edit(async () => store.set(snapshot('wrong')), 'original');
  await assert.rejects(saveButton(), /in progress/);
  switching.resolve(snapshot('created'));
  await create;
  await assert.rejects(saveButton(), /active profile changed/);
  assert.equal(store.getState().snapshot?.activeSlug, 'created');
});

test('a failed edit releases the profile immediately for another action', async () => {
  const store = createProfilesStore(async () => snapshot('original'));
  await assert.rejects(store.edit(async () => { throw new Error('Save failed'); }), /Save failed/);
  await store.edit(async () => store.set(snapshot('retry')));
  assert.equal(store.getState().snapshot?.activeSlug, 'retry');
  assert.equal(store.getState().busy, false);
});

const dirtyLayout = () => ({main: {tabs: ['profiles'], active: 0}, hidden: [], windows: []});

function switchFixture() {
  const calls: string[] = [];
  const source = snapshot('work');
  const store = createProfilesStore(async () => ({...source}), () => ({
    async profilesSaveLayout() {
      calls.push('save');
      throw new Error('Save failed');
    },
    async profilesSwitch(slug) {
      calls.push(slug);
      return snapshot(slug);
    },
  }));
  store.set({...source});
  return {store, calls, source};
}

test('a pending layout is saved for its source before switching and a clean return never writes', async () => {
  const calls: string[] = [];
  const store = createProfilesStore(async () => snapshot('work'), () => ({
    async profilesSaveLayout(slug, layout) {
      assert.deepEqual(layout, dirtyLayout());
      calls.push('save ' + slug);
      return snapshot(slug);
    },
    async profilesSwitch(slug) {
      calls.push('switch ' + slug);
      return snapshot(slug);
    },
  }));
  await assert.rejects(store.activate('other', dirtyLayout), /active profile to load/);
  await store.refresh();
  await store.activate('other', slug => {
    assert.equal(slug, 'work');
    return dirtyLayout();
  });
  await store.activate('work', () => undefined);
  assert.deepEqual(calls, ['save work', 'switch other', 'switch work']);
});

test('switching cannot discard layout changes after a normal write failure', async () => {
  const {store, calls} = switchFixture();
  await assert.rejects(store.activate('other', dirtyLayout), /Save failed/);
  assert.equal(store.getState().snapshot?.activeSlug, 'work');
  assert.deepEqual(calls, ['save']);
});

test('recovery only skips a failed save for the confirmed unreadable profile', async () => {
  const {store, calls, source} = switchFixture();
  source.activeError = 'Invalid TOML';
  await assert.rejects(store.activate('other', dirtyLayout), UnreadableProfile);
  assert.deepEqual(calls, ['save']);
  await assert.rejects(store.activate('other', dirtyLayout, 'different'), /active profile changed/);
  await store.activate('other', dirtyLayout, 'work');
  assert.deepEqual(calls, ['save', 'other']);
  assert.equal(store.getState().snapshot?.activeSlug, 'other');
});

test('repairing the file while the confirmation is open invalidates the discard choice', async () => {
  const {store, calls, source} = switchFixture();
  source.activeError = 'Invalid TOML';
  await assert.rejects(store.activate('other', dirtyLayout), UnreadableProfile);
  source.activeError = null;
  await assert.rejects(store.activate('other', dirtyLayout, 'work'), /active profile changed/);
  assert.deepEqual(calls, ['save']);
});

test('a clean layout can leave an unreadable profile without a save or a prompt', async () => {
  const {store, calls} = switchFixture();
  store.set({...snapshot('work'), activeError: 'Invalid TOML'});
  await store.activate('other', () => undefined);
  assert.deepEqual(calls, ['other']);
});

test('a refresh that activates the destination cannot confirm a previous discard', async () => {
  const {store, calls} = switchFixture();
  store.set(snapshot('other'));
  await assert.rejects(store.activate('other', dirtyLayout, 'work'), /active profile changed/);
  assert.deepEqual(calls, []);
});
