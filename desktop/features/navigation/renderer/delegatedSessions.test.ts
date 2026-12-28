import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {SessionRow} from '../../../app/shared/api';
import type {SessionSections} from '../../sessions/renderer/api';
import {
  MAX_DELEGATED_DEPTH,
  compareDelegatedChildren,
  defaultDelegatedExpanded,
  formatDelegatedSummary,
  indentDelegatedChildren,
  indexDelegatedSessions,
  isDelegatedExpanded,
  rowUrgency,
  sidebarSections as renderSections,
  type SidebarSession,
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

function indexRows(rows: SessionRow[]) {
  return indexDelegatedSessions(rows, new Map(rows.map(row => [row.id, row] as const)));
}

type TestRow = SidebarSession<TestRow>;

function sidebarSections(
  sections: SessionSections, index: ReturnType<typeof indexRows>, pins: ReadonlySet<string> | null,
  options: Parameters<typeof renderSections>[3],
) {
  return renderSections<TestRow>(sections, index, pins, options, row => row);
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
  const index = indexRows(all);
  const rows = [late, earlyB, parent, earlyA, fork];
  const result = sidebarSections({
    pinned: [], projects: [{project: 'Garden', rows, open: true, active: false}], recent: [crossProject],
  }, index, null, search);
  assert.deepEqual(result.order, ['parent', 'c-a', 'c-b', 'c-late', 'fork', 'c-cross']);
  const projectNodes = result.projects[0].nodes;
  assert.deepEqual(projectNodes.map(node => node.row.id), ['parent', 'fork']);
  assert.deepEqual(projectNodes[0].children.map(child => child.row.id), ['c-a', 'c-b', 'c-late']);
  assert.equal(projectNodes[0].counts.total, 3);
  assert.equal(projectNodes[1].showDelegatedCaption, false);
  assert.equal(projectNodes[0].children[0].showDelegatedCaption, false);

  const [orphan] = result.recent;
  assert.equal(orphan.row.id, crossProject.id);
  assert.equal(orphan.showDelegatedCaption, true);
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
  const all = [missing, parentless, orphanChild, selfCycle, cycleA, cycleB, hiddenParent, matchedChild, remote];
  const index = indexRows(all);
  const recent = [missing, parentless, orphanChild, selfCycle, cycleA, cycleB, matchedChild, remote];
  const {recent: nodes} = sidebarSections({pinned: [], projects: [], recent}, index, null, search);
  assert.deepEqual(nodes.map(node => node.row.id), ['missing', 'parentless', 'self', 'a', 'b', 'matched-child', 'remote']);
  assert.ok(nodes.every(node => node.showDelegatedCaption));
  assert.deepEqual(nodes[0].children.map(child => child.row.id), ['orphan-child']);
});

test('keeps pinned delegated children independent and nests unpinned children under pinned parents', () => {
  const parent = session({id: 'parent'});
  const pinnedChild = session({id: 'pinned-child', delegated: true, parent: 'parent'});
  const unpinnedChild = session({id: 'unpinned-child', delegated: true, parent: 'parent'});
  const grandchild = session({id: 'grandchild', delegated: true, parent: 'pinned-child', waiting: true});
  const pins = new Set(['pinned-child']);

  const all = [parent, pinnedChild, unpinnedChild, grandchild];
  const index = indexRows(all);
  const sections = {pinned: [pinnedChild], projects: [], recent: [parent, unpinnedChild, grandchild]};
  const {pinned: pinnedNodes, recent: recentNodes, order} = sidebarSections(sections, index, pins, search);
  assert.deepEqual(order, ['pinned-child', 'grandchild', 'parent', 'unpinned-child']);
  assert.deepEqual(pinnedNodes.map(node => node.row.id), ['pinned-child']);
  assert.equal(pinnedNodes[0].pinned, true);
  assert.equal(pinnedNodes[0].showDelegatedCaption, true);
  assert.deepEqual(pinnedNodes[0].children.map(child => child.row.id), ['grandchild']);

  assert.deepEqual(recentNodes.map(node => node.row.id), ['parent']);
  assert.deepEqual(recentNodes[0].children.map(child => child.row.id), ['unpinned-child']);
  assert.equal(recentNodes[0].counts.total, 3);
  assert.equal(formatDelegatedSummary(recentNodes[0].counts), '3 delegated, 1 needs you');
  const filtered = sidebarSections({...sections, recent: [parent]}, index, pins, search);
  assert.deepEqual(filtered.order, ['pinned-child', 'parent']);
  assert.equal(filtered.recent[0].urgency, 'Needs you');
  assert.equal(filtered.recent[0].open, undefined);
  assert.equal(filtered.pinned[0].open, undefined);
});

