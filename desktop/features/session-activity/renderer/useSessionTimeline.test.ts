import assert from 'node:assert/strict';
import {test} from 'node:test';
import {setImmediate} from 'node:timers/promises';
import {parseTimelineUpdate} from '../shared/sessionTimeline';
import type {ActivityRow, TimelineUpdate} from '../shared/api';
import type {StateChange} from '../../../ui/sessionFeed';
import type {Load, Subscribe} from './sessionReaders';
import {applyTimelineUpdate, createTimelineSessions, readTimeline, type TimelineView} from './useSessionTimeline';

const turn: ActivityRow = {id: '2', kind: 'turn', ancestors: [], label: 'Turn'};
const call: ActivityRow = {id: '9', kind: 'call', turn: '2', ancestors: ['2'], label: 'Read', status: 'running'};
const job: ActivityRow = {id: '10', kind: 'job', turn: '2', parent: '9', ancestors: ['9', '2'], label: 'Worker'};
const compaction: ActivityRow = {id: '12', kind: 'compaction', chat: '12', ancestors: [], label: 'Compaction', covers: ['2']};
const update: TimelineUpdate = {revision: '20', rows: [], removed: [], reset: false, harness: 'omp', live: true};

function timelineWatcher(subscribe: Subscribe, load: Load<TimelineUpdate>) {
  const sessions = createTimelineSessions(subscribe);
  return (id: string, listener: (view: TimelineView) => void) => {
    const close = sessions.watch(id, id, load, {
      scope: 'selected',
      receive: ({snapshot, error}) => listener(snapshot ?? {error}),
    });
    return {close, refresh: () => sessions.refresh(id)};
  };
}

test('the timeline client forwards the selected session and its last applied revision', async t => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const sessionTimeline = t.mock.fn(async (_id: string, _revision: string | null) => update);
  Object.defineProperty(globalThis, 'window', {configurable: true, value: {omgui: {sessionTimeline}}});
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else Reflect.deleteProperty(globalThis, 'window');
  });
  const tile = timelineWatcher(() => () => {}, readTimeline)('selected', () => {});
  t.after(tile.close);
  await setImmediate();
  tile.refresh();
  await setImmediate();
  assert.deepEqual(sessionTimeline.mock.calls.map(call => call.arguments), [['selected', null], ['selected', update.revision]]);
});

function watchReadTimes() {
  let notify!: (change: StateChange) => void;
  const reads: number[] = [];
  const watch = timelineWatcher(listener => {
    notify = listener;
    return () => {};
  }, async () => {
    reads.push(Date.now());
    return update;
  });
  const open = () => watch('a', () => {});
  const change = () => notify({changed: ['a'], removed: [], resync: false});
  return {reads, open, change};
}

test('timeline changes share the remaining read interval and idle changes read immediately', async t => {
  t.mock.timers.enable({apis: ['setTimeout', 'Date'], now: 0});
  t.mock.method(performance, 'now', Date.now);
  const {reads, open, change} = watchReadTimes();
  const tile = open();
  assert.deepEqual(reads, [0]);
  await setImmediate();
  t.mock.timers.tick(79);
  change();
  change();
  assert.deepEqual(reads, [0]);
  t.mock.timers.tick(1);
  assert.deepEqual(reads, [0, 80]);
  await setImmediate();
  t.mock.timers.tick(80);
  change();
  assert.deepEqual(reads, [0, 80, 160]);
  tile.close();
});

test('timeline reads serialize changes during slow requests and discard cancelled work', async t => {
  t.mock.timers.enable({apis: ['setTimeout', 'Date'], now: 100});
  t.mock.method(performance, 'now', Date.now);
  const {reads, open, change} = watchReadTimes();
  const tile = open();
  t.mock.timers.tick(100);
  change();
  tile.refresh();
  assert.deepEqual(reads, [100]);
  await setImmediate();
  assert.deepEqual(reads, [100, 200]);
  change();
  tile.close();
  t.mock.timers.tick(100);
  assert.deepEqual(reads, [100, 200]);
  const reopened = open();
  change();
  reopened.close();
  await setImmediate();
  t.mock.timers.tick(100);
  assert.deepEqual(reads, [100, 200, 300]);
  const active = open();
  active.refresh();
  change();
  await setImmediate();
  t.mock.timers.tick(79);
  assert.deepEqual(reads, [100, 200, 300, 400]);
  t.mock.timers.tick(1);
  assert.deepEqual(reads, [100, 200, 300, 400, 480]);
  active.close();
});

