import assert from 'node:assert/strict';
import {test} from 'node:test';
import {setImmediate} from 'node:timers/promises';
import type {AgentItem, BackgroundJobItem, BtwRecord, SessionActivitySnapshot, SessionTreeRow} from '../shared/api';
import type {StateChange} from '../../../ui/sessionFeed';
import {
  activityRefresh,
  agentCountsByPresence,
  btwUnavailableMessage,
  canAskBtw,
  chooseInitialAgentPresence,
  createSnapshotSessions,
  delegatedChildren,
  localActivitySession,
  filterAgentsByPresence,
  formatDurationMs,
  formatTimelineDuration,
  harnessStatusPresentation,
  isBtwBusy,
  runningJobCount,
  tailLines,
  toggleSessionCollapsed,
  upsertBtwRecord,
  visibleTreeRows,
} from './sessionActivityModel';

function makeAgent(nodeId: number, presence: AgentItem['presence'], overrides: Partial<AgentItem> = {}): AgentItem {
  return {
    nodeId,
    presence,
    title: `agent-${nodeId}`,
    statusLabel: presence === 'live' ? 'Running' : presence === 'idle' ? 'Done' : 'Stopped',
    tone: presence === 'live' ? 'accent' : 'muted',
    running: presence === 'live',
    pending: false,
    waitingForInput: false,
    waitingOn: false,
    detached: false,
    output: '',
    canOpen: false,
    canOpenSession: false,
    hasTranscript: false,
    canDetach: false,
    canStop: presence === 'live',
    ...overrides,
  };
}

test('peer chats have no local activity target and only delegated children appear in node order', () => {
  assert.equal(localActivitySession('peer:remote:chat'), null);
  assert.equal(localActivitySession('local-chat'), 'local-chat');
  const agents = [
    makeAgent(4, 'live', {childSessionId: 'four', delegatedAccess: 'read'}),
    makeAgent(1, 'idle', {childSessionId: 'one'}),
    makeAgent(3, 'asleep', {childSessionId: 'three', delegatedAccess: 'write'}),
    makeAgent(2, 'live', {delegatedAccess: 'read'}),
  ];
  assert.deepEqual(delegatedChildren(agents).map(child => child.childSessionId), ['three', 'four']);
});

test('only the agents panel follows child changes and polls for live delegated presence', () => {
  const agents = [makeAgent(1, 'live', {childSessionId: 'child', delegatedAccess: 'read'})];
  const snapshot = {sessionId: 'parent', nowMs: 0, agents, jobs: [], waitBlocked: false};
  const {scope, poll} = activityRefresh.agents;
  assert.equal(scope(snapshot, ['child'], []), true);
  assert.equal(scope(snapshot, ['other'], []), false);
  assert.ok(poll(snapshot));
  for (const refresh of [activityRefresh.delegated, activityRefresh.jobs]) {
    assert.equal(refresh.scope, 'selected');
    assert.equal(refresh.poll, undefined);
  }
});

test('panels share in-flight reads until invalidation and stale responses cannot evict the new read', async () => {
  const sessions = createSnapshotSessions<number>(() => () => {});
  const reads: ((value: number) => void)[] = [];
  const load = () => new Promise<number>(resolve => reads.push(resolve));
  const seen: number[] = [];
  function join(id: string) {
    return sessions.watch(id, id, load, {scope: 'no-feed', receive: value => seen.push(value.snapshot!)});
  }
  const first = join('a');
  await setImmediate();
  const duplicate = join('a');
  assert.equal(reads.length, 1);
  sessions.refresh('a');
  reads[0](1);
  await setImmediate();
  assert.deepEqual(seen, []);
  const other = join('b');
  await setImmediate();
  assert.equal(reads.length, 3);
  reads[1](2);
  reads[2](3);
  await setImmediate();
  assert.deepEqual(seen, [2, 2, 3]);
  first();
  duplicate();
  other();
  const reopened = join('a');
  await setImmediate();
  assert.equal(reads.length, 4);
  reads[3](4);
  await setImmediate();
  assert.equal(seen.at(-1), 4);
  reopened();
});

test('a failed activity read does not prevent retrying the same chat', async () => {
  let offline = true;
  const sessions = createSnapshotSessions<string>(() => () => {});
  const seen: (string | undefined)[] = [];
  const close = sessions.watch('a', 'a', async sessionId => {
    if (offline) throw new Error('offline');
    return sessionId;
  }, {scope: 'selected', receive: value => seen.push(value.error ?? value.snapshot)});
  await setImmediate();
  offline = false;
  sessions.refresh('a');
  await setImmediate();
  assert.deepEqual(seen, ['offline', 'a']);
  close();
});

