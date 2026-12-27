import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionRow} from '../../../app/shared/api';
import {
  collectRenderedIds,
  compareDelegatedChildren,
  defaultDelegatedExpanded,
  delegatedChildren,
  formatDelegatedSummary,
  indentDelegatedChildren,
  indexDelegatedSessions,
  isDelegatedExpanded,
  mostUrgent,
  rowUrgency,
  sectionRoots,
  showDelegatedCaption,
} from './delegatedSessions';

function session(overrides: Partial<SessionRow> & {id: string}): SessionRow {
  return {
    title: overrides.id,
    project: null,
    delegated: false,
    harness: null,
    node: 'local',
    waiting: false,
    working: false,
    bound: false,
    updated: 0,
    ...overrides,
  };
}

test('nests delegated children under their parent and sorts children by start time', () => {
  const parent = session({id: 'parent', project: 'Garden', updated: 500});
  const late = session({id: 'c-late', delegated: true, parent: 'parent', project: 'Garden', created: 300, updated: 100});
  const earlyB = session({id: 'c-b', delegated: true, parent: 'parent', project: 'Garden', created: 100, updated: 800});
  const earlyA = session({id: 'c-a', delegated: true, parent: 'parent', project: 'Garden', created: 100, updated: 900});
  const crossProject = session({id: 'c-cross', delegated: true, parent: 'parent', project: null, updated: 200});
  const fork = session({id: 'fork', delegated: false, parent: 'parent', project: 'Garden', updated: 50});

  const all = [late, earlyB, parent, crossProject, earlyA, fork];
  const index = indexDelegatedSessions(all, null);
  const rendered = collectRenderedIds([], [{rows: [late, earlyB, parent, earlyA, fork]}], [crossProject]);

  const roots = sectionRoots([late, earlyB, parent, earlyA, fork], index, rendered);
  assert.deepEqual(roots, [parent, fork]);
  const group = index.groups.get(parent.id)!;
  assert.deepEqual(delegatedChildren(group, true, rendered), [earlyA, earlyB, late]);
  assert.equal(group.counts.total, 3);
  assert.equal(showDelegatedCaption(roots[1], 0), false);
  assert.equal(showDelegatedCaption(group.children[0], 1), false);

  const [orphan] = sectionRoots([crossProject], index, rendered);
  assert.equal(orphan, crossProject);
  assert.equal(showDelegatedCaption(orphan, 0), true);
  assert.deepEqual([late, earlyA, earlyB].sort(compareDelegatedChildren).map(row => row.id), ['c-a', 'c-b', 'c-late']);
});

test('renders missing-parent, parentless, cyclic, and search-separated delegated rows as orphans', () => {
  const missing = session({id: 'missing', delegated: true, parent: 'gone'});
  const parentless = session({id: 'parentless', delegated: true});
  const orphanChild = session({id: 'orphan-child', delegated: true, parent: 'missing', updated: 10});
  const selfCycle = session({id: 'self', delegated: true, parent: 'self'});
  const cycleA = session({id: 'a', delegated: true, parent: 'b'});
  const cycleB = session({id: 'b', delegated: true, parent: 'a'});
  const hiddenParent = session({id: 'hidden-parent'});
  const matchedChild = session({id: 'matched-child', delegated: true, parent: 'hidden-parent'});

  const remote = session({id: 'remote', delegated: true, parent: 'missing', node: 'remote'});
  const matches = [missing, parentless, orphanChild, selfCycle, cycleA, cycleB, matchedChild, remote];
  const index = indexDelegatedSessions([...matches, hiddenParent], null);
  const rendered = collectRenderedIds([], [], matches);

  const roots = sectionRoots(matches, index, rendered);
  assert.deepEqual(roots, [missing, parentless, selfCycle, cycleA, cycleB, matchedChild, remote]);
  assert.ok(roots.every(row => showDelegatedCaption(row, 0)));
  assert.deepEqual(index.groups.get(missing.id)?.children, [orphanChild]);
});

test('keeps pinned delegated children independent and nests unpinned children under pinned parents', () => {
  const parent = session({id: 'parent'});
  const pinnedChild = session({id: 'pinned-child', delegated: true, parent: 'parent'});
  const unpinnedChild = session({id: 'unpinned-child', delegated: true, parent: 'parent'});
  const grandchild = session({id: 'grandchild', delegated: true, parent: 'pinned-child', waiting: true});
  const pins = new Set(['pinned-child']);

  const all = [parent, pinnedChild, unpinnedChild, grandchild];
  const index = indexDelegatedSessions(all, pins);
  const rendered = collectRenderedIds([pinnedChild], [], [parent, unpinnedChild, grandchild]);

  assert.deepEqual(sectionRoots([pinnedChild], index, rendered), [pinnedChild]);
  assert.equal(showDelegatedCaption(pinnedChild, 0), true);
  assert.deepEqual(index.groups.get(pinnedChild.id)?.children, [grandchild]);
  assert.deepEqual(sectionRoots([parent, unpinnedChild, grandchild], index, rendered), [parent]);
  const group = index.groups.get(parent.id)!;
  assert.deepEqual(group.children, [unpinnedChild]);
  assert.equal(group.counts.total, 3);
  assert.equal(group.urgency, 'Needs you');
  const filtered = collectRenderedIds([pinnedChild], [], [parent]);
  assert.deepEqual(delegatedChildren(group, true, filtered), []);
  assert.deepEqual(delegatedChildren(index.groups.get(pinnedChild.id)!, true, filtered), []);
  assert.equal(formatDelegatedSummary(group.counts), '3 delegated, 1 needs you');
});

