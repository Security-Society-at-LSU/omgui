import {client} from './client';
import {compareActivityIds} from '../shared/sessionTimeline';
import type {ActivityRow, TimelineUpdate} from '../shared/api';
import {createSessionReaders, type Subscribe} from './sessionReaders';
import {buildActivityTree, type ActivityTree} from './sessionActivityTree';
import {summarizeActivity, type ActivitySummary} from './sessionTimelineMetrics';

export function applyTimelineUpdate(previous: readonly ActivityRow[] | undefined, update: TimelineUpdate): readonly ActivityRow[] {
  const {removed, reset} = update;
  const compare = (a: ActivityRow, b: ActivityRow) => compareActivityIds(a.id, b.id);
  const rows = update.rows.every((row, index, all) => index === 0 || compare(all[index - 1], row) <= 0)
    ? update.rows : [...update.rows].sort(compare);
  if (reset || !previous) return rows;
  if (!rows.length && !removed.length) return previous;
  const drops = removed.length ? new Set(removed) : undefined;
  const merged: ActivityRow[] = [];
  let index = 0;
  for (const row of previous) {
    while (index < rows.length && compareActivityIds(rows[index].id, row.id) < 0) merged.push(rows[index++]);
    if (rows[index]?.id === row.id) merged.push(rows[index++]);
    else if (!drops || (!drops.has(row.id) && !row.ancestors.some(id => drops.has(id)))) merged.push(row);
  }
  while (index < rows.length) merged.push(rows[index++]);
  return merged;
}

export interface TimelineView {
  projection?: ReturnType<typeof projectTimeline>;
  live?: boolean;
  harness?: string;
  error?: string;
}

function projectTimeline(rows: readonly ActivityRow[]) {
  let tree: ActivityTree | undefined;
  const summaries = new Map<string, ActivitySummary>();
  return {
    rows,
    get tree() { return tree ??= buildActivityTree(rows); },
    summary(harness: string) {
      const existing = summaries.get(harness);
      if (existing) return existing;
      const summary = summarizeActivity(rows, harness);
      summaries.set(harness, summary);
      return summary;
    },
  };
}

export const readTimeline = (id: string, revision: string | null) => client().sessionTimeline(id, revision);

export function createTimelineSessions(subscribe: Subscribe) {
  return createSessionReaders<TimelineView, TimelineUpdate>(subscribe, (next, view) => {
    const previous = view?.projection;
    const rows = applyTimelineUpdate(previous?.rows, next);
    if (rows === previous?.rows && view?.live === next.live && view?.harness === next.harness) return;
    const projection = previous?.rows === rows ? previous : projectTimeline(rows);
    return {projection, live: next.live, harness: next.harness};
  }, update => update.revision);
}
