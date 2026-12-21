import {client} from './client';
import {errorMessage} from '../../../app/shared/errorMessage';
import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {PROCESS_MANAGER_REFRESH_MS} from '../shared/processManager';
import type {
  ProcessManagerApi, RustSharingStatus, WorkloadMemorySample, WorkloadGroup, WorkloadSnapshot, WorkloadStopTicket,
} from '../shared/api';
import {
  defaultSortDirection,
  filterWorkloadRows,
  formatAdmission,
  formatBytes,
  formatCgroupPressure,
  formatCpuPercent,
  formatEventsSummary,
  formatLargestWorkload,
  formatPressureDetails,
  formatPressureSummary,
  groupCpuPercent,
  groupStateTone,
  ownerKindLabel,
  sortWorkloadRows,
  type OwnerFilter,
  type ProcessSortKey,
  type SortDirection,
  type WorkloadTone,
} from './processManagerModel';
import './processManager.css';

function toneClass(tone: WorkloadTone) {
  return `process-manager-tone-${tone === 'normal' ? 'ok' : tone}`;
}

type GroupAction = 'interrupt' | 'pause' | 'resume' | 'requestStop';
type Control = {groupId: string; action: GroupAction} | WorkloadStopTicket;

const sortOptions: {value: ProcessSortKey; label: string}[] = [
  {value: 'cpu', label: 'CPU'},
  {value: 'memory', label: 'Charged memory'},
  {value: 'tasks', label: 'Tasks'},
  {value: 'group', label: 'Group'},
  {value: 'label', label: 'Name'},
];

const windowsSortOptions = sortOptions.map(item => item.value === 'tasks' ? {...item, label: 'Processes'}
  : item.value === 'memory' ? {...item, label: 'Private commit'} : item);

const ownerFilterOptions: {value: OwnerFilter; label: string}[] = [
  {value: 'all', label: 'All'},
  {value: 'session', label: 'Sessions'},
  {value: 'terminal', label: 'Terminals'},
  {value: 'job', label: 'Jobs'},
];

const sharingLabels = {
  off: 'Off',
  ready: 'Ready · no active route',
  active: 'Active',
  unavailable: 'Unavailable',
};

function RustSharing({result, api, refresh}: {
  result: PromiseSettledResult<RustSharingStatus>;
  api: ProcessManagerApi;
  refresh: (force: boolean) => Promise<void>;
}) {
  const [pending, setPending] = useState<'trust' | number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const status = result.status === 'fulfilled' ? result.value : null;
  const state = status?.state ?? 'unavailable';

  async function review(action: 'trust' | number) {
    if (pending !== null) return;
    setPending(action);
    setError(null);
    try {
      if (action === 'trust') await api.processManagerRustTrust();
      else await api.processManagerRustRevoke(action);
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setPending(null);
      void refresh(true);
    }
  }

  return (
    <VStack as="section" aria-label="Rust sharing" gap={1}>
      <HStack align="center" justify="between" gap={2} wrap="wrap">
        <HStack align="center" gap={2} wrap="wrap">
          <Text as="h3" type="label" weight="semibold">Rust sharing</Text>
          <Text role="status" weight="semibold"
            className={toneClass(state === 'active' ? 'normal' : state === 'unavailable' ? 'warn' : 'muted')}>
            {sharingLabels[state]}
          </Text>
          {status && <Text type="supporting" hasTabularNumbers>Servers: {status.servers} · Consumers: {status.consumers}</Text>}
        </HStack>
        <Button label="Trust workspace…" size="sm" isLoading={pending === 'trust'}
          isDisabled={!status || status.environmentOverride || pending !== null}
          onClick={() => void review('trust')} />
      </HStack>
      <Text type="supporting" wordBreak="break-word">
        {result.status === 'rejected' ? errorMessage(result.reason) : result.value.reason}
      </Text>
      {error && <Text type="supporting" role="alert" className="process-manager-tone-danger">{error}</Text>}
      {status && (
        <Text type="supporting">
          {status.environmentOverride
            ? 'To use saved trust, unset OMGUI_BROKER_RUST_ANALYZER and restart. Revoking saved trust does not disable the override.'
            : 'Choose a workspace and the toolchain’s rust-analyzer, not a rustup proxy. Trust persists until revoked. Start a new local Full-access OMP session with interop enabled.'}
          {' '}Indexing can run Cargo build scripts and procedural macros.
        </Text>
      )}
      {status?.executable && <Text type="supporting" wordBreak="break-word">Executable: {status.executable}</Text>}
      {status && status.workspaces.length > 0 && (
        <>
          <Text type="supporting">
            Saved workspaces · Revoke all before changing the executable or its hash.
          </Text>
          <List density="compact" edge="flush" hasDividers>
            {status.workspaces.map((workspace, index) => (
              <ListItem key={workspace} label={<Text type="supporting" wordBreak="break-word">{workspace}</Text>}
                endContent={<Button label="Revoke…" aria-label={`Revoke trust for ${workspace}`} size="sm" variant="ghost"
                  isLoading={pending === index} isDisabled={pending !== null} onClick={() => void review(index)} />} />
            ))}
          </List>
        </>
      )}
    </VStack>
  );
}

