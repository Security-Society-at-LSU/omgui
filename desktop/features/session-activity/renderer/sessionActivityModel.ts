import {client} from './client';
import type {DelegatedChild} from './api';
import {
  createContext, createElement, type ReactNode, useCallback, useContext, useEffect, useLayoutEffect,
  useMemo, useRef, useState,
} from 'react';
import {errorMessage} from '../../../app/shared/errorMessage';
import type {
  ActivityTone, AgentItem, AgentPresence, BackgroundJobItem, BtwRecord, BtwSnapshot, HarnessAvailabilityStatus,
  SessionActivitySnapshot, SessionTreeRow, SessionTreeSnapshot, AgentTranscriptPayload,
} from '../shared/api';
import {sessionStateChanged, SessionFeed, useSessionChanges} from '../../../ui/sessionFeed';
import {createTimelineSessions, useTimeline} from './useSessionTimeline';

export type TranscriptReading = Pick<AgentTranscriptPayload['transcript'], 'messages'> & {title?: string; working?: boolean};

export const AGENT_TAIL_LINES = 200;
const FEED_REFRESH_MS = 200;

type ChangeScope<T> = 'all' | 'selected' | 'no-feed'
  | ((snapshot: T | undefined, changed: readonly string[], removed: readonly string[]) => boolean);

type Snapshot<T> = {snapshot?: T; error?: string};
type SnapshotLoad<T> = (id: string) => Promise<T>;
type Poll<T> = (snapshot: T | undefined, failed: boolean) => number | undefined;
type Observer<T> = {receive: (value: Snapshot<T>) => void; scope: ChangeScope<T>; poll?: Poll<T>};
type Subscribe = ReturnType<typeof useSessionChanges>;

export function createSnapshotSessions<T>(subscribe: Subscribe) {
  const sessions = new Map<string, ReturnType<typeof open>>();

  function open(key: string, id: string, load: SnapshotLoad<T>) {
    const observers = new Set<Observer<T>>();
    let current: Snapshot<T> = {};
    let scope: ChangeScope<T> | undefined;
    let unsubscribe: (() => void) | undefined;
    let running = false;
    let queued = false;
    let version = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let feedScheduled = false;
    let lastReadAt = -Infinity;

    function publish(value: Snapshot<T>) {
      current = value;
      for (const observer of observers) observer.receive(value);
    }

    function request() {
      if (!observers.size || queued) return;
      clearTimeout(timer);
      timer = undefined;
      feedScheduled = false;
      queued = true;
      if (!running) queueMicrotask(run);
    }

    async function run() {
      if (!observers.size) return;
      queued = false;
      running = true;
      lastReadAt = performance.now();
      const reading = version;
      try {
        const snapshot = await load(id);
        if (reading === version) publish({snapshot});
      } catch (error) {
        if (reading === version) publish({...current, error: errorMessage(error)});
      } finally {
        running = false;
        if (queued) queueMicrotask(run);
        else if (timer === undefined) {
          let delay = Infinity;
          for (const {poll} of observers) {
            const interval = poll?.(current.snapshot, current.error !== undefined);
            if (interval !== undefined) delay = Math.min(delay, interval);
          }
          if (delay < Infinity) timer = setTimeout(request, delay);
        }
      }
    }

    function follow(next: ChangeScope<T>) {
      if (scope === next) return;
      unsubscribe?.();
      scope = next;
      if (next === 'no-feed') return;
      unsubscribe = subscribe(changes => {
        if (typeof next === 'function' && !sessionStateChanged(changes, id)
          && !next(running ? undefined : current.snapshot, changes.changed, changes.removed)) return;
        if (queued || feedScheduled) return;
        const delay = lastReadAt + FEED_REFRESH_MS - performance.now();
        if (delay <= 0) request();
        else {
          clearTimeout(timer);
          feedScheduled = true;
          timer = setTimeout(request, delay);
        }
      }, next === 'selected' ? id : undefined);
    }

    return {
      join(observer: Observer<T>) {
        observers.add(observer);
        const wider = scope === 'selected' && observer.scope !== 'selected';
        if (scope === undefined || wider) follow(observer.scope);
        if (wider && running) version++;
        if (observers.size === 1 || wider || current.error !== undefined || scope === 'no-feed') {
          if (!running || wider || current.snapshot !== undefined) request();
        } else if (!queued && !running && !feedScheduled && current.snapshot !== undefined) {
          observer.receive(current);
        }
        return () => {
          if (!observers.delete(observer)) return;
          if (!observers.size) {
            version++;
            sessions.delete(key);
            unsubscribe?.();
            clearTimeout(timer);
          } else {
            const remaining = [...observers];
            if (remaining.every(other => other.scope === 'selected')) follow('selected');
            if (!feedScheduled && !remaining.some(other => other.poll)) {
              clearTimeout(timer);
              timer = undefined;
            }
          }
        };
      },
      refresh(update?: (snapshot: T) => T) {
        version++;
        if (update && current.snapshot !== undefined) {
          publish({...current, snapshot: update(current.snapshot)});
        }
        request();
      },
    };
  }

  return {
    watch(key: string, id: string, load: SnapshotLoad<T>, observer: Observer<T>) {
      let reader = sessions.get(key);
      if (!reader) {
        reader = open(key, id, load);
        sessions.set(key, reader);
      }
      return reader.join(observer);
    },
    refresh(key: string, update?: (snapshot: T) => T) {
      sessions.get(key)?.refresh(update);
    },
  };
}

