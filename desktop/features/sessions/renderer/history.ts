import {createSubscriptions} from '../../../ui/subscriptions';
import type {HistoryState, SessionSections, SessionGroups} from './api';
import type {SessionRow} from '../../../app/shared/api';
import {sessionTitle} from '../shared/api';

export function showSession(row: SessionRow, pins: ReadonlySet<string> | null, showDelegated: boolean) {
  return showDelegated || !row.delegated || pins?.has(row.id) === true;
}

export function groupSessions(rows: SessionRow[], terms: string[], pins: ReadonlySet<string> | null, showDelegated = false): SessionGroups {
  const projects = new Map<string, SessionRow[]>();
  const pinned: SessionRow[] = [];
  const recent: SessionRow[] = [];
  for (const row of rows) {
    const project = row.project?.trim();
    if (terms.length) {
      const haystack = `${sessionTitle(row)} ${project ?? ''} ${row.harness ?? ''}`.toLocaleLowerCase();
      if (!terms.every(term => haystack.includes(term))) continue;
    }
    if (pins?.has(row.id)) pinned.push(row);
    else if (project) {
      let group = projects.get(project);
      if (!group) projects.set(project, group = []);
      if (showSession(row, pins, showDelegated)) group.push(row);
    } else if (showSession(row, pins, showDelegated)) recent.push(row);
  }
  return {pinned, projects, recent};
}

export function sessionSections(
  {pinned, projects, recent}: SessionGroups,
  searching: boolean,
  expanded: ReadonlyMap<string, boolean>,
  selection: string | null,
  selectedProject?: string,
): SessionSections {
  const activity = new Map<string, 'Running' | 'Done'>();
  function include(row: SessionRow, project = row.project?.trim()) {
    if (!project || row.waiting) return;
    if (row.working) activity.set(project, 'Running');
    else if (row.done && !activity.has(project)) activity.set(project, 'Done');
  }
  if (projects.size) for (const row of pinned) include(row);

  return {
    pinned,
    projects: Array.from(projects, ([project, rows]) => {
      const active = project === selectedProject || rows.some(row => row.id === selection);
      for (const row of rows) include(row, project);
      const status = activity.get(project);
      return {project, rows, active, open: searching || (expanded.get(project) ?? active), ...(status && {activity: status})};
    }),
    recent,
  };
}

const historyCoalesceMs = 250;

function sameRow(before: SessionRow, after: SessionRow, done: boolean | undefined) {
  return before.id === after.id && before.title === after.title && before.project === after.project
    && before.harness === after.harness && before.node === after.node && before.waiting === after.waiting
    && before.working === after.working && before.done === done && before.bound === after.bound
    && before.delegated === after.delegated && before.parent === after.parent && before.created === after.created
    && before.completed === after.completed && before.updated === after.updated;
}

interface HistorySnapshot {
  selectedId?: string | null;
  newProject?: string;
  active?: SessionRow;
  history: HistoryState;
  historyRows: SessionRow[];
  rows: SessionRow[];
  hasDelegated: boolean;
}