test('recursively nests beyond depth three while capping indentDepth at three', () => {
  const rows = [
    session({id: 'd0'}),
    session({id: 'd1', delegated: true, parent: 'd0'}),
    session({id: 'd2', delegated: true, parent: 'd1'}),
    session({id: 'd3', delegated: true, parent: 'd2'}),
    session({id: 'd4', delegated: true, parent: 'd3'}),
    session({id: 'd5', delegated: true, parent: 'd4'}),
  ];
  const index = indexDelegatedSessions(rows, null);
  const [root] = sectionRoots(rows, index);
  const chain: {id: string; depth: number; indentDepth: number}[] = [];
  let indentDepth = 0;
  for (let current: SessionRow | undefined = root; current; current = index.groups.get(current.id)?.children[0]) {
    const depth = chain.length;
    chain.push({id: current.id, depth, indentDepth});
    if (indentDelegatedChildren(depth)) indentDepth++;
  }
  assert.deepEqual(chain, [
    {id: 'd0', depth: 0, indentDepth: 0},
    {id: 'd1', depth: 1, indentDepth: 1},
    {id: 'd2', depth: 2, indentDepth: 2},
    {id: 'd3', depth: 3, indentDepth: 3},
    {id: 'd4', depth: 4, indentDepth: 3},
    {id: 'd5', depth: 5, indentDepth: 3},
  ]);
  assert.equal(index.groups.get(root.id)?.counts.total, 5);
});

test('bubbles urgency Needs you > Running > Done and keeps counts when showDelegated is off', () => {
  assert.equal(rowUrgency(session({id: 'w', waiting: true, working: true})), 'Needs you');
  assert.equal(rowUrgency(session({id: 'r', working: true, done: true})), 'Running');
  assert.equal(rowUrgency(session({id: 'd', done: true})), 'Done');
  assert.equal(rowUrgency(session({id: 'i'})), undefined);
  assert.equal(mostUrgent('Done', 'Running'), 'Running');
  assert.equal(mostUrgent('Running', 'Needs you'), 'Needs you');
  assert.equal(mostUrgent(undefined, 'Done'), 'Done');

  const parent = session({id: 'p'});
  const doneChild = session({id: 'c1', delegated: true, parent: 'p', completed: true});
  const runningChild = session({id: 'c2', delegated: true, parent: 'p', working: true});
  const waitingGrandchild = session({id: 'g1', delegated: true, parent: 'c2', waiting: true});

  const all = [parent, doneChild, runningChild, waitingGrandchild];
  const index = indexDelegatedSessions(all, null);
  const hidden = index.groups.get(parent.id)!;
  assert.equal(delegatedChildren(hidden, false), undefined);
  assert.deepEqual(hidden.counts, {total: 3, waiting: 1, working: 1, done: 1});
  assert.equal(hidden.urgency, 'Needs you');
  assert.equal(formatDelegatedSummary(hidden.counts), '3 delegated, 1 needs you, 1 running');
  assert.equal(formatDelegatedSummary({total: 3, waiting: 1, working: 0, done: 2}), '3 delegated, 1 needs you');
  assert.equal(formatDelegatedSummary({total: 2, waiting: 0, working: 2, done: 0}), '2 delegated, 2 running');
  assert.equal(formatDelegatedSummary({total: 2, waiting: 0, working: 0, done: 2}), '2 delegated, 2 done');
  assert.equal(formatDelegatedSummary({total: 2, waiting: 0, working: 0, done: 0}), '2 delegated');
});

test('defaults collapsed once all children finish and respects persisted expansion and search', () => {
  const finished = {total: 2, waiting: 0, working: 0, done: 2};
  const running = {total: 2, waiting: 0, working: 1, done: 1};
  const waiting = {total: 1, waiting: 1, working: 0, done: 0};

  assert.equal(defaultDelegatedExpanded(finished), false);
  assert.equal(defaultDelegatedExpanded(running), true);
  assert.equal(defaultDelegatedExpanded(waiting), true);

  const persisted = new Map([['p-open', true], ['p-closed', false]]);
  assert.equal(isDelegatedExpanded('p-open', finished, persisted, false), true);
  assert.equal(isDelegatedExpanded('p-closed', waiting, persisted, false), false);
  assert.equal(isDelegatedExpanded('p-unset', finished, persisted, false), false);
  assert.equal(isDelegatedExpanded('p-unset', running, persisted, false), true);
  assert.equal(isDelegatedExpanded('p-closed', finished, persisted, true), true);
});