function createActivitySessions(subscribe: Subscribe) {
  return {
    timelines: createTimelineSessions(subscribe),
    activity: createSnapshotSessions<SessionActivitySnapshot>(subscribe),
    trees: createSnapshotSessions<SessionTreeSnapshot>(subscribe),
    questions: createSnapshotSessions<BtwSnapshot>(subscribe),
    transcripts: createSnapshotSessions<TranscriptReading>(subscribe),
  };
}

type ActivityReaders = ReturnType<typeof createActivitySessions>;
const ActivitySessions = createContext<ActivityReaders | null>(null);

export function ActivitySessionProvider({children}: {children: ReactNode}) {
  const subscribe = useSessionChanges();
  const value = useMemo(() => createActivitySessions(subscribe), [subscribe]);
  return createElement(ActivitySessions.Provider, {value}, children);
}

export function useActivitySessions(): ActivityReaders {
  const sessions = useContext(ActivitySessions);
  const feed = useContext(SessionFeed);
  return useMemo(() => sessions ?? createActivitySessions(feed?.subscribe ?? (() => () => {})), [sessions, feed]);
}

export function useSessionTimeline(id: string | null, shown: boolean): ReturnType<typeof useTimeline> {
  return useTimeline(useActivitySessions().timelines, id, shown);
}

export function useSessionSnapshot<T>(
  sessions: ReturnType<typeof createSnapshotSessions<T>>,
  sessionId: string | null,
  shown: boolean,
  load: SnapshotLoad<T>,
  scope: ChangeScope<T>,
  poll?: Poll<T>,
  key = sessionId,
) {
  const [state, setState] = useState<{sessions: typeof sessions; key: string; current: Snapshot<T>}>();
  const refresh = useCallback(() => { if (key) sessions.refresh(key); }, [sessions, key]);
  const updateSnapshot = useCallback((update: (snapshot: T) => T) => {
    if (key) sessions.refresh(key, update);
  }, [sessions, key]);

  useEffect(() => {
    if (!shown || !sessionId || !key) return;
    return sessions.watch(key, sessionId, load, {
      scope,
      poll,
      receive: current => setState({sessions, key, current}),
    });
  }, [sessions, sessionId, key, shown, load, scope, poll]);

  const current: Snapshot<T> = state?.sessions === sessions && state.key === key ? state.current : {};
  return {current, refresh, updateSnapshot};
}