test('recursively nests beyond depth three while capping indentDepth at three', () => {
  const rows = Array.from({length: 6}, (_, i) =>
    session(i === 0 ? {id: 'd0'} : {id: 'd' + i, delegated: true, parent: 'd' + (i - 1)}));
  const index = indexRows(rows);
  const {recent: [root], order} = sidebarSections({pinned: [], projects: [], recent: rows}, index, null, search);
  assert.deepEqual(order, rows.map(row => row.id));

  assert.equal(MAX_DELEGATED_DEPTH, 3);
  let current = root;
  let indentDepth = 0;
  for (const [depth, indent] of [0, 1, 2, 3, 3, 3].entries()) {
    assert.equal(current.row.id, order[depth]);
    assert.equal(current.depth, depth);
    assert.equal(indentDepth, indent);
    if (indentDelegatedChildren(depth)) indentDepth++;
    assert.equal(current.children.length, depth === 5 ? 0 : 1);
    current = current.children[0];
  }
  assert.equal(root.counts.total, 5);
});

test('bubbles urgency Needs you > Running > Done and keeps counts when showDelegated is off', () => {
  assert.equal(rowUrgency(session({id: 'w', waiting: true, working: true})), 'Needs you');
  assert.equal(rowUrgency(session({id: 'r', working: true, done: true})), 'Running');
  assert.equal(rowUrgency(session({id: 'd', done: true})), 'Done');
  assert.equal(rowUrgency(session({id: 'i'})), undefined);

  const parent = session({id: 'p'});
  const doneChild = session({id: 'c1', delegated: true, parent: 'p', completed: true});
  const runningChild = session({id: 'c2', delegated: true, parent: 'p', working: true});
  const waitingGrandchild = session({id: 'g1', delegated: true, parent: 'c2', waiting: true});

  const all = [parent, doneChild, runningChild, waitingGrandchild];
  const index = indexRows(all);
  const {recent: [hidden]} = sidebarSections({pinned: [], projects: [], recent: [parent]}, index, null,
    {...search, showDelegated: false});

  assert.deepEqual(hidden.children, []);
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

  const persisted = new Map([['p-open', true], ['p-closed', false]]);
  for (const [counts, open] of [[finished, false], [running, true], [waiting, true]] as const) {
    assert.equal(defaultDelegatedExpanded(counts), open);
    assert.equal(isDelegatedExpanded('p-unset', counts, persisted, false), open);
  }
  assert.equal(isDelegatedExpanded('p-open', finished, persisted, false), true);
  assert.equal(isDelegatedExpanded('p-closed', waiting, persisted, false), false);
  assert.equal(isDelegatedExpanded('p-closed', finished, persisted, true), true);
});

test('each sidebar uses the same visible rows for rendering, search and shortcut order', () => {
  const parent = session({id: 'parent', project: 'Garden', done: true});
  const child = session({id: 'child', project: 'Garden', delegated: true, parent: parent.id, waiting: true});
  const nested = session({id: 'nested', project: 'Garden', delegated: true, parent: child.id});
  const rows = [nested, child, parent];
  const group = {project: 'Garden', rows, open: true, active: true};
  const sections = {pinned: [session({id: 'pin'})], projects: [group], recent: [session({id: 'tail'})]};
  const index = indexRows(rows);
  const collapsed = {...search, searching: false, expanded: new Map([[parent.id, false]])};
  const primary = sidebarSections(sections, index, null, collapsed);
  const detached = sidebarSections(sections, index, null, {...collapsed, expanded: new Map()});
  assert.deepEqual(primary.order, ['pin', 'parent', 'tail']);
  assert.equal(primary.projects[0].nodes[0].open, false);
  assert.deepEqual(primary.projects[0].nodes[0].children, []);
  assert.equal(primary.projects[0].nodes[0].urgency, 'Needs you');
  assert.deepEqual(detached.order, ['pin', 'parent', 'child', 'tail']);
  assert.deepEqual(detached.projects[0].nodes[0].children.map(node => node.row.id), ['child']);
  assert.equal(detached.projects[0].nodes[0].urgency, 'Done');
  const searching = sidebarSections(sections, index, null, {...collapsed, searching: true});
  assert.deepEqual(searching.order, ['pin', 'parent', 'child', 'nested', 'tail']);
  assert.equal(searching.projects[0].nodes[0].urgency, 'Done');
  assert.deepEqual(sidebarSections(sections, index, null, {...collapsed, showProjects: false}).order, ['pin', 'tail']);
  assert.deepEqual(sidebarSections({...sections, projects: [{...group, open: false}]}, index, null, collapsed).order,
    ['pin', 'tail']);
  const mobile = sidebarSections(sections, index, null, {...search, expanded: undefined});
  assert.deepEqual(mobile.order, ['pin', 'nested', 'child', 'parent', 'tail']);
  assert.ok(mobile.projects[0].nodes.every(node => node.open === undefined && node.counts.total === 0));
  assert.equal(mobile.projects[0].nodes[2].urgency, 'Done');
});

