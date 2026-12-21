import {client} from './client';
import type {DelegatedChild} from './api';
import {useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {errorMessage} from '../../../app/shared/errorMessage';
import type {
  ActivityTone, AgentItem, AgentPresence, BackgroundJobItem, BtwRecord, BtwSnapshot, HarnessAvailabilityStatus,
  SessionActivitySnapshot, SessionTreeRow,
} from '../shared/api';
import {sessionStateChanged, SessionFeed} from '../../../ui/sessionFeed';

export const AGENT_TAIL_LINES = 200;
const FEED_REFRESH_MS = 200;

type ChangeScope<T> = 'all' | 'selected' | 'no-feed'
  | ((snapshot: T | undefined, changed: readonly string[], removed: readonly string[]) => boolean);

export function useSessionSnapshot<T>(
  sessionId: string | null,
  shown: boolean,
  load: ((sessionId: string) => Promise<T>) & {invalidate?: (id: string) => void},
  scope: ChangeScope<T>,
  pollInterval?: (snapshot: T | undefined, failed: boolean) => number | undefined,
) {
  const feed = useContext(SessionFeed);
  const subscribe = scope === 'no-feed' ? undefined : feed!.subscribe;
  const [current, setCurrent] = useState<{id?: string; snapshot?: T; error?: string}>({});
  const requestRef = useRef<() => void>(undefined);
  const updateVersion = useRef(0);
  const refresh = useCallback(() => {
    if (sessionId) load.invalidate?.(sessionId);
    requestRef.current?.();
  }, [load, sessionId]);
  const updateSnapshot = useCallback((update: (snapshot: T) => T) => {
    updateVersion.current++;
    setCurrent(prev => prev.snapshot === undefined ? prev : {...prev, snapshot: update(prev.snapshot)});
    refresh();
  }, [refresh]);

  useEffect(() => {
    if (!shown || !sessionId) return;
    const id = sessionId;
    let active = true;
    let running = false;
    let queued = false;
    let snapshot: T | undefined;
    let timer: number | undefined;
    let feedScheduled = false;
    let lastReadAt = -Infinity;

    function request() {
      if (!active || queued) return;
      window.clearTimeout(timer);
      timer = undefined;
      feedScheduled = false;
      queued = true;
      if (!running) queueMicrotask(run);
    }

    async function run() {
      if (!active) return;
      queued = false;
      running = true;
      lastReadAt = performance.now();
      let failed = false;
      const version = updateVersion.current;
      const isCurrent = () => active && version === updateVersion.current;
      try {
        const next = await load(id);
        if (!isCurrent()) return;
        snapshot = next;
        setCurrent({id, snapshot});
      } catch (error) {
        if (!isCurrent()) return;
        failed = true;
        setCurrent(prev => ({id, snapshot: prev.id === id ? prev.snapshot : undefined, error: errorMessage(error)}));
      } finally {
        running = false;
        if (active && queued) queueMicrotask(run);
        else if (active && timer === undefined) {
          const interval = pollInterval?.(snapshot, failed);
          if (interval !== undefined) timer = window.setTimeout(request, interval);
        }
      }
    }

    requestRef.current = request;
    const unsubscribe = subscribe?.(changes => {
      load.invalidate?.(id);
      if (typeof scope === 'function' && !sessionStateChanged(changes, id)
        && !scope(running ? undefined : snapshot, changes.changed, changes.removed)) return;
      if (queued || feedScheduled) return;
      const delay = lastReadAt + FEED_REFRESH_MS - performance.now();
      if (delay <= 0) request();
      else {
        window.clearTimeout(timer);
        feedScheduled = true;
        timer = window.setTimeout(request, delay);
      }
    }, scope === 'selected' ? id : undefined);
    request();
    return () => {
      active = false;
      requestRef.current = undefined;
      unsubscribe?.();
      window.clearTimeout(timer);
    };
  }, [subscribe, sessionId, shown, load, scope, pollInterval]);

  return {current: current.id === sessionId ? current : {}, refresh, updateSnapshot};
}

export function createActivityRead(load: (id: string) => Promise<SessionActivitySnapshot>) {
  const pending = new Map<string, Promise<SessionActivitySnapshot>>();
  function read(id: string) {
    const existing = pending.get(id);
    if (existing) return existing;
    const request = load(id).finally(() => {
      if (pending.get(id) === request) pending.delete(id);
    });
    pending.set(id, request);
    return request;
  }
  read.invalidate = (id: string) => pending.delete(id);
  return read;
}

const readActivity = createActivityRead(id => client().sessionActivity(id));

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
  const {current, refresh} = useSessionSnapshot(localActivitySession(sessionId), shown, readActivity, scope, poll);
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
