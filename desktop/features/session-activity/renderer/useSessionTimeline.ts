import {client} from './client';
import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {compareActivityIds} from '../shared/sessionTimeline';
import type {ActivityRow, TimelineUpdate} from '../shared/api';
import {errorMessage} from '../../../app/shared/errorMessage';
import type {useSessionChanges} from '../../../ui/sessionFeed';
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

export function createTimelineReader(read: () => Promise<void>) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let nextReadAt = 0;
  let needsRead = false;
  let reading = false;

  async function run() {
    reading = true;
    nextReadAt = performance.now() + readIntervalMs;
    try {
      await read();
    } finally {
      reading = false;
      if (needsRead) schedule();
    }
  }
  function schedule() {
    needsRead = true;
    if (reading || timer !== undefined) return;
    const remaining = nextReadAt - performance.now();
    if (remaining <= 0) readNow();
    else timer = setTimeout(readNow, remaining);
  }
  function cancel() {
    needsRead = false;
    clearTimeout(timer);
    timer = undefined;
  }
  function readNow() {
    cancel();
    if (reading) needsRead = true;
    else void run();
  }
  return {schedule, readNow, cancel};
}

type TimelineListener = (view: TimelineView) => void;

export function createTimelineSessions(
  subscribe: ReturnType<typeof useSessionChanges>,
  load = (id: string, revision: string | null) => client().sessionTimeline(id, revision),
) {
  const sessions = new Map<string, ReturnType<typeof open>>();

  function open(id: string) {
    const listeners = new Set<TimelineListener>();
    let generation = 0;
    let revision: string | null = null;
    let view = empty;

    function publish(next: TimelineView) {
      view = next;
      for (const listener of listeners) listener(next);
    }

    const {schedule, readNow, cancel} = createTimelineReader(async () => {
      const readingGeneration = generation;
      try {
        const next = await load(id, revision);
        if (readingGeneration !== generation) return;
        const previous = view.projection;
        const rows = applyTimelineUpdate(previous?.rows, next);
        revision = next.revision;
        if (rows !== previous?.rows || view.live !== next.live || view.harness !== next.harness) {
          const projection = previous?.rows === rows ? previous : projectTimeline(rows);
          publish({projection, live: next.live, harness: next.harness});
        }
      } catch (error) {
        if (readingGeneration !== generation) return;
        revision = null;
        publish({error: errorMessage(error)});
      }
    });

    const unsubscribe = subscribe(change => {
      if (change.removed.includes(id)) {
        generation++;
        revision = null;
        cancel();
        publish({error: 'This session is no longer available.'});
      } else schedule();
    }, id);

    function join(listener: TimelineListener) {
      listeners.add(listener);
      if (view.projection) listener(view);
      else if (listeners.size === 1 || view.error !== undefined) readNow();
      return {
        refresh() {
          if (listeners.has(listener)) readNow();
        },
        close() {
          if (!listeners.delete(listener) || listeners.size) return;
          sessions.delete(id);
          generation++;
          unsubscribe();
          cancel();
        },
      };
    }
    sessions.set(id, join);
    return join;
  }

  return (id: string, listener: TimelineListener) => {
    const join = sessions.get(id) ?? open(id);
    return join(listener);
  };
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
