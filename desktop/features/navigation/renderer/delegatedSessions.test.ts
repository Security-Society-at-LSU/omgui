import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionRow} from '../../../app/shared/api';
import {
  MAX_DELEGATED_DEPTH,
  compareDelegatedChildren,
  defaultDelegatedExpanded,
  formatDelegatedSummary,
  indexDelegatedSessions,
  isDelegatedExpanded,
  mostUrgent,
  rowUrgency,
  sidebarSections,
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

const search = {showDelegated: true, showProjects: true, searching: true, expanded: new Map<string, boolean>()};

test('nests delegated children under their parent and sorts children by start time', () => {
  const parent = session({id: 'parent', project: 'Garden', updated: 500});
  const late = session({id: 'c-late', delegated: true, parent: 'parent', project: 'Garden', created: 300, updated: 100});
  const earlyB = session({id: 'c-b', delegated: true, parent: 'parent', project: 'Garden', created: 100, updated: 800});
  const earlyA = session({id: 'c-a', delegated: true, parent: 'parent', project: 'Garden', created: 100, updated: 900});
  const crossProject = session({id: 'c-cross', delegated: true, parent: 'parent', project: null, updated: 200});
  const fork = session({id: 'fork', delegated: false, parent: 'parent', project: 'Garden', updated: 50});

  const all = [late, earlyB, parent, crossProject, earlyA, fork];
  const index = indexDelegatedSessions(all, null);
  const rows = [late, earlyB, parent, earlyA, fork];
  const result = sidebarSections({
    pinned: [], projects: [{project: 'Garden', rows, open: true, active: false}], recent: [crossProject],
  }, index, null, search);
  assert.deepEqual(result.order, ['parent', 'c-a', 'c-b', 'c-late', 'fork', 'c-cross']);
  const projectNodes = result.projects[0].nodes;
  assert.deepEqual(projectNodes.map(node => node.row.id), ['parent', 'fork']);
  assert.deepEqual(projectNodes[0].children.map(child => child.row.id), ['c-a', 'c-b', 'c-late']);
  assert.equal(projectNodes[0].counts.total, 3);
  assert.equal(projectNodes[1].isOrphan, false);

  const [orphan] = result.recent;
  assert.equal(orphan.row.id, crossProject.id);
  assert.equal(orphan.isOrphan, true);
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

  const all = [missing, parentless, orphanChild, selfCycle, cycleA, cycleB, hiddenParent, matchedChild];
  const index = indexDelegatedSessions(all, null);
  const recent = [missing, parentless, orphanChild, selfCycle, cycleA, cycleB, matchedChild];
  const {recent: nodes} = sidebarSections({pinned: [], projects: [], recent}, index, null, search);
  assert.deepEqual(nodes.map(node => node.row.id), ['missing', 'parentless', 'self', 'a', 'b', 'matched-child']);
  assert.ok(nodes.every(node => node.isOrphan));
  assert.deepEqual(nodes[0].children.map(child => child.row.id), ['orphan-child']);
});

test('keeps pinned delegated children independent and nests unpinned children under pinned parents', () => {
  const parent = session({id: 'parent'});
  const pinnedChild = session({id: 'pinned-child', delegated: true, parent: 'parent'});
  const unpinnedChild = session({id: 'unpinned-child', delegated: true, parent: 'parent'});
  const grandchild = session({id: 'grandchild', delegated: true, parent: 'pinned-child'});
  const pins = new Set(['pinned-child']);

  const all = [parent, pinnedChild, unpinnedChild, grandchild];
  const index = indexDelegatedSessions(all, pins);
  const sections = {pinned: [pinnedChild], projects: [], recent: [parent, unpinnedChild, grandchild]};
  const {pinned: pinnedNodes, recent: recentNodes, order} = sidebarSections(sections, index, pins, search);
  assert.deepEqual(order, ['pinned-child', 'grandchild', 'parent', 'unpinned-child']);
  assert.deepEqual(pinnedNodes.map(node => node.row.id), ['pinned-child']);
  assert.equal(pinnedNodes[0].isPinned, true);
  assert.deepEqual(pinnedNodes[0].children.map(child => child.row.id), ['grandchild']);

  assert.deepEqual(recentNodes.map(node => node.row.id), ['parent']);
  assert.deepEqual(recentNodes[0].children.map(child => child.row.id), ['unpinned-child']);
  assert.equal(recentNodes[0].counts.total, 3);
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
  const {recent: [root], order} = sidebarSections({pinned: [], projects: [], recent: rows}, index, null, search);
  assert.deepEqual(order, rows.map(row => row.id));

  const chain: {id: string; depth: number; indentDepth: number}[] = [];
  let current = root;
  while (current) {
    chain.push({id: current.row.id, depth: current.depth, indentDepth: current.indentDepth});
    current = current.children[0];
  }
  assert.equal(MAX_DELEGATED_DEPTH, 3);
  assert.deepEqual(chain, [
    {id: 'd0', depth: 0, indentDepth: 0},
    {id: 'd1', depth: 1, indentDepth: 1},
    {id: 'd2', depth: 2, indentDepth: 2},
    {id: 'd3', depth: 3, indentDepth: 3},
    {id: 'd4', depth: 4, indentDepth: 3},
    {id: 'd5', depth: 5, indentDepth: 3},
  ]);
  assert.equal(root.counts.total, 5);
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
  const {recent: [hidden]} = sidebarSections({pinned: [], projects: [], recent: [parent]}, index, null,
    {...search, showDelegated: false});

  assert.deepEqual(hidden.children, []);
  assert.deepEqual(hidden.counts, {total: 3, waiting: 1, working: 1, done: 1});
  assert.equal(hidden.childUrgency, 'Needs you');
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

test('each sidebar uses the same visible rows for rendering, search and shortcut order', () => {
  const parent = session({id: 'parent', project: 'Garden'});
  const child = session({id: 'child', project: 'Garden', delegated: true, parent: parent.id, waiting: true});
  const nested = session({id: 'nested', project: 'Garden', delegated: true, parent: child.id});
  const rows = [nested, child, parent];
  const group = {project: 'Garden', rows, open: true, active: true};
  const sections = {pinned: [session({id: 'pin'})], projects: [group], recent: [session({id: 'tail'})]};
  const index = indexDelegatedSessions(rows, null);
  const collapsed = {...search, searching: false, expanded: new Map([[parent.id, false]])};
  const primary = sidebarSections(sections, index, null, collapsed);
  const detached = sidebarSections(sections, index, null, {...collapsed, expanded: new Map()});
  assert.deepEqual(primary.order, ['pin', 'parent', 'tail']);
  assert.equal(primary.projects[0].nodes[0].open, false);
  assert.deepEqual(primary.projects[0].nodes[0].children, []);
  assert.deepEqual(detached.order, ['pin', 'parent', 'child', 'tail']);
  assert.deepEqual(detached.projects[0].nodes[0].children.map(node => node.row.id), ['child']);
  assert.deepEqual(sidebarSections(sections, index, null, {...collapsed, searching: true}).order,
    ['pin', 'parent', 'child', 'nested', 'tail']);
  assert.deepEqual(sidebarSections(sections, index, null, {...collapsed, showProjects: false}).order, ['pin', 'tail']);
  assert.deepEqual(sidebarSections({...sections, projects: [{...group, open: false}]}, index, null, collapsed).order,
    ['pin', 'tail']);
  const mobile = sidebarSections(sections, index, null, {...collapsed, expanded: undefined});
  assert.deepEqual(mobile.order, ['pin', 'nested', 'child', 'parent', 'tail']);
  assert.ok(mobile.projects[0].nodes.every(node => node.open === undefined && node.counts.total === 0));
});
