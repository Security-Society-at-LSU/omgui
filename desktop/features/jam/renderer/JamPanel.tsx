import {Activity, useState} from 'react';
import {Banner, Button, HStack, Heading, ProgressBar, RadioList, RadioListItem, Selector, Text, VStack} from '@astryxdesign/core';
import {ActionDialog, Dialog} from '../../../ui/TileDialog';
import {TileTabs} from '../../../ui/TileTabs';
import {useFormAction} from '../../../ui/useFormAction';
import type {JamAction, JamIncident, JamPermission, JamRun} from '../shared/api';
import {client} from './client';
import {JamBoard} from './JamBoard';
import {JamGraph} from './JamGraph';
import {JamLibrary} from './JamLibrary';
import {JamProgramReviews} from './JamProgramReviews';
import {useJamActions, useJamSession} from './jamSession';
import './jamPanel.css';

type RunCommand = 'pause' | 'resume' | 'cancel' | 'rerun';
const commands = {pause: 'Pause', resume: 'Resume', cancel: 'Cancel run', rerun: 'Run again'};
const live = (run: JamRun) => run.state === 'running' || run.state === 'paused';

const permissionLabels = {ask: 'Ask first', tools: 'Auto agents', full: 'Full access'};

function JamPermissions({sessionId, current, refresh}: {
  sessionId: string; current: JamPermission; refresh: () => Promise<void>;
}) {
  const [mode, setMode] = useState<JamPermission>();
  const {busy, run, feedback, clear} = useFormAction();

  function apply(mode: JamPermission) {
    void run(async () => {
      await client().jamLibrary(sessionId, {kind: 'permissions', mode});
      await refresh();
      setMode(undefined);
    });
  }

  return <>
    <Button size="sm" label={`Permissions: ${permissionLabels[current]}`} aria-haspopup="dialog"
      onClick={() => { clear(); setMode(current); }} />
    {mode && <ActionDialog title="Jam permissions" purpose="form" onCancel={() => setMode(undefined)}
      confirm={{label: 'Apply permissions', variant: 'primary', isDisabled: mode === current, isLoading: busy, onClick: () => apply(mode)}}>
      <RadioList label="Board access" isLabelHidden value={mode} isDisabled={busy} onChange={value => setMode(value as JamPermission)}>
        <RadioListItem value="ask" label={permissionLabels.ask} description="Ask before agents use tools or new programs run." />
        <RadioListItem value="tools" label={permissionLabels.tools} description="Allow agent edits. Shell commands and new programs still need approval." />
        <RadioListItem value="full" label={permissionLabels.full} description="Allow full-access agents and run pending and future programs without approval." />
      </RadioList>
      <Text type="supporting">Applies to this board and sets the default for new Jams. Running agents keep their access. New agents are still limited by the graph and lead.</Text>
      {feedback.error && <Text role="alert">{feedback.error}</Text>}
    </ActionDialog>}
  </>;
}

function RunControls({run, hasLiveRun, act}: {run: JamRun; hasLiveRun: boolean; act: (action: JamAction) => Promise<void>}) {
  const [confirm, setConfirm] = useState<RunCommand>();
  const {run: submit, pending, error} = useJamActions(act);
  function apply(kind: RunCommand) {
    setConfirm(undefined);
    void submit({kind, run: run.id}, 'control');
  }
  function button(kind: RunCommand, ask = false) {
    return <Button size="sm" label={commands[kind]} isDisabled={pending.size > 0}
      onClick={() => ask ? setConfirm(kind) : apply(kind)} />;
  }
  return <>
    {error && <Text role="alert">{error}</Text>}
    {live(run) ? <>{button(run.state === 'running' ? 'pause' : 'resume')}{button('cancel', true)}</>
      : !hasLiveRun && button('rerun', true)}
    {confirm && <Dialog aria-label={commands[confirm]} isOpen onOpenChange={open => { if (!open) setConfirm(undefined); }}>
      <VStack gap={3}>
        <Text weight="semibold">{confirm === 'cancel' ? `Cancel ${run.title}?` : `Run ${run.title} again?`}</Text>
        <Text>{confirm === 'cancel' ? 'This stops the active run.' : 'This starts a new run of this graph with the Jam’s current permissions.'}</Text>
        <HStack justify="end" gap={2} wrap="wrap">
          <Button label="Back" variant="ghost" onClick={() => setConfirm(undefined)} />
          <Button label={commands[confirm]} onClick={() => apply(confirm)} />
        </HStack>
      </VStack>
    </Dialog>}
  </>;
}

function IncidentCallout({run, incident, act}: {run: string; incident: JamIncident; act: (action: JamAction) => Promise<void>}) {
  const {run: submit, pending, error} = useJamActions(act);
  function apply(option: string) {
    if (option === 'Cancel run') return void submit({kind: 'cancel', run}, 'incident');
    const action = option === 'Retry' ? 'retry' : option === 'Fail node' ? 'fail' : 'skip';
    const resolution = {kind: 'resolve', run, incident: incident.id, action} as const;
    void submit(action === 'skip' ? {...resolution, outcome: option.slice('Skip as '.length)} : resolution, 'incident');
  }

  return <Banner status="error" container="section" role="alert" title={`Jam node ${incident.path} is on hold`}
    description={<>{incident.detail}{error && <Text role="alert">{error}</Text>}</>}
    endContent={incident.options.map(option => <Button key={option} size="sm"
      label={option} isDisabled={pending.size > 0} onClick={() => apply(option)} />)} />;
}