const sampleTime = new Intl.DateTimeFormat(undefined, {dateStyle: 'short', timeStyle: 'medium'});
const previewCount = 2;

function RecentMemory({samples}: {samples: WorkloadMemorySample[]}) {
  const [expanded, setExpanded] = useState(false);
  const visible = expanded ? samples : samples.slice(0, previewCount);
  return (
    <VStack as="section" aria-label="Recent memory peaks" gap={1}>
      <HStack align="center" justify="between" wrap="wrap" gap={2}>
        <Text as="h3" type="label" weight="semibold">Recent memory peaks</Text>
        {samples.length > previewCount && (
          <Button label={expanded ? 'Show fewer' : `Show all ${samples.length}`} size="sm" variant="ghost"
            aria-expanded={expanded} onClick={() => setExpanded(!expanded)} />
        )}
      </HStack>
      <Text type="supporting">
        Highest sampled resident memory per group. Classes are measured together. Shared pages may count more than once.
      </Text>
      <List density="compact" edge="flush" hasDividers>
        {visible.map(row => (
          <ListItem key={row.groupId}
            label={
              <HStack gap={2} wrap="wrap" align="center">
                <Text weight="semibold" hasTabularNumbers>
                  Group #{row.groupId} · {row.exited ? 'Exited' : 'Active'} · {formatBytes(row.peakBytes)} RSS
                </Text>
                <Text type="supporting" hasTabularNumbers>{sampleTime.format(row.sampledAtUnixMs)}</Text>
              </HStack>
            }
            description={
              <Text type="supporting" hasTabularNumbers>
                Analyzer {formatBytes(row.analyzerBytes)} · Compiler {formatBytes(row.compilerBytes)} · Agent {formatBytes(row.agentBytes)} · Other {formatBytes(row.otherBytes)}
              </Text>
            } />
        ))}
      </List>
    </VStack>
  );
}

