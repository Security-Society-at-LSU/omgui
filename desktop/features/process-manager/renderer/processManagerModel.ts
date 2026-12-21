import type {ProcessManagerApi, WorkloadGroup, WorkloadOwner, WorkloadPressure, WorkloadSnapshot, WorkloadStopTicket, WorkloadUsage} from '../shared/api';

export type ProcessSortKey = 'cpu' | 'memory' | 'tasks' | 'group' | 'label';
export type SortDirection = 'asc' | 'desc';
export type OwnerFilter = 'all' | WorkloadOwner['kind'];
export type WorkloadTone = 'normal' | 'warn' | 'danger' | 'muted';

export interface WorkloadRow {
  group: WorkloadGroup;
  cpuPercent: number | null;
}

export function readWorkloads(api: Pick<ProcessManagerApi, 'processManagerSnapshot' | 'processManagerRustStatus'>) {
  return Promise.allSettled([
    Promise.resolve().then(() => api.processManagerSnapshot()),
    Promise.resolve().then(() => api.processManagerRustStatus()),
  ]);
}

export function activeStop(sample: WorkloadSnapshot, ticket?: WorkloadStopTicket) {
  return ticket && sample.protection.kind === 'active' &&
    sample.groups.some(group => group.id === ticket.groupId && group.usage.tasks > 0) ? ticket : undefined;
}

const BYTE_UNITS = ['B', 'KB', 'MB', 'GB'] as const;

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  let unit = 0;
  while (bytes >= 1024 && unit < BYTE_UNITS.length - 1) {
    bytes /= 1024;
    unit++;
  }
  return `${bytes.toFixed(unit === 0 ? 0 : 1)} ${BYTE_UNITS[unit]}`;
}

export function computeCpuPercent(
  currentCpuUsec: number,
  previousCpuUsec: number,
  elapsedMs: number,
): number | null {
  if (
    !Number.isFinite(elapsedMs) ||
    elapsedMs <= 0 ||
    !Number.isFinite(currentCpuUsec) ||
    !Number.isFinite(previousCpuUsec) ||
    currentCpuUsec < previousCpuUsec
  ) {
    return null;
  }
  return (currentCpuUsec - previousCpuUsec) / (elapsedMs * 10);
}

export function formatCpuPercent(percent: number | null): string {
  if (percent === null || !Number.isFinite(percent)) return '—';
  return `${percent.toFixed(1)}%`;
}

export function cpuByGroup(current: WorkloadSnapshot, previous?: WorkloadSnapshot) {
  const readings = new Map<string | null, number | null>();
  if (previous?.protection.kind === 'active' && current.protection.kind === 'active') {
    const elapsed = current.sampledMs - previous.sampledMs;
    readings.set(null, computeCpuPercent(current.total.cpuUsec, previous.total.cpuUsec, elapsed));
    const prior = new Map<string, number>();
    for (const {id, usage} of previous.groups) {
      if (!prior.has(id)) prior.set(id, usage.cpuUsec);
    }
    for (const {id, usage} of current.groups) {
      const before = prior.get(id);
      if (before !== undefined && !readings.has(id)) readings.set(id, computeCpuPercent(usage.cpuUsec, before, elapsed));
    }
  }
  return (groupId: string | null) => readings.get(groupId) ?? null;
}

export function formatPressureSummary(pressure: WorkloadPressure, admission: WorkloadSnapshot['admission']): {
  label: string;
  tone: 'normal' | 'warn' | 'danger';
} {
  const unavailable = 'Memory pressure unavailable';
  if (admission?.recovering && (!pressure.available || pressure.state !== 'hold')) {
    const state = pressure.available ? 'Recovering' : unavailable;
    return {label: `${state} · resuming queued background launches gradually`, tone: 'warn'};
  }
  if (!pressure.available) return {label: unavailable, tone: 'warn'};
  switch (pressure.state) {
    case 'normal':
      return {label: 'Normal · no memory-pressure delay', tone: 'normal'};
    case 'watch':
      return {label: 'Watch · no memory-pressure delay', tone: 'warn'};
    case 'hold':
      return pressure.enforce
        ? {label: 'Hold · queuing new background launches', tone: 'danger'}
        : {label: 'Hold (shadow mode) · memory pressure would defer launches', tone: 'warn'};
  }
}

export function formatAdmission(admission: WorkloadSnapshot['admission']): string {
  if (!admission) return 'Launch queue unavailable';
  const {delegates, launchReviews, jamAgents, jamPrograms, shadowWouldDefer} = admission;
  const queued = delegates + launchReviews + jamAgents + jamPrograms;
  return `Queued: ${queued} · Delegates ${delegates} · Launch reviews ${launchReviews} · Jam agents ${jamAgents} · Jam programs ${jamPrograms} · Shadow would have deferred: ${shadowWouldDefer}`;
}

export function formatLargestWorkload(sample: WorkloadSnapshot): string | null {
  if (sample.largestGroupId === null) return null;
  const group = sample.groups.find(group => group.id === sample.largestGroupId);
  if (!group) return null;
  const charge = group.usage.memory;
  const share = sample.total.memory > 0 && charge <= sample.total.memory
    ? ` (${(100 * charge / sample.total.memory).toFixed(1)}% of shared charge)`
    : '';
  return `Largest ${sample.total.memoryLimitHits === undefined ? 'cgroup charge' : 'private commit'}: ${group.label} · ${formatBytes(charge)}${share}`;
}