const readActivity = (id: string) => client().sessionActivity(id);

export function localActivitySession(session: string | null) {
  return session?.startsWith('peer:') ? null : session;
}

const selectedSession = {scope: 'selected', poll: undefined} as const;
export const activityRefresh = {
  agents: {
    scope(snapshot: SessionActivitySnapshot | undefined, changed: readonly string[], removed: readonly string[]) {
      if (!snapshot) return changed.length > 0 || removed.length > 0;
      return snapshot.agents.some(({childSessionId: id}) => id !== undefined
        && (changed.includes(id) || removed.includes(id)));
    },
    poll(snapshot?: SessionActivitySnapshot) {
      if (snapshot?.agents.some(agent => agent.childSessionId && agent.presence !== 'asleep')) return 2_500;
    },
  },
  jobs: selectedSession,
  delegated: selectedSession,
};

export function useSessionActivity(sessionId: string | null, shown: boolean, view: keyof typeof activityRefresh) {
  const {scope, poll} = activityRefresh[view];
  const {activity} = useActivitySessions();
  const {current, refresh} = useSessionSnapshot(activity, localActivitySession(sessionId), shown, readActivity, scope, poll);
  return {current, refresh};
}

export function delegatedChildren(agents: readonly AgentItem[]): DelegatedChild[] {
  return agents.filter((agent): agent is AgentItem & DelegatedChild => Boolean(agent.childSessionId && agent.delegatedAccess))
    .sort((a, b) => a.nodeId - b.nodeId);
}

export function useDelegatedChildren({session, visible}: {session: string | null; visible: boolean}) {
  const {current, refresh} = useSessionActivity(session, visible, 'delegated');
  const {snapshot} = current;
  const children = useMemo(() => snapshot && delegatedChildren(snapshot.agents), [snapshot]);
  async function stop(nodeId: number) {
    await client().sessionJobStop(snapshot!.sessionId, nodeId);
    refresh();
  }
  return {children, stop, error: current.error};
}

export function usePanelActions<Pending extends object>() {
  const [pending, setPending] = useState<Partial<Pending>>({});
  const [error, setError] = useState<string>();

  const run = useCallback(async <Key extends keyof Pending>(key: Key, target: Pending[Key], action: () => Promise<void>) => {
    setError(undefined);
    setPending(previous => ({...previous, [key]: target}));
    try {
      await action();
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setPending(previous => {
        const next = {...previous};
        delete next[key];
        return next;
      });
    }
  }, []);

  return {pending, error, run};
}

export function usePanelNavigationGuard() {
  const active = useRef(false);
  useLayoutEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);
  return active;
}

export function agentCountsByPresence(agents: readonly AgentItem[]) {
  const counts = {live: 0, idle: 0, asleep: 0};
  for (const agent of agents) counts[agent.presence]++;
  return counts;
}

export function filterAgentsByPresence(agents: readonly AgentItem[], presence: AgentPresence) {
  return agents.filter(agent => agent.presence === presence);
}

export function chooseInitialAgentPresence(agents: readonly AgentItem[]): AgentPresence {
  const counts = agentCountsByPresence(agents);
  if (!agents.length || counts.live) return 'live';
  return counts.idle ? 'idle' : 'asleep';
}

export function runningJobCount(jobs: readonly BackgroundJobItem[]) {
  return jobs.reduce((count, job) => job.running ? count + 1 : count, 0);
}

export function tailLines(output: string, maxLines = AGENT_TAIL_LINES) {
  if (!output) return {shown: '', totalLines: 0, truncated: false};
  const lines = output.split(/\r?\n/);
  const truncated = lines.length > maxLines;
  const shown = truncated ? lines.slice(-maxLines).join('\n') : output;
  return {shown, totalLines: lines.length, truncated};
}

