import {client} from './client';
import {useSlots} from './slots';
import {type ReactNode, useEffect, useMemo, useRef, useState} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {TileTabs} from '../../../ui/TileTabs';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {Transcript} from '../../transcript/shared/api';
import type {AgentItem, AgentPresence, BackgroundJobItem} from '../shared/api';
import {isLatestNotice, isNotice, latestToolIndex} from '../../transcript/shared/api';
import {
  AGENT_TAIL_LINES,
  agentCountsByPresence,
  chooseInitialAgentPresence,
  filterAgentsByPresence,
  formatDurationMs,
  formatTimestampMs,
  runningJobCount,
  tailLines,
  toneClassName,
  usePanelNavigationGuard,
  useSessionActivity,
} from './sessionActivityModel';
import {errorMessage} from '../../../app/shared/errorMessage';
import {paintAnsiRange} from '../../../ui/ansiText';
import {parseAnsiOutput, type AnsiOutput} from '../../../ui/ansi';
import './sessionActivity.css';

interface PanelProps {
  sessionId: string | null;
  shown: boolean;
}

interface LiveAgentsProps extends PanelProps {
  onSelectSession: (sessionId: string) => void;
}

function useExpandedNodes() {
  const [ids, setIds] = useState(() => new Set<number>());
  function toggle(id: number) {
    setIds(previous => {
      const next = new Set(previous);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  }
  return {ids, setIds, toggle};
}

type NodeAction = 'detach' | 'stop';

function useActivityPanel({sessionId, shown}: PanelProps, view: 'agents' | 'jobs') {
  const {current: {snapshot, error}, refresh} = useSessionActivity(sessionId, shown, view);
  const expanded = useExpandedNodes();
  const showAll = useExpandedNodes();
  const [busy, setBusy] = useState<Partial<Record<number, NodeAction>>>({});
  const [actionError, setActionError] = useState<string>();
  const canNavigate = usePanelNavigationGuard();

  async function run(nodeId: number, kind: NodeAction, onDetach?: (id: string) => void) {
    if (!sessionId) return;
    setActionError(undefined);
    setBusy(prev => ({...prev, [nodeId]: kind}));
    try {
      if (kind === 'stop') {
        await client().sessionJobStop(sessionId, nodeId);
      } else {
        const id = await client().sessionAgentDetach(sessionId, nodeId);
        if (id && canNavigate.current) onDetach?.(id);
      }
      refresh();
    } catch (cause) {
      setActionError(errorMessage(cause));
    } finally {
      setBusy(prev => {
        const next = {...prev};
        delete next[nodeId];
        return next;
      });
    }
  }

  return {
    view, snapshot, refresh, expanded, showAll, busy, run,
    loading: !snapshot && !error,
    error: actionError ?? error,
  };
}

type ActivityPanel = ReturnType<typeof useActivityPanel>;
type ActivityItem = AgentItem | BackgroundJobItem;

function ActivityList({panel, empty, children}: {
  panel: ActivityPanel;
  empty: string;
  children: ReactNode[];
}) {
  const agents = panel.view === 'agents';
  return (
    <>
      {panel.snapshot?.waitBlocked && (
        <section className="activity-wait-banner" role="status">
          <Text type="supporting" className="activity-tone-warn">
            {agents ? 'Current turn is waiting on active subagent output.' : 'Current turn is wait-blocked by background work.'}
          </Text>
        </section>
      )}
      {panel.error && <Text type="supporting" role="alert" className="activity-error">{panel.error}</Text>}
      {panel.loading ? (
        <Spinner label={agents ? 'Loading live agents…' : 'Loading background jobs…'} />
      ) : children.length ? (
        <VStack gap={2} className="activity-list">{children}</VStack>
      ) : (
        <Text color="secondary">{empty}</Text>
      )}
    </>
  );
}

function Elapsed({elapsedMs, sampledAt, running}: {
  elapsedMs: number;
  sampledAt: number;
  running: boolean;
}) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!running) return;
    const tick = () => setNow(Date.now());
    tick();
    const timer = window.setInterval(tick, 1_000);
    return () => window.clearInterval(timer);
  }, [running]);
  return (
    <Text type="supporting" color="secondary" hasTabularNumbers>
      {formatDurationMs(elapsedMs + (running ? Math.max(0, now - sampledAt) : 0))}
    </Text>
  );
}