test('projection patches update one canonical row and do not duplicate replayed entries', () => {
  const original = [turn, call, job];
  const failed = {...call, status: 'error'};
  const patch = {...update, rows: [compaction, failed]};
  const changed = applyTimelineUpdate(original, patch);
  assert.deepEqual(changed, [turn, failed, job, compaction]);
  assert.deepEqual(patch.rows, [compaction, failed], 'applying a patch must not mutate the IPC data');
  assert.deepEqual(applyTimelineUpdate(changed, patch), changed);
  assert.equal(applyTimelineUpdate(changed, update), changed, 'text-only revisions do not republish the rows');
});

test('subtree removals and replacement snapshots discard stale rows', () => {
  assert.deepEqual(applyTimelineUpdate([turn, call, job, compaction], {...update, removed: ['9']}), [turn, compaction]);
  assert.deepEqual(applyTimelineUpdate([turn, call, job], {...update, reset: true, rows: [turn], live: false}), [turn]);
});

test('timeline IPC preserves large IDs and zero readings but rejects invalid row metrics', () => {
  const row = {...compaction, id: '18446744073709551615', context: {used: 0, window: 200, estimated: true}};
  assert.deepEqual(parseTimelineUpdate(JSON.stringify({...update, rows: [row]})).rows, [row]);
  for (const item of [{...row, chat: '0'}, {...row, context: {used: 0, window: 0}}, {...row, durationMs: -1}]) {
    assert.throws(() => parseTimelineUpdate(JSON.stringify({...update, rows: [item]})), TypeError);
  }
});

test('duplicate timelines share a cursor and projections until the last visible tile closes', async () => {
  let subscriptions = 0;
  const cursors: (string | null)[] = [];
  const watch = timelineWatcher((_listener, id) => {
    assert.equal(id, 'a');
    subscriptions++;
    return () => { subscriptions--; };
  }, async (_, revision) => {
    cursors.push(revision);
    if (!revision) return {...update, reset: true, rows: [turn]};
    if (revision === '20') return {...update, revision: '21'};
    return {...update, rows: [call], revision: '22'};
  });
  const first: TimelineView[] = [];
  const second: TimelineView[] = [];
  const a = watch('a', view => first.push(view));
  const b = watch('a', view => second.push(view));
  await setImmediate();
  assert.equal(subscriptions, 1);
  assert.deepEqual(cursors, [null]);
  const projection = first[0].projection!;
  assert.equal(projection.tree, second[0].projection!.tree);
  assert.equal(projection.summary('omp'), second[0].projection!.summary('omp'));
  a.refresh();
  await setImmediate();
  assert.equal(first.length, 1, 'empty updates advance the cursor without rebuilding the projection');
  a.close();
  assert.equal(subscriptions, 1);
  b.refresh();
  await setImmediate();
  assert.equal(first.length, 1);
  assert.deepEqual(second[1].projection!.rows, [turn, call]);
  const late = watch('a', view => first.push(view));
  assert.equal(first[1], second[1]);
  late.close();
  b.close();
  assert.equal(subscriptions, 0);
  const reopened = watch('a', () => {});
  await setImmediate();
  assert.deepEqual(cursors, [null, '20', '21', null]);
  reopened.close();
});

test('removing a session discards a slow timeline read and resets the shared cursor', async () => {
  let notify!: (change: StateChange) => void;
  const cursors: (string | null)[] = [];
  const watch = timelineWatcher(listener => {
    notify = listener;
    return () => {};
  }, async (_, revision) => {
    cursors.push(revision);
    return {...update, rows: [turn]};
  });
  const views: TimelineView[] = [];
  const tile = watch('a', view => views.push(view));
  await setImmediate();
  tile.refresh();
  notify({changed: [], removed: ['a'], resync: false});
  await setImmediate();
  assert.equal(views.length, 2);
  assert.match(views[1].error!, /no longer available/);
  tile.refresh();
  await setImmediate();
  assert.deepEqual(cursors, [null, '20', null]);
  tile.close();
});

test('timeline retries from scratch after a failed incremental read', async () => {
  const cursors: (string | null)[] = [];
  const watch = timelineWatcher(() => () => {}, async (_, revision) => {
    cursors.push(revision);
    if (revision) throw new Error('offline');
    return {...update, rows: [turn]};
  });
  const views: TimelineView[] = [];
  const tile = watch('a', view => views.push(view));
  await setImmediate();
  tile.refresh();
  await setImmediate();
  assert.deepEqual(views[1], {error: 'offline'});
  tile.refresh();
  await setImmediate();
  assert.deepEqual(cursors, [null, '20', null]);
  assert.deepEqual(views[2].projection?.rows, [turn]);
  tile.close();
});