test('agent presence grouping and initial tab selection follow live -> idle -> asleep', () => {
  const agents = [
    makeAgent(1, 'live'),
    makeAgent(2, 'live'),
    makeAgent(3, 'idle'),
    makeAgent(4, 'asleep'),
  ];
  assert.deepEqual(agentCountsByPresence(agents), {live: 2, idle: 1, asleep: 1});
  assert.deepEqual(filterAgentsByPresence(agents, 'idle').map(a => a.nodeId), [3]);
  assert.equal(chooseInitialAgentPresence(agents), 'live');
  assert.equal(chooseInitialAgentPresence([makeAgent(3, 'idle'), makeAgent(4, 'asleep')]), 'idle');
  assert.equal(chooseInitialAgentPresence([makeAgent(4, 'asleep')]), 'asleep');
  assert.equal(chooseInitialAgentPresence([]), 'live');
});

test('timeline comparisons preserve sub-minute differences across the seconds boundary', () => {
  assert.equal(formatTimelineDuration(975), '975ms');
  assert.equal(formatTimelineDuration(2914), `${new Intl.NumberFormat().format(2.91)}s`);
  assert.equal(formatTimelineDuration(60_000), '1m');
});

test('tailLines truncates to the requested tail lines and formatDurationMs formats concisely', () => {
  const fourLines = 'one\ntwo\nthree\nfour';
  assert.deepEqual(tailLines(fourLines, 10), {
    shown: fourLines,
    totalLines: 4,
    truncated: false,
  });
  assert.deepEqual(tailLines(fourLines, 2), {
    shown: 'three\nfour',
    totalLines: 4,
    truncated: true,
  });
  assert.equal(formatDurationMs(450), '450ms');
  assert.equal(formatDurationMs(14_200), '14s');
  assert.equal(formatDurationMs(125_000), '2m 5s');
  assert.equal(formatDurationMs(3_900_000), '1h 05m');
});

test('runningJobCount counts only running background jobs', () => {
  const jobs: BackgroundJobItem[] = [
    {
      nodeId: 1, title: 'watch', statusLabel: 'Running', tone: 'accent', running: true,
      detached: false, waitingOn: false, canStop: true, output: '',
    },
    {
      nodeId: 2, title: 'build', statusLabel: 'Done', tone: 'ok', running: false,
      exitCode: 0, detached: false, waitingOn: false, canStop: false, output: '',
    },
  ];
  assert.equal(runningJobCount(jobs), 1);
});

test('visibleTreeRows collapses entire session subtrees including fork points and child sessions', () => {
  const rows: SessionTreeRow[] = [
    {
      rowId: 'session:root', kind: 'session', depth: 0, sessionId: 'root', label: 'Root',
      delegated: false, isCurrent: false, onPath: true, hasChildren: true,
    },
    {
      rowId: 'session:child', kind: 'session', depth: 1, sessionId: 'child', label: 'Delegated child',
      delegated: true, isCurrent: false, onPath: true, hasChildren: true,
    },
    {
      rowId: 'fork:child:1', kind: 'forkPoint', depth: 2, sessionId: 'child', label: 'Fork at turn 1',
      delegated: false, isCurrent: false, onPath: false, hasChildren: true,
    },
    {
      rowId: 'session:grandchild', kind: 'session', depth: 3, sessionId: 'grandchild', label: 'Fork branch',
      delegated: false, isCurrent: false, onPath: false, hasChildren: false,
    },
    {
      rowId: 'session:sibling', kind: 'session', depth: 0, sessionId: 'sibling', label: 'Sibling root',
      delegated: false, isCurrent: true, onPath: true, hasChildren: false,
    },
  ];

  let collapsed = toggleSessionCollapsed(new Set(), 'child');
  assert.deepEqual(
    visibleTreeRows(rows, collapsed).map(row => row.rowId),
    ['session:root', 'session:child', 'session:sibling'],
  );

  collapsed = toggleSessionCollapsed(collapsed, 'child');
  assert.equal(visibleTreeRows(rows, collapsed).length, 5);
});

test('btw state helpers detect busy records, unavailability copy, and record upserts', () => {
  const doneRecord: BtwRecord = {
    id: 'r1',
    question: 'Q1',
    answer: 'A1',
    status: 'done',
    error: null,
    followUps: [{question: 'Q2', answer: '', status: 'running', error: null}],
    updatedAt: 10,
  };
  assert.equal(isBtwBusy({running: false, records: [doneRecord]}), true);
  assert.equal(canAskBtw({available: true, bound: false}, 'hi'), false);
  assert.equal(canAskBtw({available: true, bound: true}, '   '), false);
  assert.equal(canAskBtw({available: true, bound: true}, 'hi'), true);
  assert.equal(btwUnavailableMessage({available: false, bound: false, reason: null}), 'Side questions need an omp session');
  assert.equal(btwUnavailableMessage({available: true, bound: false, reason: null}), 'Send a message first to start this session');

  const updated = upsertBtwRecord([doneRecord], {...doneRecord, status: 'done', followUps: []});
  assert.equal(updated.length, 1);
  assert.equal(updated[0]?.followUps.length, 0);

  const prepended = upsertBtwRecord(updated, {...doneRecord, id: 'r2'});
  assert.deepEqual(prepended.map(r => r.id), ['r2', 'r1']);
});