export function ProcessManagerTile({isVisible, isDetached, api: backend = client()}: {
  isVisible: boolean;
  isDetached: boolean;
  api?: ProcessManagerApi;
}) {
  const [[sample, previous], setSamples] = useState<[WorkloadSnapshot | null, WorkloadSnapshot | null]>([null, null]);
  const [rust, setRust] = useState<PromiseSettledResult<RustSharingStatus> | null>(null);
  const [sampleError, setSampleError] = useState<string | null>(null);
  const [controlError, setControlError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [pending, setPending] = useState<Control | null>(null);
  const [stopConfirm, setStopConfirm] = useState<WorkloadStopTicket | null>(null);
  const stopping = pending !== null && 'ticket' in pending;
  const [ownerFilter, setOwnerFilter] = useState<OwnerFilter>('all');
  const [sortBy, setSortBy] = useState<ProcessSortKey>('cpu');
  const [sortDir, setSortDir] = useState<SortDirection>('desc');

  const mounted = useRef(true);
  const requestSeq = useRef(0);
  const inFlight = useRef(false);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const refresh = useCallback(async (force = false) => {
    if (inFlight.current && !force) return;
    const seq = ++requestSeq.current;
    inFlight.current = true;
    setRefreshing(true);
    try {
      const [snapshot, sharing] = await Promise.allSettled([
        backend.processManagerSnapshot(), backend.processManagerRustStatus(),
      ]);
      if (!mounted.current || seq !== requestSeq.current) return;
      setRust(sharing);
      if (snapshot.status === 'rejected') throw snapshot.reason;
      const next = snapshot.value;
      setSamples(([current]) => [next, current]);
      setSampleError(null);
      setStopConfirm(ticket => ticket && next.protection.kind === 'active' &&
        next.groups.some(group => group.id === ticket.groupId && group.usage.tasks > 0) ? ticket : null);
    } catch (error) {
      if (!mounted.current || seq !== requestSeq.current) return;
      setSampleError(errorMessage(error));
    } finally {
      if (seq === requestSeq.current) {
        inFlight.current = false;
        if (mounted.current) setRefreshing(false);
      }
    }
  }, [backend]);

  useEffect(() => {
    if (!isVisible) return;
    let disposed = false;
    let timer: number | undefined;

    async function poll(force = false) {
      if (disposed || document.hidden) return;
      window.clearTimeout(timer);
      await refresh(force);
      if (disposed || document.hidden) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(poll, PROCESS_MANAGER_REFRESH_MS);
    }

    const refetchNow = () => void poll(true);
    refetchNow();
    window.addEventListener('focus', refetchNow);
    document.addEventListener('visibilitychange', refetchNow);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      window.removeEventListener('focus', refetchNow);
      document.removeEventListener('visibilitychange', refetchNow);
    };
  }, [isVisible, isDetached, refresh]);

  async function runControl(control: Control) {
    if (pending) return;
    const {groupId} = control;
    setPending(control);
    setControlError(null);
    try {
      if ('ticket' in control) {
        await backend.processManagerConfirmStop(groupId, control.ticket);
        if (mounted.current) setStopConfirm(null);
      } else if (control.action === 'requestStop') {
        const ticket = await backend.processManagerRequestStop(groupId);
        if (mounted.current) setStopConfirm(ticket);
        return;
      } else if (control.action === 'interrupt') {
        await backend.processManagerInterrupt(groupId);
      } else if (control.action === 'resume') {
        await backend.processManagerResume(groupId);
      } else if (control.action === 'pause') {
        await backend.processManagerPause(groupId);
      } else throw new Error(`Unknown process action: ${control.action satisfies never}`);
      await refresh(true);
    } catch (error) {
      if (!mounted.current) return;
      setControlError(errorMessage(error));
      if ('ticket' in control) setStopConfirm(null);
      if ('ticket' in control || control.action === 'requestStop') void refresh(true);
    } finally {
      if (mounted.current) setPending(null);
    }
  }

  const rows = useMemo(() => {
    if (sample?.protection.kind !== 'active') return [];
    return sample.groups.map(group => ({group, cpuPercent: groupCpuPercent(sample, previous, group.id)}));
  }, [sample, previous]);
  const visibleRows = useMemo(
    () => sortWorkloadRows(filterWorkloadRows(rows, ownerFilter), sortBy, sortDir),
    [rows, ownerFilter, sortBy, sortDir],
  );

  const limits = sample?.protection.kind === 'active' ? sample.protection.limits : null;
  const totalCpu = sample ? groupCpuPercent(sample, previous, null) : null;
  const pressureSummary = sample ? formatPressureSummary(sample.pressure, sample.admission) : null;
  const windows = sample?.total.memoryLimitHits !== undefined;
  const cgroup = sample && !windows ? formatCgroupPressure(sample.pressure) : null;
  const largest = sample && limits ? formatLargestWorkload(sample) : null;
  const memoryFraction = sample && limits && limits.memoryMax > 0
    ? Math.min(1, sample.total.memory / limits.memoryMax)
    : 0;

  function controls({id, owner, paused, canPause, canResume, canInterrupt, canStop}: WorkloadGroup) {
    const button = (action: GroupAction, label: string, allowed: boolean) => (
      <Button label={label} size="sm" variant={action === 'requestStop' ? 'ghost' : 'secondary'}
        isDisabled={!allowed || pending !== null} onClick={() => void runControl({groupId: id, action})} />
    );
    return (
      <HStack gap={1} align="center" wrap="wrap">
        {owner.kind === 'session' && button('interrupt', 'Interrupt', canInterrupt)}
        {!windows && owner.kind === 'terminal' && (
          paused ? button('resume', 'Resume', canResume) : button('pause', 'Pause', canPause)
        )}
        {button('requestStop', 'Force Stop…', canStop)}
      </HStack>
    );
  }

  return (
    <VStack
      as="section"
      className="process-manager-tile"
      aria-label="Process Manager"
      width="100%"
      height="100%"
      minHeight={0}
      padding={3}
      gap={2}
      isScrollable>
      <HStack gap={2} align="center" justify="between" wrap="wrap">
        <HStack gap={2} align="center" wrap="wrap">
          <Text as="h2" weight="semibold">Process Manager</Text>
          {sample && limits && <Badge label={sample.groups.length} />}
        </HStack>
        <Button
          label="Refresh"
          size="sm"
          isLoading={refreshing}
          isDisabled={stopping}
          onClick={() => void refresh(true)}
        />
      </HStack>

      {[
        {title: 'Could not read workload usage', description: sampleError},
        {title: 'Workload control failed', description: controlError},
      ].map(({title, description}) => description && (
        <Banner key={title} status="error" container="section" role="alert" collapsible={false}
          title={title} description={description} />
      ))}

      {!sample && !sampleError && <Text as="p" role="status" color="secondary">
        Reading workload protection…
      </Text>}

      {sample && pressureSummary && (
        <VStack as="section" aria-label="Memory pressure" gap={2}>
          <VStack gap={0.5}>
            <Text role="status" weight="semibold" className={toneClass(pressureSummary.tone)}>
              {pressureSummary.label}
            </Text>
            <Text type="supporting" hasTabularNumbers>{formatPressureDetails(sample.pressure, windows)}</Text>
          </VStack>
          {sample.protection.kind === 'unavailable' && (
            <VStack gap={0.5}>
              <Text role="status" weight="semibold" className="process-manager-tone-warn">Protection unavailable</Text>
              <Text type="supporting" wordBreak="break-word">{sample.protection.reason}</Text>
            </VStack>
          )}
          <VStack className="process-manager-summary" gap={1} padding={2}>
            <Text as="h3" type="label" weight="semibold">Launch queue</Text>
            <Text type="supporting" hasTabularNumbers>{formatAdmission(sample.admission)}</Text>
            {cgroup ? (
              <>
                <Text as="h3" type="label" weight="semibold">Managed cgroup</Text>
                <Text type="supporting" hasTabularNumbers>{cgroup.memory}</Text>
                <Text type="supporting" hasTabularNumbers>{cgroup.swap}</Text>
                <Text type="supporting" hasTabularNumbers
                  className={sample.pressure.oomKillCount ? 'process-manager-tone-danger' : undefined}>
                  {cgroup.events}
                </Text>
                <Text type="supporting">
                  PSI measures time stalled on memory. Kernel OOM counts exclude userspace kills.
                </Text>
              </>
            ) : <Text type="supporting">Windows reports available RAM and low-memory notifications.</Text>}
          </VStack>
        </VStack>
      )}

      {sample && limits && (
        <VStack as="section" className="process-manager-summary" aria-label="Shared local budget" padding={3} gap={2}>
          <Text type="label" weight="semibold">
            Protection active · Shared local budget
          </Text>
          {largest && <Text weight="semibold" hasTabularNumbers wordBreak="break-word">{largest}</Text>}
          <Text type="supporting" hasTabularNumbers>
            {sample.groups.length} {sample.groups.length === 1 ? 'workload' : 'workloads'} ·{' '}
            {windows ? 'Processes' : 'Tasks'} {sample.total.tasks} / {limits.tasks} · CPU {formatCpuPercent(totalCpu)} /{' '}
            {windows && !limits.cpuPercent ? 'cap unavailable' : `${limits.cpuPercent}%`} ·{' '}
            {windows ? 'Private commit' : 'Charged memory'} {formatBytes(sample.total.memory)}{' '}
            {windows ? `(hard limit ${formatBytes(limits.memoryMax)})`
              : `(soft limit ${formatBytes(limits.memoryHigh)}, adaptive safety limit ${formatBytes(limits.memoryMax)})`}
          </Text>
          {limits.memoryMax > 0 && (
            <ProgressBar
              label="Shared memory budget"
              isLabelHidden
              max={100}
              value={memoryFraction * 100}
              variant={memoryFraction >= 0.9 ? 'error' : memoryFraction >= 0.7 ? 'warning' : 'neutral'}
            />
          )}
          <Text type="supporting" hasTabularNumbers>{windows ? formatEventsSummary(sample.total) : `Task limit hits: ${sample.total.taskLimitHits}`}</Text>
          <Text type="supporting">
            CPU is measured between samples; 100% is one core. {' '}
            {windows ? 'Processes exclude threads. Working sets can include shared pages. Limit notifications are best effort.'
              : 'Tasks include threads. Charged memory includes cache. Anonymous resident memory is not total RSS.'}
          </Text>
        </VStack>
      )}

      {rust && <RustSharing result={rust} api={backend} refresh={refresh} />}

      {sample?.recentMemory && sample.recentMemory.length > 0 && <RecentMemory samples={sample.recentMemory} />}

      <Text type="supporting">
        Only managed local workloads are included. Remote processes and external daemons are not measured or controlled here.
      </Text>

      {sample && limits && (
        <VStack as="section" aria-label="Managed workloads" gap={2}>
          <HStack gap={2} align="end" wrap="wrap">
            <Selector label="Filter workloads" options={ownerFilterOptions} size="sm" value={ownerFilter}
              onChange={value => {
                const option = ownerFilterOptions.find(item => item.value === value);
                if (option) setOwnerFilter(option.value);
              }} />
            <HStack gap={1} align="end" wrap="wrap" maxWidth="100%">
              <Selector
                label="Sort by"
                size="sm"
                value={sortBy}
                options={windows ? windowsSortOptions : sortOptions}
                onChange={value => {
                  const option = sortOptions.find(item => item.value === value);
                  if (!option) return;
                  setSortBy(option.value);
                  setSortDir(defaultSortDirection(option.value));
                }}
              />
              <Button
                label={sortDir === 'desc' ? 'Desc' : 'Asc'}
                size="sm"
                variant="ghost"
                onClick={() => setSortDir(current => current === 'desc' ? 'asc' : 'desc')}
              />
            </HStack>
          </HStack>

          {visibleRows.length === 0 ? (
            <Text as="p" color="secondary">
              {sample.groups.length === 0
                ? 'No managed workloads are running.'
                : 'No managed workloads match the selected filter.'}
            </Text>
          ) : (
            <List edge="flush" hasDividers>
              {visibleRows.map(({group, cpuPercent}) => {
                const {tasks, memory, resident} = group.usage;
                const unit = windows ? (tasks === 1 ? 'process' : 'processes') : (tasks === 1 ? 'task' : 'tasks');
                const isRowPending = !stopping && pending?.groupId === group.id;
                const statusText = isRowPending ? 'Applying control…' : group.stateDetail;
                const statusTone = isRowPending ? 'muted' : groupStateTone(group);
                return (
                  <ListItem
                    key={group.id}
                    label={
                      <HStack gap={2} align="center" wrap="wrap">
                        <Text weight="semibold" wordBreak="break-word">{group.label}</Text>
                        {group.id === sample.largestGroupId && (
                          <Text type="supporting" color="accent" weight="semibold">Largest charge</Text>
                        )}
                        <Text type="supporting" className={toneClass(statusTone)}>
                          {statusText}
                        </Text>
                      </HStack>
                    }
                    description={
                      <VStack gap={0.5}>
                        <Text type="supporting" hasTabularNumbers>
                          Group #{group.id} · {ownerKindLabel(group.owner)} · {tasks} {unit} · CPU {formatCpuPercent(cpuPercent)} ·{' '}
                          {windows ? 'Private commit' : 'Charged memory'} {formatBytes(memory)} ·{' '}
                          {windows ? 'Working set' : 'Anonymous resident'} {formatBytes(resident)}
                        </Text>
                        <Text type="supporting" hasTabularNumbers
                          className={toneClass(group.usage.oomKills > 0 ? 'danger' : 'muted')}>
                          {formatEventsSummary(group.usage)}
                        </Text>
                        {controls(group)}
                      </VStack>
                    }
                  />
                );
              })}
            </List>
          )}
        </VStack>
      )}

      {stopConfirm && (
        <Dialog
          aria-label="Stop this workload?"
          isOpen
          purpose="required"
          width="min(90vw, 27rem)"
          onOpenChange={open => {
            if (!open && !stopping) setStopConfirm(null);
          }}>
          <VStack gap={3}>
            <DialogHeader title="Stop this workload?" />
            <Text as="p" wordBreak="break-word">
              Force stopping {stopConfirm.label} (group #{stopConfirm.groupId}) ends all processes in this group.
              Unsaved work or session state may be lost.
            </Text>
            <HStack gap={2} hAlign="end" wrap="wrap">
              <Button
                label="Cancel"
                variant="ghost"
                isDisabled={stopping}
                onClick={() => setStopConfirm(null)}
              />
              <Button
                label="Force Stop"
                variant="destructive"
                isLoading={stopping}
                onClick={() => void runControl(stopConfirm)}
              />
            </HStack>
          </VStack>
        </Dialog>
      )}
    </VStack>
  );
}
