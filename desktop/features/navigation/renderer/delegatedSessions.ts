import type {SessionRow} from '../../../app/shared/api';

const MAX_DELEGATED_DEPTH = 3;
const DELEGATED_EXPANDED_KEY = 'omgui.sidebar.delegatedExpanded';

export type SessionUrgency = 'Needs you' | 'Running' | 'Done';

export interface DelegatedCounts {
  total: number;
  waiting: number;
  working: number;
  done: number;
}

interface DelegatedGroup {
  children: SessionRow[];
  counts: DelegatedCounts;
  urgency: SessionUrgency | undefined;
}

interface DelegatedIndex {
  parentOf: Map<string, string>;
  groups: Map<string, DelegatedGroup>;
}

const emptyCounts: DelegatedCounts = {total: 0, waiting: 0, working: 0, done: 0};

const urgencyRank: Record<SessionUrgency, number> = {
  Done: 1,
  Running: 2,
  'Needs you': 3,
};

export function compareDelegatedChildren(a: SessionRow, b: SessionRow): number {
  return (a.created ?? a.updated) - (b.created ?? b.updated) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
}

export function rowUrgency(row: SessionRow): SessionUrgency | undefined {
  if (row.waiting) return 'Needs you';
  if (row.working) return 'Running';
  if (row.done) return 'Done';
  return undefined;
}

export function mostUrgent(
  a: SessionUrgency | undefined,
  b: SessionUrgency | undefined,
): SessionUrgency | undefined {
  if (!a) return b;
  if (!b) return a;
  return urgencyRank[b] > urgencyRank[a] ? b : a;
}

export function formatDelegatedSummary(counts: DelegatedCounts): string {
  const parts = [`${counts.total} delegated`];
  if (counts.waiting > 0) parts.push(`${counts.waiting} needs you`);
  if (counts.working > 0) parts.push(`${counts.working} running`);
  if (counts.waiting === 0 && counts.working === 0 && counts.done > 0) {
    parts.push(`${counts.done} done`);
  }
  return parts.join(', ');
}

export function defaultDelegatedExpanded(counts: DelegatedCounts): boolean {
  return counts.waiting > 0 || counts.working > 0;
}

export function isDelegatedExpanded(
  parentId: string,
  counts: DelegatedCounts,
  persisted: ReadonlyMap<string, boolean>,
  searching: boolean,
): boolean {
  if (searching) return true;
  return persisted.get(parentId) ?? defaultDelegatedExpanded(counts);
}

function hasAcyclicParent(
  row: SessionRow,
  byId: ReadonlyMap<string, SessionRow>,
): boolean {
  if (!row.delegated || !row.parent) return false;
  const parent = byId.get(row.parent);
  if (!parent || parent.project !== row.project || parent.node !== row.node) return false;
  const visited = new Set([row.id]);
  let cursor: string | null | undefined = row.parent;
  while (cursor) {
    if (visited.has(cursor)) return false;
    visited.add(cursor);
    const current = byId.get(cursor);
    if (!current) return true;
    if (!current.delegated || !current.parent) return true;
    cursor = current.parent;
  }
  return true;
}

export function indexDelegatedSessions(
  allRows: readonly SessionRow[],
  pins: ReadonlySet<string> | null,
): DelegatedIndex {
  const byId = new Map<string, SessionRow>();
  for (const row of allRows) byId.set(row.id, row);

  const parentOf = new Map<string, string>();
  const groups = new Map<string, DelegatedGroup>();
  for (const row of allRows) {
    if (!hasAcyclicParent(row, byId)) continue;
    const parent = row.parent!;
    if (!pins?.has(row.id)) parentOf.set(row.id, parent);
    let group = groups.get(parent);
    if (!group) {
      group = {children: [], counts: {...emptyCounts}, urgency: undefined};
      groups.set(parent, group);
    }
    group.children.push(row);
  }

  function summarize(group: DelegatedGroup) {
    const {children, counts} = group;
    if (counts.total) return;
    children.sort(compareDelegatedChildren);
    for (const child of children) {
      const sub = groups.get(child.id);
      if (sub) summarize(sub);
      const nested = sub?.counts ?? emptyCounts;
      const status = rowUrgency(child) ?? (child.completed ? 'Done' : undefined);
      counts.total += 1 + nested.total;
      counts.waiting += Number(status === 'Needs you') + nested.waiting;
      counts.working += Number(status === 'Running') + nested.working;
      counts.done += Number(status === 'Done') + nested.done;
      group.urgency = mostUrgent(group.urgency, mostUrgent(status, sub?.urgency));
    }
    if (pins?.size) group.children = children.filter(child => !pins.has(child.id));
  }

  for (const group of groups.values()) summarize(group);
  return {parentOf, groups};
}

export function collectRenderedIds(
  pinned: readonly SessionRow[],
  projects: readonly {rows: readonly SessionRow[]}[],
  recent: readonly SessionRow[],
): Set<string> {
  const ids = new Set<string>();
  for (const row of pinned) ids.add(row.id);
  for (const group of projects) {
    for (const row of group.rows) ids.add(row.id);
  }
  for (const row of recent) ids.add(row.id);
  return ids;
}

export function sectionRoots(
  rows: readonly SessionRow[], index: DelegatedIndex, renderedIds?: ReadonlySet<string>,
) {
  return rows.filter(row => {
    const parent = index.parentOf.get(row.id);
    return parent === undefined || (renderedIds !== undefined && !renderedIds.has(parent));
  });
}

export function delegatedChildren(
  group: DelegatedGroup, showDelegated: boolean, renderedIds?: ReadonlySet<string>,
) {
  if (!showDelegated) return;
  return renderedIds ? group.children.filter(child => renderedIds.has(child.id)) : group.children;
}

export function showDelegatedCaption(row: SessionRow, depth: number) {
  return row.delegated === true && depth === 0;
}

export function indentDelegatedChildren(depth: number) {
  return depth < MAX_DELEGATED_DEPTH;
}

export function loadDelegatedExpanded(): Map<string, boolean> {
  try {
    const raw = window.localStorage.getItem(DELEGATED_EXPANDED_KEY);
    if (!raw) return new Map();
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return new Map();
    const map = new Map<string, boolean>();
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof value === 'boolean') map.set(key, value);
    }
    return map;
  } catch {
    return new Map();
  }
}

export function saveDelegatedExpanded(parentId: string, open: boolean): void {
  try {
    const next = loadDelegatedExpanded().set(parentId, open);
    window.localStorage.setItem(DELEGATED_EXPANDED_KEY, JSON.stringify(Object.fromEntries(next)));
  } catch {
  }
}
