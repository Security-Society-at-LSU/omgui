import assert from 'node:assert/strict';
import {test} from 'node:test';
import {createPinStore} from './pins';

function deferred() {
  let resolve!: (pins: string[]) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<string[]>((accept, decline) => { resolve = accept; reject = decline; });
  return {promise, resolve, reject};
}

const api = {
  listSessionPins: async () => ['saved'],
  listProjectPins: async () => ['Garden'],
  setSessionPinned: async () => {},
  setProjectPinned: async () => {},
};

test('an initial read keeps saved pins alongside newer session edits and deletions', async () => {
  const sessions = deferred();
  const store = createPinStore({...api, listSessionPins: () => sessions.promise});
  const loading = store.loadPins();
  await store.changePin('session', 'new', true);
  await store.changePin('session', 'old', false);
  store.removeSessionPin('deleted');
  sessions.resolve(['saved', 'old', 'deleted']);
  await loading;
  assert.deepEqual(store.getSnapshot(), {pins: new Set(['saved', 'new']), projectPins: new Set(['Garden']), pinError: null});
});

test('a toggle during a failed initial load keeps pins unavailable and retryable', async () => {
  const projects = deferred();
  let attempts = 0;
  const store = createPinStore({...api, listProjectPins: () => ++attempts === 1 ? projects.promise : api.listProjectPins()});
  const loading = store.loadPins();
  await store.changePin('session', 'saved', true);
  projects.reject(new Error('offline'));
  await loading;
  assert.deepEqual(store.getSnapshot(), {pins: null, projectPins: null, pinError: 'Could not load pins.'});
  await store.loadPins();
  assert.deepEqual(store.getSnapshot(), {pins: new Set(['saved']), projectPins: new Set(['Garden']), pinError: null});
});

test('a delayed project read cannot undo pins, unpins or a newer write error', async () => {
  const projects = deferred();
  const store = createPinStore({...api, listProjectPins: () => projects.promise,
    setSessionPinned: async () => { throw new Error('offline'); }});
  const loading = store.loadPins();
  await store.changePin('project', 'Garden', false);
  await store.changePin('project', 'Orchard', true);
  assert.equal(await store.changePin('session', 'saved', false), 'Could not unpin the session.');
  projects.resolve(['Garden', 'Park']);
  await loading;
  assert.deepEqual(store.getSnapshot(), {
    pins: new Set(['saved']), projectPins: new Set(['Park', 'Orchard']), pinError: 'Could not unpin the session.',
  });
});

test('only the latest refresh can publish data or errors', async () => {
  const first = deferred();
  const second = deferred();
  const reads = [first, second];
  const store = createPinStore({...api, listSessionPins: () => reads.shift()?.promise ?? api.listSessionPins()});
  const staleSuccess = store.loadPins();
  const staleFailure = store.loadPins();
  await store.loadPins();
  first.resolve(['old']);
  second.reject(new Error('offline'));
  await Promise.all([staleSuccess, staleFailure]);
  assert.deepEqual(store.getSnapshot(), {pins: new Set(['saved']), projectPins: new Set(['Garden']), pinError: null});
});

test('a refresh failure retains existing pins and cannot replace a more recent mutation result', async () => {
  const projects = deferred();
  let read = 0;
  const store = createPinStore({...api, listProjectPins: () => ++read === 1 ? api.listProjectPins() : projects.promise});
  await store.loadPins();
  const loading = store.loadPins();
  await store.changePin('project', 'Orchard', true);
  projects.reject(new Error('offline'));
  await loading;
  assert.deepEqual(store.getSnapshot(), {
    pins: new Set(['saved']), projectPins: new Set(['Garden', 'Orchard']), pinError: null,
  });
  await store.loadPins();
  assert.equal(store.getSnapshot().pinError, 'Could not load pins.');
  assert.deepEqual(store.getSnapshot().projectPins, new Set(['Garden', 'Orchard']));
});
