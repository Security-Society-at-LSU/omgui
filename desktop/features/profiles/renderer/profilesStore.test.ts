import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfilesSnapshot} from '../shared/api';
import {createProfilesStore, type ProfileWorkspace} from './profilesStore';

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
  const promise = new Promise<T>(accept => { resolve = accept; });
  return {promise, resolve};
}

test('refresh publishes loading and the snapshot to subscribers', async () => {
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

function workspace(events: string[] = [], dirty = false) {
  return {current: {
    snapshot: {dirty},
    applyLayout(profile) { events.push('apply ' + profile.slug); },
  }} satisfies ProfileWorkspace;
}

function readable(slug: string, layoutRevision = 'a'.repeat(64)): ProfilesSnapshot {
  return {...snapshot(slug), active: {
    slug, name: slug, origin: 'local', bars: [], buttons: [], layout: dirtyLayout(),
    revisions: {layout: layoutRevision, controls: 'b'.repeat(64)},
  }};
}

test('switching applies the new profile and never saves the old one', async () => {
  const events: string[] = [];
  const work = workspace(events, true);
  let attempt = 0;
  const store = createProfilesStore(async () => readable('work'), () => ({
    async profilesSwitch(slug) {
      if (++attempt === 1) throw new Error('Switch failed');
      events.push('switch ' + slug);
      return readable(slug);
    },
  }));
  await assert.rejects(store.activate('other', work), /active profile to load/);
  store.set(readable('work'));
  await store.activate('work', work);
  await assert.rejects(store.activate('other', work), /Switch failed/);
  assert.equal(store.getState().snapshot?.activeSlug, 'work');
  await store.activate('other', work);
  assert.deepEqual(events, ['switch other', 'apply other']);
});

test('a rejected change reloads the profile so the next one starts from what is saved', async () => {
  let saved = readable('work', 'c'.repeat(64));
  const store = createProfilesStore(async () => saved);
  store.set(readable('work'));
  await assert.rejects(store.apply(async () => { throw new Error('The buttons changed'); }), /buttons changed/);
  assert.equal(store.getState().snapshot, saved);
  saved = readable('work', 'd'.repeat(64));
  assert.equal(await store.apply(async () => saved), saved);
  assert.equal(store.getState().snapshot, saved);
});

async function pendingSwitch(refreshed = readable('work')) {
  const events: string[] = [];
  const work = workspace(events);
  const started = deferred<boolean>();
  const reply = deferred<ProfilesSnapshot>();
  const store = createProfilesStore(async () => refreshed, () => ({
    profilesSwitch(slug) {
      assert.equal(slug, 'other');
      started.resolve(true);
      return reply.promise;
    },
  }));
  store.set(readable('work'));
  const switching = store.activate('other', work);
  await started.promise;
  return {store, work, reply, switching, events};
}

test('a tile moved during a switch never leaves the new profile with the old layout', async () => {
  const {store, work, reply, switching, events} = await pendingSwitch();
  work.current = {...work.current, snapshot: {dirty: true}};
  reply.resolve(readable('other'));
  await switching;
  assert.equal(store.getState().snapshot?.activeSlug, 'other');
  assert.deepEqual(events, ['apply other']);
});

test('switch replies must match their destination and cannot overwrite a newer profile refresh', async () => {
  for (const [refresh, target] of [['work', 'other'], ['other', 'other'], ['newer', 'other'], ['work', 'wrong'], ['work', 'mismatch']] as const) {
    const refreshed = readable(refresh);
    const {store, work, reply, switching, events} = await pendingSwitch(refreshed);
    await store.refresh();
    work.current = {...work.current, snapshot: {dirty: false}};
    reply.resolve(target === 'mismatch' ? {...readable(target), activeSlug: 'other'} : readable(target));
    if (refresh === 'newer' || target !== 'other') {
      await assert.rejects(switching, /active profile changed while switching/);
      assert.equal(store.getState().snapshot, refreshed);
      assert.deepEqual(events, []);
    } else {
      await switching;
      assert.equal(store.getState().snapshot?.activeSlug, 'other');
      assert.deepEqual(events, ['apply other']);
    }
  }
});