function jobOutputPreview(output: AnsiOutput) {
  const text = output.text.trimEnd();
  if (!text) return null;
  const line = text.slice(text.lastIndexOf('\n') + 1).trimStart();
  const start = text.length - line.length;
  let end = start;
  for (let count = 0; count < 200 && end < text.length; count++) {
    end += text.codePointAt(end)! > 0xffff ? 2 : 1;
  }
  return <>{paintAnsiRange(output, start, end)}{end < text.length ? '…' : null}</>;
}

interface ItemProps {
  item: ActivityItem;
  panel: ActivityPanel;
}

function StopButton({item, panel}: ItemProps) {
  if (!item.canStop) return null;
  const action = panel.busy[item.nodeId];
  const [label, pending] = panel.view === 'agents' ? ['Stop', 'Stopping…'] : ['Cancel', 'Cancelling…'];
  return (
    <Button size="sm" variant="destructive" label={action === 'stop' ? pending : label}
      isDisabled={Boolean(action)} onClick={() => void panel.run(item.nodeId, 'stop')} />
  );
}

function ItemHeader({item, panel}: ItemProps) {
  const agent = panel.view === 'agents';
  return (
    <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
      <StackItem size="fill" className={agent ? 'agent-name' : undefined}>
        <Text weight="semibold" maxLines={2} className="activity-title">{item.title}</Text>
      </StackItem>
      <HStack gap={2} wrap="wrap" vAlign="center">
        <Text type="supporting" className={toneClassName(item.tone)}>{item.statusLabel}</Text>
        {item.waitingOn && <Text type="supporting" className="activity-tone-warn">Wait-blocked</Text>}
        {'delegatedAccess' in item && item.delegatedAccess && (
          <Text type="supporting" color="secondary">{item.delegatedAccess}</Text>
        )}
        {item.detached && <Text type="supporting" color="secondary">Detached</Text>}
        {item.exitCode !== undefined && <Text type="supporting" color="secondary">exit {item.exitCode}</Text>}
        {item.elapsedMs !== undefined && panel.snapshot && (
          <Elapsed elapsedMs={item.elapsedMs} sampledAt={panel.snapshot.nowMs} running={item.running} />
        )}
        {!agent && <StopButton item={item} panel={panel} />}
      </HStack>
    </HStack>
  );
}

function OutputSection({item, panel, sessionId}: ItemProps & {sessionId?: string}) {
  const {nodeId, output, outputPreview: preview} = item;
  const expanded = panel.expanded.ids.has(nodeId);
  const showAll = panel.showAll.ids.has(nodeId);
  const shell = panel.view === 'jobs';
  const fullOutput = 'fullOutput' in item ? item.fullOutput : undefined;
  const {FullOutputAction} = useSlots();
  const terminal = useMemo(() => shell ? parseAnsiOutput(output) : undefined, [shell, output]);
  const text = terminal?.text ?? output;
  if (!text && (terminal || !preview)) return <FullOutputAction sessionId={sessionId} output={fullOutput} />;
  const collapsed = expanded ? null : terminal && text !== output ? jobOutputPreview(terminal) : preview;
  const tail = expanded ? tailLines(text, showAll ? Infinity : AGENT_TAIL_LINES) : undefined;

  return (
    <VStack gap={1} className="activity-output">
      {collapsed && (
        <Text type="supporting" color="secondary" maxLines={2}>
          {collapsed}
        </Text>
      )}
      <HStack gap={2} wrap="wrap" vAlign="center">
        <Button
          size="sm"
          variant="ghost"
          label={expanded ? 'Collapse output' : 'Expand output'}
          onClick={() => panel.expanded.toggle(nodeId)}
        />
        {tail && (tail.truncated || showAll) && (
          <Button
            size="sm"
            variant="ghost"
            label={showAll ? `Show last ${AGENT_TAIL_LINES} lines`
              : fullOutput ? `Show all ${tail.totalLines} preview lines` : `Show all (${tail.totalLines} lines)`}
            onClick={() => panel.showAll.toggle(nodeId)}
          />
        )}
      </HStack>
      {tail && (
        <pre className="activity-output-pre">
          {tail.shown ? terminal?.spans ? paintAnsiRange(terminal, text.length - tail.shown.length) : tail.shown : '(no output)'}
        </pre>
      )}
      {expanded && <FullOutputAction sessionId={sessionId} output={fullOutput} />}
    </VStack>
  );
}

