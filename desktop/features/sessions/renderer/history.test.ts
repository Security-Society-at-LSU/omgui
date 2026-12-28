import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import {createSessionCatalog, groupSessions, sessionSections, showSession} from './history';
import {sessionTitle} from '../shared/api';
import type {HistoryState} from './api';
import { sessionDestination } from './sessionNavigation';
import type { SessionRow } from '../../../app/shared/api';

const row: SessionRow = {
  id: 'session-id',
  title: 'Example session',
  project: null,
  harness: null,
  node: 'local',
  waiting: false,
  bound: false,
  updated: 0,
};

test('saved pins appear exactly once and keep history order within each section', () => {
  const station = {...row, id: 'newer', title: 'Map the station routes'};
  const orchard = {...row, id: 'older', title: 'Plan the orchard pilot'};
  const project = {...row, id: 'project', project: 'Garden'};
  const rows = [station, orchard, project];
  const pins = new Set(['project', 'missing', 'older']);
  const sections = (terms: string[]) => sessionSections(groupSessions(rows, terms, pins), !!terms.length, new Map(), null);
  assert.deepEqual(sections([]), {pinned: [orchard, project], projects: [], recent: [station]});
  assert.deepEqual(sections(['orchard']), {pinned: [orchard], projects: [], recent: []});
  pins.clear();
  assert.deepEqual(sections([]), {
    pinned: [], projects: [{project: 'Garden', rows: [project], active: false, open: false}], recent: [station, orchard],
  });
});

test('history, Sessions and navigation hide both project and unfiled delegated children, without hiding pins', () => {
  const parent = {...row, id: 'parent', project: 'Garden'};
  const child = {...parent, id: 'child', title: 'Inspect soil', delegated: true};
  const unfiled = {...child, id: 'unfiled', project: null};
  const rows = [child, unfiled, parent];
  const hidden = groupSessions(rows, [], null);
  assert.deepEqual(hidden.projects.get('Garden'), [parent]);
  assert.deepEqual(hidden.recent, []);
  assert.deepEqual(rows.filter(row => showSession(row, new Set([unfiled.id]), false)).map(sessionTitle),
    ['Inspect soil', parent.title]);
  assert.equal(sessionDestination(sessionSections(hidden, false, new Map(), parent.id), parent.id, 'session.previous'), undefined);
  const shown = groupSessions(rows, [], null, true);
  assert.deepEqual(shown.projects.get('Garden'), [child, parent]);
  assert.deepEqual(shown.recent, [unfiled]);
  assert.deepEqual(rows.filter(row => showSession(row, null, true)), rows);
  assert.deepEqual(groupSessions(rows, ['soil'], null, true).projects.get('Garden'), [child]);
  assert.deepEqual(groupSessions(rows, [], new Set([child.id])).pinned, [child]);
});

test('project activity follows matching pins and visible members, independent of row order', () => {
  const pin = {...row, id: 'pin', title: 'Soil', project: ' Garden ', delegated: true, done: true};
  const child = {...row, id: 'child', title: 'Water', project: 'Garden', delegated: true, working: true};
  const waiting = {...row, project: 'Garden', waiting: true, working: true, done: true};
  const pins = new Set([pin.id]);
  const project = (rows: SessionRow[], show = false, terms: string[] = []) => {
    const groups = groupSessions(rows, terms, pins, show);
    return sessionSections(groups, !!terms.length, new Map(), null).projects[0];
  };
  assert.deepEqual(project([child]), {project: 'Garden', rows: [], active: false, open: false});
  assert.equal(project([waiting]).activity, undefined);
  assert.equal(project([child, pin, waiting]).activity, 'Done');
  assert.equal(project([pin, child], true).activity, 'Running');
  assert.equal(project([child, pin], true).activity, 'Running');
  assert.equal(project([child, pin, waiting], true, ['example']).activity, undefined);

  const onlyPin = groupSessions([pin, child], ['soil'], pins);
  onlyPin.projects.set('Garden', []);
  assert.deepEqual(sessionSections(onlyPin, true, new Map(), null).projects,
    [{project: 'Garden', rows: [], active: false, open: true, activity: 'Done'}]);
});