const secondsFormat = new Intl.NumberFormat(undefined, {maximumFractionDigits: 2});

export function formatTimelineDuration(ms: number): string {
  return ms >= 1000 && ms < 60_000 ? `${secondsFormat.format(ms / 1000)}s` : formatDurationMs(ms);
}

export function formatDurationMs(elapsedMs?: number): string {
  if (elapsedMs === undefined || !Number.isFinite(elapsedMs) || elapsedMs < 0) return '';
  if (elapsedMs < 1000) return `${Math.round(elapsedMs)}ms`;
  const totalSeconds = Math.floor(elapsedMs / 1000);
  if (totalSeconds < 60) return `${totalSeconds}s`;
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (minutes < 60) return seconds > 0 ? `${minutes}m ${seconds}s` : `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  const remMinutes = minutes % 60;
  return remMinutes > 0 ? `${hours}h ${String(remMinutes).padStart(2, '0')}m` : `${hours}h`;
}

export function formatTimestampMs(timestampMs?: number): string {
  if (timestampMs === undefined || !Number.isFinite(timestampMs) || timestampMs <= 0) return '';
  try {
    return new Date(timestampMs).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit', second: '2-digit'});
  } catch {
    return String(timestampMs);
  }
}

export function toneClassName(tone: ActivityTone): string {
  return `activity-tone-${tone}`;
}

export function toggleSessionCollapsed(collapsed: ReadonlySet<string>, sessionId: string) {
  const next = new Set(collapsed);
  if (!next.delete(sessionId)) next.add(sessionId);
  return next;
}

export function visibleTreeRows(rows: readonly SessionTreeRow[], collapsedIds: ReadonlySet<string>) {
  let collapsedDepth = Infinity;
  return rows.filter(row => {
    if (row.depth > collapsedDepth) return false;
    const collapsed = row.kind === 'session' && row.hasChildren && collapsedIds.has(row.sessionId);
    collapsedDepth = collapsed ? row.depth : Infinity;
    return true;
  });
}

export function isBtwRecordRunning(record: Pick<BtwRecord, 'status' | 'followUps'>): boolean {
  return record.status === 'running' || record.followUps.some(turn => turn.status === 'running');
}

export function isBtwBusy(snapshot?: Pick<BtwSnapshot, 'running' | 'records'> | null): boolean {
  return !!snapshot && (snapshot.running || snapshot.records.some(isBtwRecordRunning));
}

type BtwAvailability = Pick<BtwSnapshot, 'available' | 'bound' | 'reason'>;

export function canAskBtw(snapshot: Omit<BtwAvailability, 'reason'> | null | undefined, question: string) {
  return Boolean(snapshot?.available && snapshot.bound && question.trim());
}

export function btwUnavailableMessage(snapshot: BtwAvailability | null | undefined) {
  if (!snapshot) return 'Loading side questions…';
  if (!snapshot.available) return snapshot.reason ?? 'Side questions need an omp session';
  if (!snapshot.bound) return snapshot.reason ?? 'Send a message first to start this session';
  return '';
}

export function upsertBtwRecord(records: readonly BtwRecord[], updated: BtwRecord) {
  const index = records.findIndex(record => record.id === updated.id);
  if (index < 0) return [updated, ...records];
  const next = records.slice();
  next[index] = updated;
  return next;
}

const harnessStatuses: Record<HarnessAvailabilityStatus, {readonly label: string; readonly tone: ActivityTone}> = {
  ready: {label: 'Ready', tone: 'ok'},
  notInstalled: {label: 'Not installed', tone: 'danger'},
  unreachable: {label: 'Unreachable', tone: 'warn'},
  incompatible: {label: 'Incompatible', tone: 'warn'},
  failed: {label: 'Check failed', tone: 'danger'},
  unknown: {label: 'Unchecked', tone: 'muted'},
};

export function harnessStatusPresentation(status: HarnessAvailabilityStatus) {
  return harnessStatuses[status];
}