function reading(bytes: number | null, missing = '—'): string {
  return bytes === null ? missing : formatBytes(bytes);
}

export function formatCgroupPressure(pressure: WorkloadPressure) {
  const {memoryCurrentBytes, memoryHighBytes, swapCurrentBytes, swapMaxBytes,
    memoryHighEvents, memoryHighDelta, oomKillCount} = pressure;
  const delta = memoryHighDelta === null ? '—' : `+${memoryHighDelta}`;
  const noLimit = 'unlimited or unavailable';
  return {
    memory: `memory.current ${reading(memoryCurrentBytes)} · Adaptive memory.high ${reading(memoryHighBytes, noLimit)}`,
    swap: `Swap current ${reading(swapCurrentBytes)} · Swap limit ${reading(swapMaxBytes, noLimit)}`,
    events: `memory.high events: ${memoryHighEvents ?? '—'} · Since last pressure sample: ${delta} · Kernel OOM kills: ${oomKillCount ?? '—'}`,
  };
}

const psiLabels = {omgui: 'omgui cgroup', current_cgroup: 'Current cgroup', host: 'Host'};
const pressureReasons = {
  sustained_memory_stalls: 'Sustained memory stalls',
  low_memory_headroom: 'Low memory headroom',
  sustained_memory_pressure: 'Sustained memory pressure',
  sustained_workload_reclaim: 'Sustained workload reclaim',
  oom_kill: 'Kernel OOM kill in the workload budget',
  recovered: 'Pressure subsided',
  scope_changed: 'Cgroup scope changed',
} satisfies Record<NonNullable<WorkloadPressure['lastReason']>, string>;

export function formatPressureDetails(pressure: WorkloadPressure, windows = false): string {
  const parts: string[] = [];
  if (pressure.hostHeadroomPct !== null) {
    parts.push(`Host headroom ${pressure.hostHeadroomPct.toFixed(1)}%`);
  }
  if (pressure.cgroupHeadroomPct !== null) {
    parts.push(`Cgroup headroom ${pressure.cgroupHeadroomPct.toFixed(1)}%`);
  }
  if (!windows) {
    const psi = (value: number | null) => value === null ? '—' : `${value.toFixed(2)}%`;
    const scope = pressure.psiScope === null ? 'Memory' : psiLabels[pressure.psiScope];
    parts.push(`${scope} PSI avg10 · some ${psi(pressure.memorySomeAvg10Pct)} · full ${psi(pressure.memoryFullAvg10Pct)}`);
  }
  if (pressure.lastReason !== null) parts.push(`Last transition: ${pressureReasons[pressure.lastReason]}`);
  return parts.join(' · ');
}

export function formatEventsSummary(usage: WorkloadUsage): string {
  if (usage.memoryLimitHits !== undefined) {
    return `Process limit hits: ${usage.taskLimitHits} · Memory limit hits: ${usage.memoryLimitHits}`;
  }
  return `Task limit hits: ${usage.taskLimitHits} · memory.high events: ${usage.memoryThrottles} · Kernel OOM kills: ${usage.oomKills}`;
}

const ownerLabels = {session: 'Session', terminal: 'Terminal', job: 'Job'};

export function ownerKindLabel(owner: WorkloadOwner): string {
  return ownerLabels[owner.kind];
}

export function groupStateTone(group: WorkloadGroup): WorkloadTone {
  if (group.usage.oomKills > 0) return 'danger';
  if (group.paused || group.state === 'waiting') return 'warn';
  if (group.state === 'working' || group.state === 'running') return 'normal';
  return 'muted';
}

function compareGroupIds(a: string, b: string): number {
  if (a === b) return 0;
  if (a.length !== b.length) return a.length < b.length ? -1 : 1;
  return a < b ? -1 : 1;
}

function compareCpu(a: number | null, b: number | null, desc: boolean): number {
  if (a === b) return 0;
  if (a === null) return 1;
  if (b === null) return -1;
  return desc ? b - a : a - b;
}

export function sortWorkloadRows(
  rows: readonly WorkloadRow[],
  sortBy: ProcessSortKey,
  direction: SortDirection,
  filter: OwnerFilter = 'all',
): WorkloadRow[] {
  const desc = direction === 'desc';
  const order = desc ? -1 : 1;
  function compare(a: WorkloadRow, b: WorkloadRow): number {
    const memory = a.group.usage.memory - b.group.usage.memory;
    switch (sortBy) {
      case 'cpu':
        return compareCpu(a.cpuPercent, b.cpuPercent, desc) || -memory;
      case 'memory':
        return order * memory || compareCpu(a.cpuPercent, b.cpuPercent, true);
      case 'tasks':
        return order * (a.group.usage.tasks - b.group.usage.tasks) || -memory;
      case 'group':
        return order * compareGroupIds(a.group.id, b.group.id);
      case 'label':
        return order * a.group.label.localeCompare(b.group.label, undefined, {sensitivity: 'base'});
    }
  }
  const visible = rows.filter(row => filter === 'all' || row.group.owner.kind === filter);
  return visible.sort((a, b) => compare(a, b) || compareGroupIds(a.group.id, b.group.id));
}

export function defaultSortDirection(sortBy: ProcessSortKey): SortDirection {
  return sortBy === 'group' || sortBy === 'label' ? 'asc' : 'desc';
}