export function createSessionCatalog(listSessions: () => Promise<SessionRow[]>) {
  const {subscribe, notify} = createSubscriptions();
  const removed = new Set<(id: string) => void>();
  const empty: SessionRow[] = [];
  const listed = new Map<string, SessionRow>();
  let snapshot: HistorySnapshot = {history: {status: 'loading'}, historyRows: empty, rows: empty, hasDelegated: false};
  let created: SessionRow | undefined;
  const navigation = {current: 0};
  const selection = {get current() { return snapshot.selectedId ?? null; }};
  const getRow = (id?: string | null) => id == null ? undefined : created?.id === id ? created : listed.get(id);
  let generation = 0;
  let task: Promise<void> | undefined;
  let pending = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function publish(history: HistoryState, {selectedId, newProject}: Pick<HistorySnapshot, 'selectedId' | 'newProject'> = snapshot) {
    const historyRows = history.status === 'loading' ? empty : history.rows ?? empty;
    if (historyRows !== snapshot.historyRows) {
      listed.clear();
      for (const row of historyRows) listed.set(row.id, row);
      if (created && listed.has(created.id)) created = undefined;
    }
    const rows = !created ? historyRows
      : snapshot.historyRows === historyRows && snapshot.rows[0] === created ? snapshot.rows : [created, ...historyRows];
    const hasDelegated = rows === snapshot.rows ? snapshot.hasDelegated : rows.some(row => row.delegated);
    snapshot = {history, historyRows, rows, hasDelegated, selectedId, newProject, active: getRow(selectedId)};
    notify();
  }

  function setCreated(row: SessionRow | undefined) {
    const next = row && !listed.has(row.id) ? row : undefined;
    if (next === created) return;
    created = next;
    publish(snapshot.history);
  }

  function projectChanged(project: string, renamedTo?: string) {
    if (renamedTo === project) return;
    generation++;
    const update = (row: SessionRow) => row.project?.trim() === project ? {...row, project: renamedTo ?? null} : row;
    if (created) created = update(created);
    const {history, newProject} = snapshot;
    const target = {...snapshot, newProject: newProject === project ? renamedTo : newProject};
    if (history.status === 'loading' || !history.rows) publish(history, target);
    else updateRows(history.rows.map(update), target);
  }

  function updateRows(rows: SessionRow[], target = snapshot) {
    const {history} = snapshot;
    publish(history.status === 'error' ? {...history, rows} : {status: 'ready', rows}, target);
  }

  function selectSession(selectedId: string | null, newProject?: string) {
    navigation.current++;
    const target = {...snapshot, selectedId, newProject};
    if (selectedId !== null && listed.get(selectedId)?.done) {
      updateRows(snapshot.historyRows.map(row => row.id === selectedId ? {...row, done: false} : row), target);
    } else if (selectedId !== snapshot.selectedId || newProject !== snapshot.newProject) {
      publish(snapshot.history, target);
    }
  }

  function claimDraft() {
    if (snapshot.selectedId === undefined) publish(snapshot.history, {selectedId: null});
  }

  function remove(id: string) {
    generation++;
    if (created?.id === id) setCreated(undefined);
    else if (listed.has(id)) updateRows(snapshot.historyRows.filter(row => row.id !== id));
  }

  function refresh({background = false} = {}) {
    clearTimeout(timer);
    timer = undefined;
    const {history} = snapshot;
    if (!background && history.status === 'error' && !history.rows) publish({status: 'loading'});
    pending = true;
    return task ??= Promise.resolve().then(drain);
  }

  function invalidate() {
    if (!task && snapshot.history.status === 'loading') return void refresh({background: true});
    if (timer !== undefined) return;
    timer = setTimeout(() => { void refresh({background: true}); }, historyCoalesceMs);
  }

  function reconcile(next: SessionRow[]) {
    const {historyRows: rows} = snapshot;
    if (!rows.length) return next.length ? next : rows;
    let merged: SessionRow[] | undefined;
    for (let index = 0; index < next.length; index++) {
      const row = next[index];
      const before = listed.get(row.id);
      const completed = row.id !== selection.current && row.bound && !row.working && before
        && (before.done || before.working || row.updated > before.updated);
      const done = completed ? true : row.done;
      const retained = before && sameRow(before, row, done) ? before
        : done === row.done ? row : {...row, done};
      if (!merged && rows[index] !== retained) merged = rows.slice(0, index);
      merged?.push(retained);
    }
    return merged ?? (rows.length === next.length ? rows : rows.slice(0, next.length));
  }

  async function drain() {
    let confirming: string | null = null;
    try {
      while (pending) {
        pending = false;
        const request = generation;
        let next: SessionRow[];
        try {
          next = await listSessions();
        } catch (error) {
          if (request !== generation) continue;
          const {history} = snapshot;
          const detail = error instanceof Error ? error.message : '';
          if (history.status === 'error' && history.detail === detail) continue;
          const rows = history.status === 'loading' ? undefined : history.rows;
          publish(rows ? {status: 'error', detail, rows} : {status: 'error', detail});
          continue;
        }
        if (request !== generation) continue;
        const previous = selection.current !== null && listed.has(selection.current) ? selection.current : null;
        if (previous && previous !== confirming && (pending || timer !== undefined) && !next.some(row => row.id === previous)) {
          confirming = previous;
          void refresh({background: true});
          continue;
        }
        confirming = null;
        const rows = reconcile(next);
        if (snapshot.history.status === 'ready' && snapshot.historyRows === rows) continue;
        publish({status: 'ready', rows});
        if (request === generation && previous !== null && selection.current === previous && !listed.has(previous)) {
          for (const listener of removed) listener(previous);
        }
      }
    } finally {
      task = undefined;
    }
  }

  function cancel() {
    clearTimeout(timer);
    timer = undefined;
    pending = false;
    generation++;
  }

  return {
    subscribe,
    getSnapshot: () => snapshot,
    getRow, selection, navigation, claimDraft,
    onRemoved(listener: (id: string) => void) {
      removed.add(listener);
      return () => { removed.delete(listener); };
    },
    refresh, invalidate, cancel, selectSession, remove, setCreated, projectChanged,
  };
}
