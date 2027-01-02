import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfileSaveInput, ProfilesSnapshot} from '../shared/api';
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

function workspace(exportLayout: ProfileLayoutCommands['exportLayout'] = dirtyLayout, events: string[] = [], dirty = true) {
  return {current: {
    snapshot: {dirty},
    exportLayout,
    markSaved() { events.push('ack'); },
    applyLayout(profile) { events.push('apply ' + profile.slug); },
  }} satisfies ProfileWorkspace;
}

function readable(slug: string, layoutRevision = 'a'.repeat(64)): ProfilesSnapshot {
  return {...snapshot(slug), active: {
    slug, name: slug, origin: 'local', bars: [], buttons: [], layout: dirtyLayout(),
    revisions: {layout: layoutRevision, controls: 'b'.repeat(64)},
  }};
}

function switchFixture(save: (input: ProfileSaveInput) => Promise<ProfilesSnapshot> = async () => { throw new Error('Save failed'); }) {
  const calls: string[] = [];
  const source = readable('work');
  const store = createProfilesStore(async () => ({...source}), () => ({
    async profilesSave(input) {
      calls.push('save');
      return save(input);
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
  const store = createProfilesStore(async () => readable('work'), () => ({
    async profilesSave(input) {
      assert.deepEqual(input.layout?.value, dirtyLayout());
      assert.equal(input.layout?.revision, 'a'.repeat(64));
      calls.push('save ' + input.slug);
      return readable(input.slug);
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
  Object.assign(source, {active: null, activeError: 'Invalid TOML'});
  await assert.rejects(store.activate('other', workspace(dirtyLayout, calls)), UnreadableProfile);
  assert.deepEqual(calls, ['save']);
  await assert.rejects(store.activate('other', workspace(), 'different'), /active profile changed/);
  await store.activate('other', workspace(dirtyLayout, calls), 'work');
  assert.deepEqual(calls, ['save', 'other']);
  assert.equal(store.getState().snapshot?.activeSlug, 'other');
});

test('repairing the file while the confirmation is open invalidates the discard choice', async () => {
  const {store, calls, source} = switchFixture();
  Object.assign(source, {active: null, activeError: 'Invalid TOML'});
  await assert.rejects(store.activate('other', workspace()), UnreadableProfile);
  Object.assign(source, {active: readable('work').active, activeError: null});
  await assert.rejects(store.activate('other', workspace(), 'work'), /active profile changed/);
  assert.deepEqual(calls, ['save']);
});

test('a layout conflict refreshes the profile and the retry sends the new revision', async () => {
  const events: string[] = [];
  const work = workspace(dirtyLayout, events);
  const revisions: string[] = [];
  let current = 'a'.repeat(64);
  let conflict = true;
  const store = createProfilesStore(async () => readable('work', current), () => ({
    async profilesSave(input) {
      revisions.push(input.layout!.revision);
      if (conflict) {
        current = 'c'.repeat(64);
        conflict = false;
        throw new Error('The saved layout changed since it was loaded. Review it, then save again.');
      }
      return readable('work', input.layout!.revision);
    },
    profilesSwitch: async () => assert.fail('a layout save must not switch'),
  }));
  await store.refresh();
  await assert.rejects(store.saveLayout('work', work), /saved layout changed/);
  assert.equal(store.getState().snapshot?.active?.revisions.layout, 'c'.repeat(64));
  assert.deepEqual(events, []);
  assert.equal(await store.saveLayout('work', work), 'Layout saved.');
  assert.deepEqual(revisions, ['a'.repeat(64), 'c'.repeat(64)]);
  assert.deepEqual(events, ['ack']);
});

test('a profile repaired since it was loaded saves its layout on the first switch', async () => {
  const {store, calls, source} = switchFixture(async input => readable(input.slug));
  store.set({...source, active: null, activeError: 'Invalid TOML'});
  await store.activate('other', workspace(dirtyLayout, calls));
  assert.deepEqual(calls, ['save', 'ack', 'other']);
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

test('the layout stays dirty after a failed save until a retry succeeds', async () => {
  const events: string[] = [];
  const exported: string[] = [];
  const work = workspace(() => {
    exported.push('layout');
    return dirtyLayout();
  }, events);
  let fail = true;
  const store = createProfilesStore(async () => readable('work'), () => ({
    async profilesSave() {
      if (fail) throw new Error('Save failed');
      return readable('work');
    },
    profilesSwitch: async () => assert.fail('a layout save must not switch'),
  }));
  store.set(readable('work'));
  await assert.rejects(store.saveLayout('work', work), /Save failed/);
  assert.equal(work.current?.snapshot?.dirty, true);
  assert.deepEqual(events, []);
  assert.deepEqual(exported, ['layout']);
  fail = false;
  assert.equal(await store.saveLayout('work', work), 'Layout saved.');
  assert.deepEqual(exported, ['layout', 'layout']);
  assert.deepEqual(events, ['ack']);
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

function pendingSave(kind: 'manual' | 'switch') {
  const events: string[] = [];
  const pending = deferred<ProfilesSnapshot>();
  const work = workspace((slug, dirtyOnly) => {
    assert.equal(slug, 'work');
    assert.equal(dirtyOnly, kind === 'switch');
    return dirtyLayout();
  }, events);
  const store = createProfilesStore(async () => readable('work'), () => ({
    profilesSave: () => pending.promise,
    profilesSwitch: async () => assert.fail('the pending save must not switch'),
  }));
  store.set(readable('work'));
  return {store, work, pending, events};
}

test('a manual save acknowledges the captured layout even when the command handle changes', async () => {
  const {store, work, pending, events} = pendingSave('manual');
  const save = store.saveLayout('work', work);
  work.current = {...work.current, markSaved: () => assert.fail('the replacement did not export the layout')};
  pending.resolve(readable('work'));
  assert.equal(await save, 'Layout saved.');
  assert.deepEqual(events, ['ack']);
});

test('a late save cannot acknowledge an edited or replaced layout or switch away from it', async () => {
  for (const change of ['edit', 'refresh', 'wrong reply']) {
    const {store, work, pending, events} = pendingSave('switch');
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
    async profilesSave(input) { events.push('save'); return readable(input.slug); },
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

async function pendingSwitch(refreshed = readable('work')) {
  const events: string[] = [];
  const work = workspace(() => undefined, events, false);
  const started = deferred<boolean>();
  const reply = deferred<ProfilesSnapshot>();
  const store = createProfilesStore(async () => refreshed, () => ({
    profilesSave: async () => assert.fail('clean layouts are skipped'),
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

test('edits during a pending switch survive its reply', async () => {
  const {store, work, reply, switching, events} = await pendingSwitch();
  work.current = {...work.current, snapshot: {dirty: true}};
  reply.resolve(readable('other'));
  await assert.rejects(switching, /changed while switching/);
  assert.equal(store.getState().snapshot?.activeSlug, 'other');
  assert.deepEqual(events, []);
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