test('project activity follows a move and clears when the completed session is opened', async () => {
  const garden = {...row, id: 'garden', project: 'Garden'};
  let task = {...row, project: 'Garden', bound: true, working: true};
  const catalog = createSessionCatalog(async () => [garden, task]);
  const activity = () => {
    const {rows, selectedId} = catalog.getSnapshot();
    return sessionSections(groupSessions(rows, [], null), false, new Map(), selectedId ?? null)
      .projects.map(p => [p.project, p.activity]);
  };
  await catalog.refresh();
  assert.deepEqual(activity(), [['Garden', 'Running']]);
  task = {...task, project: 'Park', working: false};
  await catalog.refresh();
  assert.deepEqual(activity(), [['Garden', undefined], ['Park', 'Done']]);
  catalog.selectSession(task.id);
  assert.deepEqual(activity(), [['Garden', undefined], ['Park', undefined]]);
});

test('matching session IDs open both projects and next project steps from the first match', () => {
  const rows = ['A', 'B', 'C'].map(project => ({...row, project, id: project === 'B' ? 'b' : 'same'}));
  const sections = sessionSections(groupSessions(rows, [], null), false, new Map(), 'same', 'C');
  assert.deepEqual(sections.projects.map(p => [p.active, p.open]), [[true, true], [false, false], [true, true]]);
  assert.equal(sessionDestination(sections, 'same', 'project.next'), 'b');
});

test('selecting a project opens it unless collapsed explicitly, and search still exposes matches', () => {
  const session = {...row, project: 'Garden'};
  const groups = groupSessions([session], [], null);
  const expanded = new Map<string, boolean>();
  const selected = (searching = false) => sessionSections(groups, searching, expanded, null, 'Garden').projects[0];
  assert.deepEqual(selected(), {project: 'Garden', rows: [session], active: true, open: true});
  expanded.set('Garden', false);
  assert.equal(selected().open, false);
  assert.equal(selected().active, true);
  assert.equal(selected(true).open, true);
});

test('previous session wraps from the first pin to recents in displayed order', () => {
  const station = {...row, id: 'station'};
  const orchard = {...row, id: 'orchard'};
  const groups = groupSessions([station, orchard], [], new Set([orchard.id]));
  const expanded = new Map();
  assert.equal(sessionDestination(sessionSections(groups, false, expanded, orchard.id), orchard.id, 'session.previous'), station.id);
  assert.equal(sessionDestination(sessionSections(groups, false, expanded, station.id), station.id, 'session.previous'), orchard.id);
});

test('previous session skips collapsed projects but includes their matches during search', () => {
  const pin = {...row, id: 'pin', title: 'Orchard plans'};
  const shown = {...row, id: 'shown', title: 'Orchard estimates', project: 'A'};
  const hidden = {...row, id: 'hidden', title: 'Orchard expenses', project: 'B'};
  const recent = {...row, id: 'recent', title: 'Station plans'};
  const rows = [recent, shown, hidden, pin];
  const pins = new Set([pin.id]);
  const expanded = new Map([['A', true], ['B', false]]);
  const visible = sessionSections(groupSessions(rows, [], pins), false, expanded, recent.id);
  assert.equal(sessionDestination(visible, recent.id, 'session.previous'), shown.id);
  assert.equal(sessionDestination(visible, shown.id, 'session.previous'), pin.id);

  const filtered = sessionSections(groupSessions(rows, ['orchard'], pins), true, expanded, pin.id);
  assert.equal(sessionDestination(filtered, pin.id, 'session.previous'), hidden.id);
  assert.equal(sessionDestination(filtered, recent.id, 'session.previous'), hidden.id);

  const oneMatch = sessionSections(groupSessions(rows, ['station'], pins), true, expanded, recent.id);
  assert.equal(sessionDestination(oneMatch, recent.id, 'session.previous'), undefined);
  const noMatches = sessionSections(groupSessions(rows, ['no match'], pins), true, expanded, recent.id);
  assert.equal(sessionDestination(noMatches, recent.id, 'session.previous'), undefined);
});

