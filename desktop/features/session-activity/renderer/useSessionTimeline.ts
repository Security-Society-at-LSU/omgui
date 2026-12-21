import {client} from './client';
import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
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

const empty: TimelineView = {};
const readIntervalMs = 80;

export function createTimelineSessions(
  subscribe: Subscribe,
  load = (id: string, revision: string | null) => client().sessionTimeline(id, revision),
) {
  const sessions = createSessionReaders<TimelineView, TimelineUpdate>(subscribe, readIntervalMs, 'incremental');
  function open(id: string) {
    let revision: string | null = null;
    return {
      load: () => load(id, revision),
      removalError: 'This session is no longer available.',
      fail(error: string) {
        revision = null;
        return {error};
      },
      apply(next: TimelineUpdate, view = empty) {
        const previous = view.projection;
        const rows = applyTimelineUpdate(previous?.rows, next);
        revision = next.revision;
        if (rows === previous?.rows && view.live === next.live && view.harness === next.harness) return;
        const projection = previous?.rows === rows ? previous : projectTimeline(rows);
        return {snapshot: {projection, live: next.live, harness: next.harness}};
      },
    };
  }

  return (id: string, listener: (view: TimelineView) => void) => sessions.watch(id, id, () => open(id), {
    scope: 'selected',
    receive: ({snapshot, error}) => listener(snapshot ?? {error}),
  });
}

export function useTimeline(watch: ReturnType<typeof createTimelineSessions>, id: string | null, shown: boolean) {
  const source = useMemo(() => ({id, shown, watch}), [id, shown, watch]);
  const [state, setState] = useState<{source: typeof source; view: TimelineView}>();
  const request = useRef<() => void>(undefined);
  const refresh = useCallback(() => request.current?.(), []);

  useEffect(() => {
    setState(undefined);
    if (!source.shown || !source.id) return;
    const reader = source.watch(source.id, view => setState({source, view}));
    request.current = reader.refresh;
    return () => {
      request.current = undefined;
      reader.close();
    };
  }, [source]);

  return {...(state?.source === source ? state.view : empty), refresh};
}