function JamEmpty({title, children}: {title: string; children: string}) {
  return <VStack gap={3} padding={3}>
    <Heading level={2}>{title}</Heading>
    <Text color="secondary">{children}</Text>
  </VStack>;
}

function JamTabs({page, select, unread = 0}: {page: string; select: (value: string) => void; unread?: number}) {
  return <TileTabs label="Jam view" value={page} onChange={select}
    options={[{value: 'board', label: unread ? `Board ${unread}` : 'Board'}, {value: 'graph', label: 'Graph'}]} />;
}

function SessionJam({sessionId, page, setPage}: {sessionId: string; page: string; setPage: (value: string) => void}) {
  const {state: {snapshot, error, detail}, act, refresh, setDetail} = useJamSession(sessionId);
  const [visitedBoth, setVisitedBoth] = useState(false);
  const runs = snapshot?.runs;
  const active = runs?.find(live);
  const primary = active ?? runs?.[0];
  const graphRun = (detail ? runs?.find(item => item.id === detail) : undefined) ?? primary;
  const run = page === 'graph' ? graphRun : primary;
  const unread = snapshot?.posts.reduce((n, post) => n + Number(post.unread), 0) ?? 0;
  const completed = run?.detailed ? run.nodes.reduce((n, node) => n + Number(node.state === 'done' || node.state === 'failed'), 0) : 0;

  function showStartedRun() {
    setPage('graph');
    setVisitedBoth(true);
    void setDetail(null, {refresh: true});
  }

  return <>
    <VStack className="jam-incidents" gap={0}>
      <JamProgramReviews sessionId={sessionId} />
      {active?.detailed && active.openIncidents > 0 && active.incidents.map(incident => incident.resolved === null
        ? <IncidentCallout key={`${active.id}:${incident.id}`} run={active.id} incident={incident} act={act} /> : null)}
    </VStack>
    <HStack as="header" className="jam-toolbar" align="center" wrap="wrap" gap={2}>
      <JamTabs page={page} unread={unread} select={next => { setVisitedBoth(true); setPage(next); }} />
      <JamLibrary sessionId={sessionId} hasLiveRun={!!active} onRun={showStartedRun} />
      {snapshot?.permissions && <JamPermissions sessionId={sessionId} current={snapshot.permissions} refresh={refresh} />}
      {run && <>
        <Text className="jam-run-state" data-state={run.state}>{run.state}</Text>
        {run.detailed && run.nodes.length > 0 && <HStack className="jam-progress" gap={2} align="center">
          <ProgressBar label="Completed nodes" isLabelHidden max={run.nodes.length} value={completed}
            variant={run.state === 'failed' ? 'error' : run.state === 'finished' ? 'success' : 'accent'} />
          <Text type="supporting">{completed}/{run.nodes.length}</Text>
        </HStack>}
        <HStack className="jam-actions" align="center" wrap="wrap" gap={2}>
          {page === 'graph' && runs && runs.length > 1 && <Selector label="Run history" isLabelHidden value={run.id} size="sm" variant="ghost"
            options={runs.map(item => ({value: item.id, label: `${item.title} · ${item.id}`}))}
            onChange={id => void setDetail(id === primary?.id ? null : id ?? null)} />}
          <RunControls key={run.id} run={run} act={act} hasLiveRun={!!active} />
        </HStack>
      </>}
    </HStack>
    {error && <HStack className="jam-notice" gap={2} align="center" wrap="wrap"><Text role="alert">{error}</Text><Button label="Retry" size="sm" onClick={() => void refresh()} /></HStack>}
    {!snapshot ? !error && <Text className="jam-notice" role="status">Loading Jam…</Text>
      : !snapshot.root ? <JamEmpty title="No Jam in this conversation">Send a message containing “jammin” to start one.</JamEmpty>
      : <>
        {(page === 'board' || visitedBoth) && <Activity mode={page === 'board' ? 'visible' : 'hidden'}>
          <JamBoard key={snapshot.root} snapshot={snapshot} act={act} />
        </Activity>}
        {(page === 'graph' || visitedBoth) && <Activity mode={page === 'graph' ? 'visible' : 'hidden'}>
          {graphRun ? <>
            <Text className="jam-run-banner" data-state={graphRun.state}>{graphRun.title} · {graphRun.state}{graphRun.outcome ? ` with outcome ${graphRun.outcome}` : ''}</Text>
            {graphRun.detailed ? <JamGraph key={graphRun.id} run={graphRun} act={act} />
              : <Text className="jam-notice" role="status">Loading run…</Text>}
          </> : <JamEmpty title="No graph runs yet">Open a saved jam or ask the lead to create a graph in this conversation.</JamEmpty>}
        </Activity>}
      </>}
  </>;
}

export function jamRenderers(sessionId: string | null) {
  return {jam: () => <JamPanel sessionId={sessionId} />};
}

function JamPanel({sessionId}: {sessionId: string | null}) {
  const [page, setPage] = useState('board');
  return <VStack as="section" className="jam-workspace" aria-label="Jam" gap={0}>
    {sessionId ? <SessionJam key={sessionId} sessionId={sessionId} page={page} setPage={setPage} />
      : <VStack padding={2}>
        <JamTabs page={page} select={setPage} />
        <JamEmpty title="Jam">{page === 'board' ? 'Select a conversation to view its board.' : 'Select a conversation to view its graph runs.'}</JamEmpty>
      </VStack>}
  </VStack>;
}