function formatAgentSummary({summary}: AgentItem) {
  if (!summary) return '';
  const {modelShort, model, totalTokens, contextPercent, costLabel, activity} = summary;
  return [
    modelShort ?? model,
    totalTokens !== undefined && `${totalTokens.toLocaleString()} tok`,
    contextPercent !== undefined && `${contextPercent}% ctx`,
    costLabel,
    activity,
  ].filter(Boolean).join(' · ');
}

function TranscriptPreview({sessionId, agent, refreshVersion}: {
  sessionId: string;
  agent: AgentItem;
  refreshVersion: number;
}) {
  const {MessageContent} = useSlots();
  const {nodeId, childSessionId, hasTranscript, canOpen, presence} = agent;
  const available = Boolean(childSessionId || hasTranscript || canOpen);
  const [preview, setPreview] = useState<Transcript['messages']>();
  const [error, setError] = useState<string>();

  useEffect(() => {
    if (!available) return;
    let active = true;
    let timer: number | undefined;
    async function read() {
      try {
        const messages = await client().sessionAgentTranscriptPreview(sessionId, nodeId);
        if (!active) return;
        setPreview(messages);
        setError(undefined);
        if (presence === 'live') timer = window.setTimeout(read, 2_500);
      } catch (cause) {
        if (active) setError(errorMessage(cause));
      }
    }
    void read();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [sessionId, nodeId, childSessionId, hasTranscript, available, presence, refreshVersion]);

  if (!available) {
    return <Text type="supporting" color="secondary">No transcript available.</Text>;
  }
  if (error) return <Text type="supporting" className="activity-error">{error}</Text>;
  if (preview === undefined) return <Spinner label="Loading transcript preview…" />;
  if (!preview.length) return <Text type="supporting" color="secondary">No transcript messages yet.</Text>;
  const latest = latestToolIndex(preview);
  return (
    <VStack as="section" gap={1} padding={2} className="agent-transcript-preview" aria-label="Transcript preview">
      {preview.map(({id, role, text, activity}, index) => activity || isNotice(role) ? (
        <MessageContent key={id} role={role} text={text} activity={activity}
          autoExpandPreview={index === latest || isLatestNotice(preview, index)} working={presence === 'live'} />
      ) : (
        <Text key={id} as="p" type="supporting" className="agent-transcript-text">{text}</Text>
      ))}
    </VStack>
  );
}

interface AgentCardProps {
  agent: AgentItem;
  panel: ActivityPanel;
  sessionId: string | null;
  previews: ReturnType<typeof useExpandedNodes>;
  details: ReturnType<typeof useExpandedNodes>;
  refreshVersion: number;
  onSelectSession: (id: string) => void;
  openTranscript: (agent: AgentItem) => void;
}

function AgentCard({
  agent, panel, sessionId, previews, details, refreshVersion, onSelectSession, openTranscript,
}: AgentCardProps) {
  const {nodeId, childSessionId} = agent;
  const previewOpen = previews.ids.has(nodeId);
  const detailsOpen = details.ids.has(nodeId);
  const action = panel.busy[nodeId];
  const busy = Boolean(action);
  const summary = formatAgentSummary(agent);

  return (
    <VStack as="article" gap={2} padding={2} className="agent-row" data-wait-blocked={agent.waitingOn ? 'true' : undefined}>
      <ItemHeader item={agent} panel={panel} />
      {summary && <Text type="supporting" color="secondary" className="activity-summary-line">{summary}</Text>}
      <HStack gap={1} wrap="wrap" vAlign="center" className="agent-actions">
        {agent.canOpenSession && childSessionId && (
          <Button size="sm" variant="secondary" label="Open" isDisabled={busy} onClick={() => onSelectSession(childSessionId)} />
        )}
        <Button
          size="sm"
          variant="ghost"
          icon={<Icon icon={previewOpen ? 'chevronDown' : 'chevronRight'} size="xsm" />}
          label="Preview"
          aria-label={`${previewOpen ? 'Collapse' : 'Expand'} transcript preview for ${agent.title}`}
          aria-expanded={previewOpen}
          onClick={() => previews.toggle(nodeId)}
        />
        {agent.hasTranscript && (
          <Button size="sm" variant="secondary" label="Transcript" isDisabled={busy} onClick={() => openTranscript(agent)} />
        )}
        {agent.details && agent.details.sections.length > 0 && (
          <Button size="sm" variant="ghost" label={detailsOpen ? 'Hide details' : 'Details'}
            aria-expanded={detailsOpen} onClick={() => details.toggle(nodeId)} />
        )}
        {agent.canDetach && (
          <Button size="sm" variant="secondary" label={action === 'detach' ? 'Detaching…' : 'Detach'}
            isDisabled={busy} onClick={() => void panel.run(nodeId, 'detach', onSelectSession)} />
        )}
        <StopButton item={agent} panel={panel} />
      </HStack>

      {previewOpen && sessionId && (
        <TranscriptPreview sessionId={sessionId} agent={agent} refreshVersion={refreshVersion} />
      )}

      {detailsOpen && agent.details && (
        <VStack gap={2} className="activity-details">
          {agent.details.sections.map(section => (
            <VStack key={section.title} gap={1} className="activity-detail-section">
              <Text type="label" weight="semibold">
                {section.title}
              </Text>
              {section.fields.map(field => {
                const timestamp = field.timestampMs ? formatTimestampMs(field.timestampMs) : '';
                const displayValue = timestamp && timestamp !== field.value
                  ? `${field.value} (${timestamp})`
                  : field.value;
                return (
                  <section key={`${section.title}:${field.label}`} className="activity-detail-row">
                    <Text type="supporting" color="secondary">
                      {field.label}
                    </Text>
                    <Text type="supporting" className="activity-detail-value">
                      {displayValue}
                    </Text>
                  </section>
                );
              })}
            </VStack>
          ))}
        </VStack>
      )}

      <OutputSection item={agent} panel={panel} />
    </VStack>
  );
}

export function LiveAgentsPanel(props: LiveAgentsProps) {
  return <LiveAgentsContent key={props.sessionId ?? ''} {...props} />;
}

function LiveAgentsContent(props: LiveAgentsProps) {
  const {sessionId, shown, onSelectSession} = props;
  const {MessageContent} = useSlots();
  const panel = useActivityPanel(props, 'agents');
  const {snapshot, refresh} = panel;
  const [presence, setPresence] = useState<AgentPresence>('live');
  const pickedPresenceRef = useRef(false);
  const previews = useExpandedNodes();
  const details = useExpandedNodes();
  const [refreshVersion, setRefreshVersion] = useState(0);
  const [modal, setModal] = useState<{title: string; transcript?: Transcript; error?: string}>();
  const transcriptRequest = useRef(0);

  function onOpenChange(open: boolean) {
    if (open) return;
    transcriptRequest.current++;
    setModal(undefined);
  }

  async function openTranscript(agent: AgentItem) {
    if (!sessionId) return;
    const request = ++transcriptRequest.current;
    const title = agent.fullTitle ?? agent.title;
    setModal({title});
    try {
      const payload = await client().sessionAgentTranscript(sessionId, agent.nodeId);
      if (request === transcriptRequest.current) setModal(payload);
    } catch (cause) {
      if (request === transcriptRequest.current) setModal({title, error: errorMessage(cause)});
    }
  }

  useEffect(() => {
    if (snapshot && !pickedPresenceRef.current) {
      pickedPresenceRef.current = true;
      setPresence(chooseInitialAgentPresence(snapshot.agents));
    }
  }, [snapshot]);

  const agents = snapshot?.agents ?? [];
  const counts = agentCountsByPresence(agents);
  const visibleAgents = filterAgentsByPresence(agents, presence);
  const allExpanded = agents.length > 0 && agents.every(agent => previews.ids.has(agent.nodeId));

  return (
    <section className="activity-tile agents-tile" aria-label="Agents">
      <header className="agents-toolbar">
        <TileTabs label="Agent presence" value={presence} onChange={next => { pickedPresenceRef.current = true; setPresence(next); }} options={[
          {value: 'live', label: `Live (${counts.live})`}, {value: 'idle', label: `Idle (${counts.idle})`},
          {value: 'asleep', label: `Asleep (${counts.asleep})`},
        ]} />
        {sessionId && <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
          <HStack gap={2} vAlign="center">
            <Heading level={2}>Agents</Heading>
            {counts.live > 0 && <Badge label={counts.live} variant="neutral" />}
          </HStack>
          <HStack gap={1} wrap="wrap" vAlign="center">
            <Button
              size="sm"
              variant="ghost"
              label={allExpanded ? 'Collapse All' : 'Expand All'}
              tooltip="Toggle transcript previews across all agent tabs"
              isDisabled={!agents.length}
              onClick={() => previews.setIds(allExpanded ? new Set() : new Set(agents.map(agent => agent.nodeId)))}
            />
            <Button size="sm" variant="ghost" label="Refresh" onClick={() => {
              refresh();
              setRefreshVersion(version => version + 1);
            }} />
          </HStack>
        </HStack>}
      </header>

      {!sessionId ? (
        <VStack gap={2} hAlign="center" className="agents-intro">
          <Icon icon="viewColumns" size="lg" color="secondary" />
          <Heading level={3}>No session selected</Heading>
          <Text color="secondary">Select a chat to view its {presence} agents.</Text>
        </VStack>
      ) : (
        <ActivityList panel={panel} empty={`No ${presence} agents in this session.`}>
          {visibleAgents.map(agent => (
            <AgentCard key={agent.nodeId} agent={agent} panel={panel} sessionId={shown ? sessionId : null}
              previews={previews} details={details} refreshVersion={refreshVersion}
              onSelectSession={onSelectSession} openTranscript={openTranscript} />
          ))}
        </ActivityList>
      )}

      {sessionId && modal && (
        <Dialog isOpen aria-label={`Agent transcript: ${modal.title}`} width="min(90vw, 48rem)"
          maxHeight="85dvh" onOpenChange={onOpenChange}>
          <DialogHeader title={modal.title} onOpenChange={onOpenChange} />
          <section className="agent-transcript-dialog">
            {modal.error !== undefined ? (
              <Text role="alert" className="activity-error">{modal.error}</Text>
            ) : !modal.transcript ? (
              <Spinner label="Loading transcript…" />
            ) : !modal.transcript.messages.length ? (
              <Text color="secondary">No transcript messages yet.</Text>
            ) : (
              modal.transcript.messages.map(({id, role, text, activity}, index, messages) => (
                <VStack key={id} gap={1}>
                  <Text type="label" color="secondary">{role}</Text>
                  <MessageContent role={role} text={text} activity={activity}
                    sessionId={role === 'assistant' ? sessionId : undefined}
                    autoExpandPreview={isLatestNotice(messages, index)}
                    working={modal.transcript?.working} />
                </VStack>
              ))
            )}
          </section>
        </Dialog>
      )}
    </section>
  );
}

export function BackgroundJobsPanel(props: PanelProps) {
  return <BackgroundJobsContent key={props.sessionId ?? ''} {...props} />;
}

function BackgroundJobsContent(props: PanelProps) {
  const {sessionId} = props;
  const panel = useActivityPanel(props, 'jobs');
  const {snapshot, refresh} = panel;

  if (!sessionId) {
    return (
      <section className="activity-tile" aria-label="Jobs">
        <Heading level={2}>Jobs</Heading>
        <Text color="secondary">Select a session to monitor background shell jobs.</Text>
      </section>
    );
  }

  const jobs = snapshot?.jobs ?? [];
  const running = runningJobCount(jobs);

  return (
    <section className="activity-tile" aria-label="Jobs">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <HStack gap={2} vAlign="center">
          <Heading level={2}>Jobs</Heading>
          {running > 0 && (
            <HStack gap={1} vAlign="center">
              <Badge label={running} variant="neutral" />
              <Text type="supporting" color="secondary">running</Text>
            </HStack>
          )}
        </HStack>
        <Button size="sm" variant="ghost" label="Refresh" onClick={refresh} />
      </HStack>

      <ActivityList panel={panel} empty="No background jobs in this session.">
        {jobs.map(job => (
          <Card key={job.nodeId} className="activity-card" data-wait-blocked={job.waitingOn ? 'true' : undefined}>
            <ItemHeader item={job} panel={panel} />
            <OutputSection item={job} panel={panel} sessionId={sessionId} />
          </Card>
        ))}
      </ActivityList>
    </section>
  );
}
