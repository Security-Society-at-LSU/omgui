import {Gauge} from 'lucide-react';
import {client} from './client';
import {useCallback, useEffect, useId, useRef, useState, useSyncExternalStore} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack, StackItem} from '@astryxdesign/core/Layout';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {Text} from '@astryxdesign/core/Text';
import {USAGE_REFRESH_MS} from '../shared/usage';
import {useDomainResource} from '../../../ui/useDomainResource';
import type {UsageAccount, UsageLimit, UsageMode, UsageProvider, UsageReport} from '../shared/api';
import {
  isStale, percent, reportedAge, resetCaption, selectedAccount, usagePeaks, usageWindows,
  type UsagePeaks,
} from './usageModel';
import type {UsageSelection, UsageSummaryProps} from './api';
import './usage.css';

interface Reading {
  loading: boolean;
  current?: UsageReport;
  lastGood?: UsageReport;
  receivedAt?: number;
}
interface Snapshot {
  history: Reading;
  live: Reading;
  now: number;
  spending?: string;
  resetError?: string;
}

let snapshot: Snapshot = {history: {loading: false}, live: {loading: false}, now: 0};
const listeners = new Set<() => void>();
const inFlight: Partial<Record<UsageMode, Promise<void>>> = {};
const viewers = {history: 0, live: 0};
const timers: Partial<Record<UsageMode, number>> = {};
let clock: number | undefined;

function update(changes: Partial<Snapshot>) {
  snapshot = {...snapshot, ...changes, now: Date.now()};
  for (const notify of listeners) notify();
}
function subscribe(mode: UsageMode, notify: () => void) {
  listeners.add(notify);
  if (clock === undefined) clock = window.setInterval(() => update({}), 60_000);
  if (viewers[mode]++ === 0) {
    void refresh(mode);
    timers[mode] = window.setInterval(() => void refresh(mode), USAGE_REFRESH_MS);
  }
  return () => {
    listeners.delete(notify);
    if (!listeners.size) { window.clearInterval(clock); clock = undefined; }
    if (--viewers[mode] === 0) window.clearInterval(timers[mode]);
  };
}

function readSnapshot() { return snapshot; }

function useUsage(mode: UsageMode) {
  const watch = useCallback((notify: () => void) => subscribe(mode, notify), [mode]);
  return useSyncExternalStore(watch, readSnapshot);
}

function refresh(mode: UsageMode, force = false) {
  if (inFlight[mode]) return inFlight[mode];
  update({[mode]: {...snapshot[mode], loading: true}});
  const work = async () => {
    let result: UsageReport;
    try {
      result = await client().usageReport(mode, force);
    } catch {
      result = {generatedAt: null, providers: [], showSummary: snapshot[mode].current?.showSummary ?? true, reportError: 'Could not read usage.'};
    }
    const previous = snapshot[mode];
    const fresh = result.reportError ? result.providers : [];
    const lastGood = !result.reportError ? result : fresh.length === 0 ? previous.lastGood : {
      ...(previous.lastGood ?? result), reportError: null,
      providers: [...(previous.lastGood?.providers ?? []).filter(old => !fresh.some(provider => provider.id === old.id)), ...fresh],
    };
    update({[mode]: {loading: false, current: result, lastGood, receivedAt: Date.now()}});
  };
  inFlight[mode] = work().finally(() => { delete inFlight[mode]; });
  return inFlight[mode];
}

async function redeem(ticket: string) {
  if (snapshot.spending) return;
  update({spending: ticket, resetError: undefined});
  try {
    await client().usageRedeemReset(ticket);
  } catch {
    update({resetError: 'Could not use a reset. Refresh usage before trying again.'});
  } finally {
    await refresh('live', true);
    if (viewers.history) void refresh('history');
    update({spending: undefined});
  }
}

function Meter({fraction, label}: {fraction: number; label: string}) {
  return <ProgressBar label={label} data-omgui-meter="" isLabelHidden value={Math.min(fraction, 1) * 100}
    formatValueLabel={() => percent(fraction)}
    variant={fraction >= 0.8 ? 'error' : fraction >= 0.5 ? 'warning' : 'neutral'} />;
}

