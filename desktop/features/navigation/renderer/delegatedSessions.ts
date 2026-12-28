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

export interface SidebarSession<T> {
  row: SessionRow;
  depth: number;
  children: readonly T[];
  open: boolean | undefined;
  counts: DelegatedCounts;
  urgency: SessionUrgency | undefined;
  showDelegatedCaption: boolean;
  pinned: boolean | undefined;
}

export function indentDelegatedChildren(depth: number) {
  return depth < MAX_DELEGATED_DEPTH;
}

interface DelegatedBranch {
  children: SessionRow[];
  counts?: DelegatedCounts;
}

const emptyCounts: DelegatedCounts = {total: 0, waiting: 0, working: 0, done: 0};

export function compareDelegatedChildren(a: SessionRow, b: SessionRow): number {
  return (a.created ?? a.updated) - (b.created ?? b.updated) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
}

export function rowUrgency(row: SessionRow, hidden?: DelegatedCounts): SessionUrgency | undefined {
  if (row.waiting || hidden?.waiting) return 'Needs you';
  if (row.working || hidden?.working) return 'Running';
  if (row.done || hidden?.done) return 'Done';
  return undefined;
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

export function indexDelegatedSessions(allRows: readonly SessionRow[], byId: ReadonlyMap<string, SessionRow>) {
  const unresolved = new Map<string, string | null>();
  for (const row of byId.values()) {
    const parent = row.delegated && row.parent;
    if (parent) unresolved.set(row.id, parent);
  }
  const path: string[] = [];
  for (let id of unresolved.keys()) {
    let parent = unresolved.get(id);
    while (parent) {
      path.push(id);
      unresolved.set(id, null);
      id = parent;
      parent = unresolved.get(id);
    }
    if (parent === undefined) {
      for (const ancestor of path) unresolved.delete(ancestor);
    }
    path.length = 0;
  }

  const parentOf = new Map<string, string>();
  const branches = new Map<string, DelegatedBranch>();
  for (const row of allRows) {
    const parentId = row.delegated && row.parent;
    if (!parentId || unresolved.has(parentId)) continue;
    const parent = byId.get(parentId);
    if (!parent || parent.project !== row.project || parent.node !== row.node) continue;
    if (byId.size !== allRows.length && byId.get(row.id) !== row) {
      let cursor: SessionRow | undefined = parent;
      while (cursor && cursor.id !== row.id) {
        cursor = cursor.delegated && cursor.parent ? byId.get(cursor.parent) : undefined;
      }
      if (cursor) continue;
    }
    parentOf.set(row.id, parentId);
    let branch = branches.get(parentId);
    if (!branch) branches.set(parentId, branch = {children: []});
    branch.children.push(row);
  }

  function summarize(branch: DelegatedBranch) {
    if (branch.counts) return;
    branch.children.sort(compareDelegatedChildren);
    const counts = {...emptyCounts};
    for (const child of branch.children) {
      const sub = branches.get(child.id);
      if (sub) summarize(sub);
      const subCounts = sub?.counts ?? emptyCounts;
      counts.total += 1 + subCounts.total;
      const status = rowUrgency(child) ?? (child.completed ? 'Done' : undefined);
      counts.waiting += Number(status === 'Needs you') + subCounts.waiting;
      counts.working += Number(status === 'Running') + subCounts.working;
      counts.done += Number(status === 'Done') + subCounts.done;
    }
    branch.counts = counts;
  }

  for (const branch of branches.values()) summarize(branch);
  return {parentOf, branches};
}

export function sidebarSections<T>(
  sections: SessionSections,
  index: ReturnType<typeof indexDelegatedSessions> | undefined,
  pins: ReadonlySet<string> | null,
  {showDelegated, showProjects, searching, expanded}: {
    showDelegated: boolean; showProjects: boolean; searching: boolean; expanded?: ReadonlyMap<string, boolean>;
  },
  render: (item: SidebarSession<T>) => T,
) {
  const order: string[] = [];
  const tree = expanded && showDelegated ? index : undefined;
  const matched = tree && searching ? new Set<string>() : undefined;
  if (matched) {
    for (const row of sections.pinned) matched.add(row.id);
    for (const project of sections.projects) for (const row of project.rows) matched.add(row.id);
    for (const row of sections.recent) matched.add(row.id);
  }

  const noChildren: readonly T[] = [];
  function visibleChild(row: SessionRow) {
    return !pins?.has(row.id) && (!matched || matched.has(row.id));
  }

  function display(row: SessionRow, depth: number): T {
    order.push(row.id);
    const branch = expanded || !showDelegated ? index?.branches.get(row.id) : undefined;
    const counts = branch?.counts ?? emptyCounts;
    const direct = tree && branch?.children;
    const open = expanded && direct?.some(visibleChild)
      ? isDelegatedExpanded(row.id, counts, expanded, searching) : undefined;
    let children = noChildren;
    if (open && direct) {
      const rendered: T[] = [];
      for (const child of direct) {
        if (visibleChild(child)) rendered.push(display(child, depth + 1));
      }
      children = rendered;
    }
    return render({
      row, depth, open, counts, children,
      urgency: rowUrgency(row, open ? undefined : counts),
      showDelegatedCaption: row.delegated === true && depth === 0,
      pinned: pins?.has(row.id),
    });
  }

  function roots(rows: SessionRow[]) {
    const nodes: T[] = [];
    for (const row of rows) {
      const parent = tree?.parentOf.get(row.id);
      if (parent === undefined || (matched && !matched.has(parent))) nodes.push(display(row, 0));
    }
    return nodes;
  }

  return {
    pinned: sections.pinned.map(row => display(row, 0)),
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