test('changes during a history read coalesce into one trailing read', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  let resolveFirst!: (rows: SessionRow[]) => void;
  const first = new Promise<SessionRow[]>(resolve => { resolveFirst = resolve; });
  let calls = 0;
  const loader = createSessionCatalog(() => ++calls === 1 ? first : Promise.resolve([row]));

  const initial = loader.refresh();
  await Promise.resolve();
  loader.invalidate();
  loader.invalidate();
  t.mock.timers.tick(500);
  loader.invalidate();
  t.mock.timers.tick(500);
  assert.equal(calls, 1);

  resolveFirst([]);
  await initial;
  assert.equal(calls, 2);
  assert.deepEqual(loader.getSnapshot().history, {status: 'ready', rows: [row]});
});

test('a failed history read can be retried to recover the session list', async () => {
  let fail = true;
  const loader = createSessionCatalog(async () => {
    if (fail) throw new Error('History unavailable');
    return [row];
  });

  const states: HistoryState[] = [loader.getSnapshot().history];
  loader.subscribe(() => states.push(loader.getSnapshot().history));
  await loader.refresh();
  assert.deepEqual(states.splice(0), [{ status: 'loading' }, { status: 'error', detail: 'History unavailable' }]);

  fail = false;
  const retry = loader.refresh();
  assert.deepEqual(states.at(-1), { status: 'loading' });
  await retry;
  assert.deepEqual(states.at(-1), { status: 'ready', rows: [row] });
});

test('a background read failure leaves the last usable session rows available', async () => {
  let fail = false;
  const loader = createSessionCatalog(async () => {
    if (fail) throw new Error('History unavailable');
    return [row];
  });
  await loader.refresh();

  fail = true;
  const refresh = loader.refresh({background: true});
  assert.deepEqual(loader.getSnapshot().history, { status: 'ready', rows: [row] });
  await refresh;
  assert.deepEqual(loader.getSnapshot().history, { status: 'error', detail: 'History unavailable', rows: [row] });
});

test('a deleted session does not return when a history request settles later or a reread fails', async () => {
  let response = Promise.resolve([row]);
  const loader = createSessionCatalog(() => response);
  await loader.refresh();
  response = setImmediate([row]);
  const stale = loader.refresh({background: true});
  await Promise.resolve();
  loader.remove(row.id);
  await stale;
  assert.deepEqual(loader.getSnapshot().history, {status: 'ready', rows: []});
  response = Promise.reject(new Error('History unavailable'));
  await loader.refresh({background: true});
  assert.deepEqual(loader.getSnapshot().history, {status: 'error', detail: 'History unavailable', rows: []});
});

test('only unseen completions get a done marker until the session is opened', async () => {
  const selected = {...row, id: 'selected', bound: true, working: true};
  const background = {...selected, id: 'background'};
  const old = {...row, id: 'old'};
  const quick = {...background, id: 'quick', working: false};
  const dropped = {...background, id: 'dropped'};
  let response = [selected, background, old, quick, dropped];
  const loader = createSessionCatalog(async () => response);
  const done = () => loader.getSnapshot().rows.filter(session => session.done).map(session => session.id);

  loader.selectSession(selected.id);
  await loader.refresh();
  assert.deepEqual(done(), []);
  response = response.map(session => session.id === old.id ? session
    : {...session, working: false, bound: session.id !== dropped.id, updated: 1});
  await loader.refresh({background: true});
  assert.deepEqual(done(), [background.id, quick.id]);
  loader.selectSession(background.id);
  assert.deepEqual(done(), [quick.id]);
  await loader.refresh({background: true});
  assert.deepEqual(done(), [quick.id]);
});

test('project changes update the active session before refresh and survive a late history read', async () => {
  const active = {...row, project: 'Garden'};
  const other = {...row, id: 'other', project: 'Station'};
  const loader = createSessionCatalog(() => setImmediate([active, other]));
  await loader.refresh();
  loader.selectSession(active.id);
  const stale = loader.refresh();
  await Promise.resolve();
  loader.projectChanged('Garden', 'Park');
  assert.equal(loader.getSnapshot().active?.project, 'Park');
  await stale;
  assert.equal(loader.getRow(active.id)?.project, 'Park');
  loader.projectChanged('Park');
  assert.equal(loader.getSnapshot().active?.project, null);
  assert.equal(loader.getRow(other.id), other);
});