test('only visible sessions are rendered when a delegated branch is collapsed', () => {
  const root = session({id: 'root'});
  const rows = [root, ...Array.from({length: 48}, (_, i) => session({id: String(i), parent: root.id, delegated: true}))];
  const rendered: string[] = [];
  const {recent, order} = renderSections({pinned: [], projects: [], recent: rows}, indexRows(rows), null,
    {...search, searching: false}, ({row}) => {
      rendered.push(row.id);
      return row.id;
    });
  assert.deepEqual(rendered, [root.id]);
  assert.deepEqual(recent, order);
  assert.deepEqual(order, [root.id]);
});

test('applies the same priority across self and hidden descendants for every status combination', () => {
  const priorities = [undefined, 'Done', 'Running', 'Needs you'] as const;
  for (const self of priorities) {
    const row = session({id: 'parent', waiting: self === 'Needs you', working: self === 'Running', done: self === 'Done'});
    for (const hidden of priorities) {
      const counts = {
        total: Number(hidden !== undefined),
        waiting: Number(hidden === 'Needs you'),
        working: Number(hidden === 'Running'),
        done: Number(hidden === 'Done'),
      };
      assert.equal(rowUrgency(row, counts), priorities[Math.max(priorities.indexOf(self), priorities.indexOf(hidden))]);
    }
  }
});

test('pinning changes placement without changing the indexed family or ancestor summary', () => {
  const root = session({id: 'root'});
  const child = session({id: 'child', delegated: true, parent: root.id, completed: true});
  const leaf = session({id: 'leaf', delegated: true, parent: child.id, waiting: true});
  const rows = [leaf, child, root];
  const index = indexRows(rows);
  const sections = {pinned: [], projects: [], recent: rows};
  const before = sidebarSections(sections, index, null, search);
  const pinned = sidebarSections({pinned: [child], projects: [], recent: [leaf, root]}, index, new Set([child.id]), search);
  assert.deepEqual(before.order, ['root', 'child', 'leaf']);
  assert.deepEqual(pinned.order, ['child', 'leaf', 'root']);
  assert.deepEqual(pinned.recent[0].counts, {total: 2, waiting: 1, working: 0, done: 1});
  assert.equal(pinned.recent[0].urgency, 'Needs you');
  assert.deepEqual(sidebarSections(sections, index, null, search), before);
});

test('rejects the whole tail of a cycle across project boundaries but permits children of a remote orphan', () => {
  const a = session({id: 'a', delegated: true, parent: 'b'});
  const b = session({id: 'b', delegated: true, parent: 'a', project: 'other'});
  const child = session({id: 'child', delegated: true, parent: a.id});
  const leaf = session({id: 'leaf', delegated: true, parent: child.id, waiting: true});
  const root = session({id: 'root'});
  const remote = session({id: 'remote', delegated: true, parent: root.id, node: 'peer'});
  const nested = session({id: 'nested', delegated: true, parent: remote.id, node: 'peer', working: true});
  const rows = [leaf, nested, child, a, root, b, remote];
  const index = indexRows(rows);
  const {recent, order} = sidebarSections({pinned: [], projects: [], recent: rows}, index, null, search);
  assert.deepEqual(order, ['leaf', 'child', 'a', 'root', 'b', 'remote', 'nested']);
  assert.ok(recent.slice(0, 5).every(node => node.counts.total === 0));
  assert.equal(recent[5].counts.working, 1);
  assert.equal(recent[5].urgency, undefined);
  assert.equal(recent[5].children[0].urgency, 'Running');
});

test('preserves duplicate children but excludes a duplicate pointing to its own descendant', () => {
  const root = session({id: 'root'});
  const first = session({id: 'same', title: 'first', delegated: true, parent: root.id});
  const leaf = session({id: 'leaf', delegated: true, parent: first.id, working: true});
  const loop = session({id: first.id, title: 'loop', delegated: true, parent: leaf.id});
  const last = session({id: first.id, title: 'last', delegated: true, parent: root.id});
  const rows = [first, loop, leaf, last, root];
  const index = indexRows(rows);
  const {recent, order} = sidebarSections({pinned: [], projects: [], recent: rows}, index, null, search);
  assert.deepEqual(order, ['root', 'same', 'leaf', 'same', 'leaf']);
  assert.deepEqual(recent[0].children.map(node => node.row.title), ['first', 'last']);
  assert.deepEqual(recent[0].counts, {total: 4, waiting: 0, working: 2, done: 0});
});

test('indexing a deep chain reads a bounded number of parent links per row', () => {
  let reads = 0;
  const rows = Array.from({length: 192}, (_, i) => {
    const row = session({id: String(i), delegated: i > 0});
    return Object.defineProperty(row, 'parent', {get() { reads++; return i ? String(i - 1) : null; }});
  });
  const index = indexRows(rows);
  assert.ok(reads <= 10 * rows.length, `read ${reads} parent links for ${rows.length} rows`);
  const {recent} = sidebarSections({pinned: [], projects: [], recent: [rows[0]]}, index, null, search);
  assert.equal(recent[0].counts.total, rows.length - 1);
});