test('duplicate agents share polling and relinquish child updates when only jobs remain', async t => {
  t.mock.timers.enable({apis: ['setTimeout', 'Date'], now: 0});
  t.mock.method(performance, 'now', Date.now);
  let notify: ((changes: StateChange) => void) | undefined;
  let selected: string | undefined;
  const sessions = createSnapshotSessions<SessionActivitySnapshot>((listener, id) => {
    assert.equal(notify, undefined);
    selected = id;
    notify = listener;
    return () => { notify = undefined; };
  });
  const agents = [makeAgent(1, 'live', {childSessionId: 'child'})];
  let reads = 0;
  const load = async (sessionId: string) => ({sessionId, nowMs: ++reads, agents, jobs: [], waitBlocked: false});
  const jobs = sessions.watch('parent', 'parent', load, {...activityRefresh.jobs, receive() {}});
  assert.equal(selected, 'parent');
  const first = sessions.watch('parent', 'parent', load, {...activityRefresh.agents, receive() {}});
  const seen: number[] = [];
  const second = sessions.watch('parent', 'parent', load, {
    ...activityRefresh.agents, receive: value => seen.push(value.snapshot!.nowMs),
  });
  await setImmediate();
  assert.equal(selected, undefined);
  assert.deepEqual(seen, [1]);
  notify!({changed: ['child'], removed: [], resync: false});
  t.mock.timers.tick(199);
  await setImmediate();
  assert.equal(reads, 1);
  t.mock.timers.tick(1);
  await setImmediate();
  first();
  t.mock.timers.tick(2500);
  await setImmediate();
  assert.deepEqual(seen, [1, 2, 3]);
  second();
  assert.equal(selected, 'parent');
  t.mock.timers.tick(2500);
  await setImmediate();
  assert.equal(reads, 3);
  jobs();
  assert.equal(notify, undefined);
});

test('optimistic answers reach all observers and an older read cannot overwrite them', async () => {
  const sessions = createSnapshotSessions<number>(() => () => {});
  let reads = 0;
  const load = async () => ++reads;
  const first: number[] = [];
  const second: number[] = [];
  const close = sessions.watch('a', 'a', load, {scope: 'selected', receive: value => first.push(value.snapshot!)});
  await setImmediate();
  const other = sessions.watch('a', 'a', load, {scope: 'selected', receive: value => second.push(value.snapshot!)});
  sessions.refresh('a');
  await Promise.resolve();
  sessions.refresh('a', previous => previous + 10);
  await setImmediate();
  assert.deepEqual(first, [1, 11, 3]);
  assert.deepEqual(second, first);
  close();
  other();
});

test('preview reads are isolated by workspace and node, including while a read is in flight', async () => {
  const noFeed = () => { throw new Error('transcript previews do not subscribe to the feed'); };
  const first = createSnapshotSessions<number>(noFeed);
  const second = createSnapshotSessions<number>(noFeed);
  const pending: ((value: number) => void)[] = [];
  const load = () => new Promise<number>(resolve => pending.push(resolve));
  const seen: number[] = [];
  const observer = () => ({
    scope: 'no-feed' as const,
    receive: (value: {snapshot?: number}) => seen.push(value.snapshot!),
  });
  const close = first.watch('node1', 'a', load, observer());
  await setImmediate();
  const duplicate = first.watch('node1', 'a', load, observer());
  const sibling = first.watch('node2', 'a', load, observer());
  const separate = second.watch('node1', 'a', load, observer());
  await setImmediate();
  assert.equal(pending.length, 3);
  close();
  sibling();
  pending.forEach((resolve, index) => resolve(index));
  await setImmediate();
  assert.deepEqual(seen, [0, 2]);
  assert.equal(pending.length, 3);
  duplicate();
  separate();
});

test('new agent views wait for child-aware data when jobs were the only observer', async () => {
  const sessions = createSnapshotSessions<SessionActivitySnapshot>(() => () => {});
  let reads = 0;
  const load = async (sessionId: string) => ({sessionId, nowMs: ++reads, agents: [], jobs: [], waitBlocked: false});
  const jobs = sessions.watch('a', 'a', load, {...activityRefresh.jobs, receive() {}});
  await setImmediate();
  const seen: number[] = [];
  function agents() {
    return sessions.watch('a', 'a', load, {
      ...activityRefresh.agents, receive: value => seen.push(value.snapshot!.nowMs),
    });
  }
  const first = agents();
  const second = agents();
  await setImmediate();
  assert.deepEqual(seen, [2, 2]);
  first();
  second();
  jobs();
});
