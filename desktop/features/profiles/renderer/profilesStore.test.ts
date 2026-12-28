import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfilesSnapshot} from '../shared/api';
import {createProfilesStore, UnreadableProfile, type ProfileWorkspace} from './profilesStore';
import type {ProfileLayoutCommands} from './api';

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

function workspace(exportLayout: ProfileLayoutCommands['exportLayout'] = dirtyLayout, events: string[] = [], dirty = true) {
  return {current: {
    snapshot: {dirty},
    exportLayout,
    markSaved() { events.push('ack'); },
    applyLayout(profile) { events.push('apply ' + profile.slug); },
  }} satisfies ProfileWorkspace;
}

function readable(slug: string): ProfilesSnapshot {
  return {...snapshot(slug), active: {slug, name: slug, origin: 'local', bars: [], buttons: [], layout: dirtyLayout()}};
}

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
  await assert.rejects(store.activate('other', workspace()), /active profile to load/);
  await store.refresh();
  await store.activate('other', workspace((slug, dirtyOnly) => {
    assert.equal(slug, 'work');
    assert.equal(dirtyOnly, true);
    return dirtyLayout();
  }, calls));
  await store.activate('work', workspace(() => undefined));
  assert.deepEqual(calls, ['save work', 'ack', 'switch other', 'switch work']);
});

test('switching cannot discard layout changes after a normal write failure', async () => {
  const {store, calls} = switchFixture();
  await assert.rejects(store.activate('other', workspace(dirtyLayout, calls)), /Save failed/);
  assert.equal(store.getState().snapshot?.activeSlug, 'work');
  assert.deepEqual(calls, ['save']);
});

test('recovery only skips a failed save for the confirmed unreadable profile', async () => {
  const {store, calls, source} = switchFixture();
  source.activeError = 'Invalid TOML';
  await assert.rejects(store.activate('other', workspace(dirtyLayout, calls)), UnreadableProfile);
  assert.deepEqual(calls, ['save']);
  await assert.rejects(store.activate('other', workspace(), 'different'), /active profile changed/);
  await store.activate('other', workspace(dirtyLayout, calls), 'work');
  assert.deepEqual(calls, ['save', 'other']);
  assert.equal(store.getState().snapshot?.activeSlug, 'other');
});

test('repairing the file while the confirmation is open invalidates the discard choice', async () => {
  const {store, calls, source} = switchFixture();
  source.activeError = 'Invalid TOML';
  await assert.rejects(store.activate('other', workspace()), UnreadableProfile);
  source.activeError = null;
  await assert.rejects(store.activate('other', workspace(), 'work'), /active profile changed/);
  assert.deepEqual(calls, ['save']);
});

test('a clean layout can leave an unreadable profile without a save or a prompt', async () => {
  const {store, calls} = switchFixture();
  store.set({...snapshot('work'), activeError: 'Invalid TOML'});
  await store.activate('other', workspace(() => undefined));
  assert.deepEqual(calls, ['other']);
});

test('a refresh that activates the destination cannot confirm a previous discard', async () => {
  const {store, calls} = switchFixture();
  store.set(snapshot('other'));
  await assert.rejects(store.activate('other', workspace(), 'work'), /active profile changed/);
  assert.deepEqual(calls, []);
});

test('a manual save acknowledges the captured layout even when the command handle changes', async () => {
  const events: string[] = [];
  const pending = deferred<ProfilesSnapshot>();
  const work = workspace((slug, dirtyOnly) => {
    assert.equal(slug, 'work');
    assert.equal(dirtyOnly, false);
    return dirtyLayout();
  }, events);
  const store = createProfilesStore(async () => readable('work'), () => ({
    profilesSaveLayout: () => pending.promise,
    profilesSwitch: async () => assert.fail('manual save must not switch'),
  }));
  store.set(readable('work'));
  const save = store.saveLayout('work', work);
  work.current = {...work.current, markSaved: () => assert.fail('the replacement did not export the layout')};
  pending.resolve(readable('work'));
  assert.equal(await save, 'Layout saved.');
  assert.deepEqual(events, ['ack']);
});

test('a late save cannot acknowledge an edited or replaced layout or switch away from it', async () => {
  for (const change of ['edit', 'refresh', 'wrong reply']) {
    const events: string[] = [];
    const pending = deferred<ProfilesSnapshot>();
    const work = workspace(dirtyLayout, events);
    const store = createProfilesStore(async () => readable('work'), () => ({
      profilesSaveLayout: () => pending.promise,
      profilesSwitch: async () => assert.fail('a stale save must stop the switch'),
    }));
    store.set(readable('work'));
    const switching = store.activate('other', work);
    if (change === 'edit') work.current = {...work.current, snapshot: {dirty: true}};
    if (change === 'refresh') store.set(readable('newer'));
    pending.resolve(readable(change === 'wrong reply' ? 'wrong' : 'work'));
    await assert.rejects(switching, /changed while saving/);
    assert.deepEqual(events, []);
    assert.equal(store.getState().snapshot?.activeSlug, change === 'refresh' ? 'newer' : 'work');
  }
});

test('a successful save remains acknowledged if the switch fails, and retry applies the new layout once', async () => {
  const events: string[] = [];
  const work = workspace(() => events.includes('ack') ? undefined : dirtyLayout(), events);
  let attempt = 0;
  const store = createProfilesStore(async () => readable('work'), () => ({
    async profilesSaveLayout(slug) { events.push('save'); return readable(slug); },
    async profilesSwitch(slug) {
      if (++attempt === 1) throw new Error('Switch failed');
      return readable(slug);
    },
  }));
  store.set(readable('work'));
  await assert.rejects(store.activate('other', work), /Switch failed/);
  assert.deepEqual(events, ['save', 'ack']);
  assert.equal(store.getState().snapshot?.activeSlug, 'work');
  await store.activate('other', work);
  assert.deepEqual(events, ['save', 'ack', 'apply other']);
});

test('edits during a pending switch survive its reply', async () => {
  const events: string[] = [];
  const work = workspace(() => undefined, events, false);
  const started = deferred<boolean>();
  const reply = deferred<ProfilesSnapshot>();
  const store = createProfilesStore(async () => readable('work'), () => ({
    profilesSaveLayout: async () => assert.fail('clean layouts are skipped'),
    profilesSwitch() { started.resolve(true); return reply.promise; },
  }));
  store.set(readable('work'));
  const switching = store.activate('other', work);
  await started.promise;
  work.current = {...work.current, snapshot: {dirty: true}};
  reply.resolve(readable('other'));
  await assert.rejects(switching, /changed while switching/);
  assert.equal(store.getState().snapshot?.activeSlug, 'other');
  assert.deepEqual(events, []);
});

test('switch replies must match their destination and cannot overwrite a newer profile refresh', async () => {
  for (const [refresh, target] of [['work', 'other'], ['other', 'other'], ['newer', 'other'], ['work', 'wrong'], ['work', 'mismatch']] as const) {
    const events: string[] = [];
    const work = workspace(() => undefined, events, false);
    const started = deferred<boolean>();
    const reply = deferred<ProfilesSnapshot>();
    const refreshed = readable(refresh);
    const store = createProfilesStore(async () => refreshed, () => ({
      profilesSaveLayout: async () => assert.fail('clean layouts are skipped'),
      profilesSwitch(slug) { assert.equal(slug, 'other'); started.resolve(true); return reply.promise; },
    }));
    store.set(readable('work'));
    const switching = store.activate('other', work);
    await started.promise;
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