test('a created session survives delayed listings and yields to its first authoritative row', async () => {
  const draft = {...row, title: 'New session', project: 'Garden'};
  const other = {...row, id: 'other', delegated: true};
  let response: SessionRow[] = [other];
  const loader = createSessionCatalog(async () => response);
  loader.setCreated(draft);
  assert.equal(loader.getRow(null), undefined);
  assert.equal(loader.getRow(row.id), draft);
  assert.deepEqual(loader.getSnapshot().historyRows, []);
  await loader.refresh();
  assert.equal(loader.getSnapshot().hasDelegated, true);
  assert.deepEqual(loader.getSnapshot().rows, [draft, other]);
  loader.projectChanged('Garden', 'Park');
  assert.equal(loader.getRow(row.id)?.project, 'Park');
  loader.projectChanged('Park');
  assert.equal(loader.getRow(row.id)?.project, null);
  response = [row];
  await loader.refresh();
  assert.equal(loader.getSnapshot().hasDelegated, false);
  assert.equal(loader.getSnapshot().rows, loader.getSnapshot().historyRows);
  assert.equal(loader.getRow(row.id), row);
  response = [];
  await loader.refresh();
  assert.equal(loader.getRow(row.id), undefined);
  assert.deepEqual(loader.getSnapshot().rows, []);
});

test('only a confirmed disappearance of the listed selection signals removal', async () => {
  let response = Promise.resolve([row]);
  const loader = createSessionCatalog(() => response);
  const removed: string[] = [];
  const stop = loader.onRemoved(id => removed.push(id));
  const stopSelecting = loader.subscribe(() => {
    if (loader.getRow(row.id)) loader.selectSession(row.id);
  });
  await loader.refresh();
  stopSelecting();
  response = Promise.reject(new Error('unavailable'));
  await loader.refresh();
  assert.deepEqual(removed, []);
  response = Promise.resolve([]);
  await loader.refresh();
  await loader.refresh();
  assert.deepEqual(removed, [row.id]);
  loader.setCreated(row);
  response = setImmediate([row]);
  const stale = loader.refresh();
  await Promise.resolve();
  loader.remove(row.id);
  await stale;
  assert.equal(loader.getRow(row.id), undefined);
  assert.deepEqual(removed, [row.id]);
  stop();
  await loader.refresh();
  response = Promise.resolve([]);
  await loader.refresh();
  assert.deepEqual(removed, [row.id]);
});

test('history reuses snapshots and row selections until data changes and ignores cancelled reads', async () => {
  let response = Promise.resolve([row]);
  const loader = createSessionCatalog(() => response);
  let updates = 0;
  const stop = loader.subscribe(() => { updates++; });
  await loader.refresh();
  const first = loader.getSnapshot();
  response = Promise.resolve([{...row}]);
  await loader.refresh();
  assert.equal(loader.getSnapshot(), first);
  assert.equal(updates, 1);
  response = setImmediate([]);
  const stale = loader.refresh();
  await Promise.resolve();
  loader.cancel();
  await stale;
  assert.equal(loader.getSnapshot(), first);
  stop();
  response = Promise.resolve([{...row}, {...row, id: 'other'}]);
  await loader.refresh();
  assert.equal(loader.getRow(row.id), row);
  assert.notEqual(loader.getSnapshot(), first);
  assert.equal(updates, 1);
});

test('the active row, project and navigation token stay coherent across draft claims and reselection', async () => {
  const history = createSessionCatalog(async () => [{...row, done: true}]);
  assert.equal(history.getSnapshot().selectedId, undefined);
  history.claimDraft();
  await history.refresh();
  assert.equal(history.getSnapshot().selectedId, null);
  history.selectSession(null, 'Garden');
  history.projectChanged('Garden', 'Park');
  assert.equal(history.getSnapshot().newProject, 'Park');
  history.selectSession(row.id);
  const chosen = history.getSnapshot();
  assert.equal(chosen.active, chosen.rows[0]);
  assert.equal(chosen.active?.done, false);
  assert.equal(chosen.newProject, undefined);
  assert.equal(history.selection.current, row.id);
  const token = history.navigation.current;
  history.claimDraft();
  history.selectSession(row.id);
  assert.equal(history.getSnapshot(), chosen);
  assert.ok(history.navigation.current > token);
});