function CompactMeters({peaks, now, stale = false}: {peaks: UsagePeaks; now: number; stale?: boolean}) {
  return <HStack className="usage-compact-meters" gap={2} paddingInline={2} role="group" aria-label="Highest reported usage per window">
    {usageWindows.map(window => {
      const peak = peaks[window];
      const period = window === '5h' ? '5-hour' : '7-day';
      const amount = peak ? percent(peak.fraction) : '—';
      const lastReported = peak?.fallbackAt !== undefined ? `, last reported ${reportedAge(peak.fallbackAt, now)}`
        : peak && (stale || peak.stale) ? ', last reported' : '';
      const label = peak ? `${period} usage: ${amount}${lastReported}` : `${period} usage not reported`;
      return <VStack key={window} gap={0.5} className="usage-meter">
        <Text type="supporting" hasTabularNumbers textWrap="nowrap" aria-label={label}>
          {window} {amount}{lastReported && '*'}
        </Text>
        {peak && <Meter fraction={peak.fraction} label={label} />}
      </VStack>;
    })}
  </HStack>;
}

function chevron(expanded = false) {
  return <Icon className="usage-row-chevron" icon={expanded ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />;
}

function useDisclosure(initiallyExpanded: boolean) {
  const [expanded, setExpanded] = useState(initiallyExpanded);
  const id = useId();
  const trigger = {
    'aria-expanded': expanded,
    'aria-controls': id,
    onClick: () => setExpanded(value => !value),
    endContent: chevron(expanded),
  };
  return {id, expanded, trigger};
}

function ProviderSummary({provider, now, stale, onOpen}: {
  provider: UsageProvider; now: number; stale: boolean; onOpen: UsageSummaryProps['onOpen'];
}) {
  const {id, expanded, trigger} = useDisclosure(false);
  return <VStack gap={0.5} className="usage-sidebar-provider" data-provider={provider.id}>
    {provider.accounts.length > 0
      ? <Button {...trigger} label={provider.name} size="sm" variant="ghost" className="usage-row-control" />
      : <StackItem className="usage-provider-name"><Text type="label">{provider.name}</Text></StackItem>}
    <CompactMeters peaks={usagePeaks(provider.accounts, now)} now={now} stale={stale} />
    <section id={id} hidden={!expanded} className="usage-sidebar-accounts" aria-label={`${provider.name} accounts`}>
      {expanded && provider.accounts.map((account, index) => <VStack key={index} gap={0.5} className="usage-sidebar-account">
        <Button label={account.label} size="sm" variant="ghost" className="usage-row-control" aria-haspopup="dialog"
          endContent={chevron()}
          onClick={() => onOpen({provider, account})} />
        <CompactMeters peaks={usagePeaks([account], now)} now={now} stale={stale} />
      </VStack>)}
    </section>
  </VStack>;
}

export function UsageSummary({onOpen, compact}: UsageSummaryProps) {
  const {history, live, now} = useUsage('history');
  const {id, expanded, trigger} = useDisclosure(true);
  const liveAt = live.receivedAt ?? 0;
  const showLive = live.current && !live.current.reportError && liveAt + USAGE_REFRESH_MS > now;
  const report = showLive ? live.current : history.lastGood ?? live.lastGood;
  const providers = report?.providers;
  const error = history.current?.reportError;
  const stale = !showLive && (!!error || (!history.lastGood && !!live.lastGood));
  const latest = liveAt > (history.receivedAt ?? 0) ? live : history;
  const showMeters = latest.current?.showSummary !== false;
  const peaks = usagePeaks(providers?.flatMap(provider => provider.accounts) ?? [], now);
  const anyStale = peaks['5h']?.stale || peaks['7d']?.stale;
  const caption = stale && providers?.length ? 'Last reported usage' : !showLive && error ? 'Usage unavailable'
    : !report ? 'Reading usage…' : !providers?.length ? 'No reported subscriptions'
    : anyStale ? '* Last reported usage' : null;
  const recorded = !showLive && !caption;
  if (compact) {
    const peak = peaks['5h'] ?? peaks['7d'];
    return <Button label="Usage" variant="ghost" icon={<Icon icon={Gauge} />} aria-haspopup="dialog" onClick={() => onOpen()}
      endContent={showMeters && peak ? <Text type="supporting" hasTabularNumbers>
        {peaks['5h'] ? '5h' : '7d'} · {percent(peak.fraction)}{peak.stale || stale ? ' · Last reported' : ''}
      </Text> : undefined} />;
  }
  return <VStack gap={1} className="usage-summary">
    <HStack gap={1} align="center" wrap="wrap" className="usage-header">
      <StackItem size="fill" className="usage-toggle-item">
        <Button {...trigger} label="Usage" size="sm" width="100%" variant="ghost" className="usage-row-control usage-toggle"
          tooltip={recorded ? 'Recorded usage' : undefined}
          icon={<Icon icon={Gauge} />}>
          <Text type="inherit" weight="semibold">Usage</Text>
        </Button>
      </StackItem>
      <Button label="Details" size="sm" variant="ghost" className="usage-details" aria-haspopup="dialog" onClick={() => onOpen()} />
    </HStack>
    {showMeters && <CompactMeters peaks={peaks} now={now} stale={stale} />}
    <section id={id} hidden={!expanded || !providers?.length} aria-label="Usage providers">
      {expanded && providers?.length ? <VStack gap={1} isScrollable className="usage-sidebar-providers">
        {providers.map(provider => <ProviderSummary key={provider.id} provider={provider} now={now} stale={stale} onOpen={onOpen} />)}
      </VStack> : null}
    </section>
    {caption && <Text type="supporting" role="status" className="usage-summary-note">{caption}</Text>}
  </VStack>;
}

function note(message: string) {
  return <Text type="supporting">{message}</Text>;
}

function LimitRow({limit, now, stale}: {limit: UsageLimit; now: number; stale: boolean}) {
  const {label, fraction, resetsAt, reportedAt} = limit;
  const lastReported = limit.stale && reportedAt !== null ? ` · last reported ${reportedAge(reportedAt, now)}`
    : stale || isStale(limit, now) ? ' · last reported' : '';
  const amount = fraction === null ? 'Not reported' : `${percent(fraction)} used${lastReported}`;
  return <VStack gap={0.5} className="usage-limit">
    <HStack gap={2} justify="between" align="center">
      <Text>{label}</Text>
      {note(amount)}
    </HStack>
    {fraction !== null && <Meter fraction={fraction} label={`${label}: ${amount}`} />}
    {resetsAt !== null && note(resetCaption(resetsAt, now))}
  </VStack>;
}

function AccountRow({account, now, spending, recorded, selected = false}: {
  account: UsageAccount; now: number; spending?: string; recorded: boolean; selected?: boolean;
}) {
  const {status, savedResets, usableResets, resetTarget, resetExpiresAt, resetUnavailable} = account;
  const reported = status === 'report' || status === 'unlinked-report';
  const resetLabel = savedResets === 0 ? 'No saved resets' : `${savedResets} saved ${savedResets === 1 ? 'reset' : 'resets'}${usableResets ? `, ${usableResets} usable now` : ''}`;
  const canRedeem = usableResets > 0 && !recorded && !!resetTarget && resetExpiresAt !== undefined && now < resetExpiresAt;
  const reason = usableResets === 0 ? null : recorded || resetUnavailable === 'refresh-required' ||
    (resetExpiresAt !== undefined && now >= resetExpiresAt) ? 'Refresh usage to check whether this reset is still available.'
    : !canRedeem ? 'This report has no valid credential ID for a reset. Refresh usage or sign in again.' : null;
  const busy = canRedeem && resetTarget === spending;
  return <VStack gap={2} className="usage-account" aria-current={selected || undefined}>
    <HStack gap={2} align="center" justify="between">
      <VStack gap={0.5}>
        {selected && <Text type="supporting" color="accent">Selected account</Text>}
        <Text as="h3" tabIndex={selected ? -1 : undefined}>{account.label}</Text>
        {status === 'unlinked-report' && note('Unlinked quota report')}
        {status === 'unlinked-sign-in' && note('Unlinked sign-in')}
        {reported && (!recorded || usableResets > 0) && note(resetLabel)}
        {reported && reason && note(reason)}
      </VStack>
      {canRedeem && resetTarget && <Button label={busy ? 'Using…' : 'Use a reset'} size="sm" isLoading={busy}
        isDisabled={!!spending && !busy} clickAction={() => redeem(resetTarget)} />}
    </HStack>
    {account.limits.length === 0 && note('Quota not reported')}
    {account.limits.map((limit, index) => <LimitRow key={index} limit={limit} now={now} stale={recorded} />)}
  </VStack>;
}

function Providers({providers, now, spending, recorded = false, selection, selected}: {
  providers: UsageProvider[]; now: number; spending?: string; recorded?: boolean;
  selection?: UsageSelection; selected?: UsageAccount;
}) {
  return <VStack gap={2}>
    {providers.map(provider => {
      const unlinked = provider.accounts.some(account => account.status.startsWith('unlinked-'));
      const count = provider.accounts.length;
      return <details key={provider.id} className="usage-provider" open={!selection || selection.provider.id === provider.id}>
        <summary><Text>{provider.name} · {unlinked ? 'accounts and unlinked entries' : `${count} ${count === 1 ? 'account' : 'accounts'}`}</Text></summary>
        {provider.accounts.map((account, index) => <AccountRow key={index} account={account} selected={account === selected} now={now} spending={spending} recorded={recorded} />)}
        {provider.capacity && <Text type="supporting" className="usage-capacity">Pooled capacity: {provider.capacity}</Text>}
      </details>;
    })}
  </VStack>;
}

function SessionTotals({session, revision}: {session: string | null; revision: number}) {
  const load = useCallback(() => session ? client().sessionUsage(session) : undefined, [session, revision]);
  const {value, error} = useDomainResource(load);
  if (!session) return note('Select a session to see its spend and tokens.');
  if (error !== undefined) return <Text role="alert">Could not read saved session usage.</Text>;
  if (!value) return <Text role="status">Reading saved session usage…</Text>;
  const {cost, tokens} = value;
  const amount = cost.value === null ? 'Not reported' : `$${cost.value.toFixed(4)}${cost.partial ? ' (partial)' : ''}`;
  const count = tokens.value === null ? 'Not reported' : `${tokens.value.toLocaleString()}${tokens.partial ? ' (partial)' : ''}`;
  return <Text>Session · {amount} · {count} tokens</Text>;
}

const updatedTime = new Intl.DateTimeFormat(undefined, {dateStyle: 'medium', timeStyle: 'short'});

export function UsagePanel({selection, session = null, revision = 0}: {selection?: UsageSelection; session?: string | null; revision?: number}) {
  const panel = useRef<HTMLDivElement>(null);
  const didFocus = useRef(false);
  const {live, history, now, spending, resetError} = useUsage('live');
  const report = live.current;
  const failed = !!report?.reportError;
  const fallback = failed ? live.lastGood ?? history.lastGood : !report ? history.lastGood : undefined;
  const updated = !failed && report?.generatedAt != null ? `Updated ${updatedTime.format(report.generatedAt)}` : '';
  const selected = selection && selectedAccount(selection, fallback ?? report);
  const unmatched = selection && !selected;
  const selectionView = unmatched ? 'snapshot' : fallback ? 'recorded' : 'current';
  useEffect(() => {
    if (!selection) return;
    const frame = requestAnimationFrame(() => {
      if (didFocus.current && document.activeElement !== document.body) return;
      const heading = panel.current?.querySelector<HTMLElement>('.usage-account[aria-current] h3');
      heading?.focus({preventScroll: true});
      heading?.scrollIntoView({block: 'nearest'});
      didFocus.current = !!heading;
    });
    return () => cancelAnimationFrame(frame);
  }, [selection, selectionView]);
  return <VStack ref={panel} gap={3} className="usage-panel">
    <HStack gap={2} align="center" justify="between" wrap="wrap">
      <Text type="supporting" role="status">{live.loading || !report ? 'Reading subscriptions and usage…' : updated}</Text>
      <Button label="Refresh" size="sm" isLoading={live.loading} isDisabled={!!spending} onClick={() => void refresh('live', true)} />
    </HStack>
    <SessionTotals session={session} revision={revision} />
    {note('Account limits span chats. Session totals cover this chat.')}
    {resetError && <Text role="alert" className="usage-error">{resetError}</Text>}
    {report?.reportError && <Text role="alert" className="usage-error">{report.reportError}</Text>}
    {report && !failed && report.providers.length === 0 && <Text color="secondary">No subscriptions or usage reported.</Text>}
    {unmatched && <section aria-label="Selected recorded account" className="usage-recorded">
      <Text>{selection.provider.name} · Last reported usage</Text>
      {note('This account could not be identified in the current report.')}
      <AccountRow account={selection.account} now={now} recorded selected />
    </section>}
    {report && <Providers providers={report.providers} now={now} spending={spending} selection={selection} selected={!fallback ? selected : undefined} />}
    {fallback && fallback.providers.length > 0 && <section aria-label="Last reported usage" className="usage-recorded">
      <VStack gap={2}>
        <Text as="h3">Last reported usage</Text>
        <Providers providers={fallback.providers} now={now} selection={selection} selected={selected} recorded />
      </VStack>
    </section>}
  </VStack>;
}
