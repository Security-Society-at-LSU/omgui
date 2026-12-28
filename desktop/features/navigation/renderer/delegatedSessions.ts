import type {SessionRow} from '../../../app/shared/api';
import type {SessionSections} from '../../sessions/renderer/api';

export const MAX_DELEGATED_DEPTH = 3;
const DELEGATED_EXPANDED_KEY = 'omgui.sidebar.delegatedExpanded';

export type SessionUrgency = 'Needs you' | 'Running' | 'Done';

export interface DelegatedCounts {
  total: number;
  waiting: number;
  working: number;
  done: number;
}

export interface SessionTreeNode {
  row: SessionRow;
  depth: number;
  indentDepth: number;
  children: SessionTreeNode[];
  open: boolean | undefined;
  counts: DelegatedCounts;
  childUrgency: SessionUrgency | undefined;
  isOrphan: boolean;
  isPinned: boolean;
}

interface DelegatedIndex {
  parentOf: Map<string, string>;
  childrenByParent: Map<string, SessionRow[]>;
  countsByParent: Map<string, DelegatedCounts>;
  urgencyByParent: Map<string, SessionUrgency | undefined>;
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
  const childrenByParent = new Map<string, SessionRow[]>();
  for (const row of allRows) {
    if (!hasAcyclicParent(row, byId)) continue;
    const parent = row.parent!;
    if (!pins?.has(row.id)) parentOf.set(row.id, parent);
    let list = childrenByParent.get(parent);
    if (!list) childrenByParent.set(parent, list = []);
    list.push(row);
  }

  for (const list of childrenByParent.values()) list.sort(compareDelegatedChildren);

  const countsByParent = new Map<string, DelegatedCounts>();
  const urgencyByParent = new Map<string, SessionUrgency | undefined>();

  function summarize(parentId: string): [DelegatedCounts, SessionUrgency | undefined] {
    const cached = countsByParent.get(parentId);
    if (cached) return [cached, urgencyByParent.get(parentId)];
    const direct = childrenByParent.get(parentId);
    if (!direct?.length) {
      countsByParent.set(parentId, emptyCounts);
      urgencyByParent.set(parentId, undefined);
      return [emptyCounts, undefined];
    }
    const counts: DelegatedCounts = {total: 0, waiting: 0, working: 0, done: 0};
    let urgency: SessionUrgency | undefined;
    for (const child of direct) {
      const [subCounts, subUrgency] = summarize(child.id);
      counts.total += 1 + subCounts.total;
      const status = rowUrgency(child) ?? (child.completed ? 'Done' : undefined);
      counts.waiting += Number(status === 'Needs you') + subCounts.waiting;
      counts.working += Number(status === 'Running') + subCounts.working;
      counts.done += Number(status === 'Done') + subCounts.done;
      urgency = mostUrgent(urgency, mostUrgent(status, subUrgency));
    }
    countsByParent.set(parentId, counts);
    urgencyByParent.set(parentId, urgency);
    return [counts, urgency];
  }

  for (const parentId of childrenByParent.keys()) summarize(parentId);

  return {parentOf, childrenByParent, countsByParent, urgencyByParent};
}

export function sidebarSections(
  sections: SessionSections,
  index: DelegatedIndex | undefined,
  pins: ReadonlySet<string> | null,
  {showDelegated, showProjects, searching, expanded}: {
    showDelegated: boolean; showProjects: boolean; searching: boolean; expanded?: ReadonlyMap<string, boolean>;
  },
) {
  const order: string[] = [];
  const matched = index && expanded ? new Set<string>() : undefined;
  if (matched) {
    for (const row of sections.pinned) matched.add(row.id);
    for (const project of sections.projects) for (const row of project.rows) matched.add(row.id);
    for (const row of sections.recent) matched.add(row.id);
  }

  function buildNode(row: SessionRow, depth: number): SessionTreeNode {
    order.push(row.id);
    const isPinned = pins?.has(row.id) === true;
    const direct = matched && showDelegated ? index?.childrenByParent.get(row.id) : undefined;
    const children = direct?.filter(child => matched?.has(child.id) && !pins?.has(child.id)) ?? [];
    const summaries = expanded !== undefined || !showDelegated ? index : undefined;
    const counts = summaries?.countsByParent.get(row.id) ?? emptyCounts;
    const open = children.length && expanded ? isDelegatedExpanded(row.id, counts, expanded, searching) : undefined;
    return {
      row,
      depth,
      indentDepth: Math.min(depth, MAX_DELEGATED_DEPTH),
      open,
      children: open ? children.map(child => buildNode(child, depth + 1)) : [],
      counts,
      childUrgency: summaries?.urgencyByParent.get(row.id),
      isOrphan: depth === 0 && row.delegated === true && !isPinned,
      isPinned,
    };
  }

  function roots(rows: SessionRow[]) {
    const nodes: SessionTreeNode[] = [];
    for (const row of rows) {
      const parent = matched && index?.parentOf.get(row.id);
      if (parent === undefined || !matched?.has(parent)) nodes.push(buildNode(row, 0));
    }
    return nodes;
  }

  return {
    pinned: roots(sections.pinned),
    projects: showProjects ? sections.projects.map(group => ({...group, nodes: group.open ? roots(group.rows) : []})) : [],
    recent: roots(sections.recent),
    order,
  };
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