test('a queued refresh confirms removal before selection changes', async () => {
  let response = Promise.resolve([row]);
  const loader = createSessionCatalog(() => response);
  await loader.refresh();
  loader.selectSession(row.id);
  const removed: string[] = [];
  loader.onRemoved(id => removed.push(id));
  response = setImmediate([]);
  const first = loader.refresh();
  await Promise.resolve();
  response = Promise.resolve([row]);
  await loader.refresh();
  await first;
  assert.deepEqual(removed, []);
  assert.equal(loader.getSnapshot().active?.id, row.id);
});

test('a coalesced invalidation confirms removal once even during sustained changes', async t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  let reads = 0;
  const catalog = createSessionCatalog(async () => {
    if (++reads === 1) return [row];
    if (reads < 5) catalog.invalidate();
    return [];
  });
  await catalog.refresh();
  catalog.selectSession(row.id);
  const removed: number[] = [];
  catalog.onRemoved(() => removed.push(reads));
  await catalog.refresh();
  assert.deepEqual(removed, [3]);
  catalog.cancel();
});

test('history snapshots retain their own listing across refresh, selection, project changes and removals', async () => {
  const listed = {...row, project: 'Garden'};
  const draft = {...row, id: 'created', delegated: true};
  let response: SessionRow[] | undefined = [listed];
  const catalog = createSessionCatalog(async () => {
    if (!response) throw new Error('offline');
    return response;
  });
  const initial = catalog.getSnapshot();
  catalog.setCreated(draft);
  assert.equal(catalog.getSnapshot().listed, initial.listed);
  await catalog.refresh();
  const first = catalog.getSnapshot();
  assert.equal(initial.listed.size, 0);
  assert.equal(first.listed.get(row.id), listed);
  assert.equal(first.listed.has(draft.id), false);
  assert.equal(catalog.getRow(draft.id), draft);
  assert.deepEqual(first.rows, [draft, listed]);
  catalog.selectSession(row.id);
  assert.equal(catalog.getSnapshot().listed, first.listed);
  response = [{...listed}];
  await catalog.refresh();
  assert.equal(catalog.getSnapshot().listed, first.listed);
  response = undefined;
  await catalog.refresh({background: true});
  assert.equal(catalog.getSnapshot().history.status, 'error');
  assert.equal(catalog.getSnapshot().listed, first.listed);
  catalog.projectChanged('Garden', 'Park');
  const renamed = catalog.getSnapshot();
  assert.notEqual(renamed.listed, first.listed);
  assert.equal(renamed.listed.get(row.id)?.project, 'Park');
  assert.equal(first.listed.get(row.id)?.project, 'Garden');
  catalog.remove(row.id);
  assert.equal(catalog.getSnapshot().listed.size, 0);
  assert.equal(renamed.listed.get(row.id), renamed.historyRows[0]);
  const savedDraft = {...draft, title: 'Saved'};
  response = [savedDraft];
  await catalog.refresh();
  assert.equal(catalog.getSnapshot().listed.get(draft.id), savedDraft);
  assert.equal(catalog.getRow(draft.id), savedDraft);
  assert.equal(first.listed.has(draft.id), false);
});

test('the history listing preserves original order and uses the final row for duplicate IDs', async () => {
  const duplicate = {...row, title: 'Last', delegated: true};
  const catalog = createSessionCatalog(async () => [row, duplicate]);
  await catalog.refresh();
  const first = catalog.getSnapshot();
  assert.deepEqual(first.historyRows, [row, duplicate]);
  assert.equal(first.listed.size, 1);
  assert.equal(first.listed.get(row.id), duplicate);
  assert.equal(catalog.getRow(row.id), duplicate);
  catalog.remove(row.id);
  assert.equal(catalog.getSnapshot().listed.size, 0);
  assert.equal(first.listed.get(row.id), duplicate);
});
