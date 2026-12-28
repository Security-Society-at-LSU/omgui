import {client} from './client';
import {useFormAction} from '../../../ui/useFormAction';
import {useImperativeHandle, useMemo, useRef, useState, type ReactNode, type RefObject} from 'react';
import {Button, Card, CheckboxInput, HStack, Heading, ListItem, StackItem, Text, VStack} from '@astryxdesign/core';
import type {SessionRow} from '../../../app/shared/api';
import {errorMessage} from '../../../app/shared/errorMessage';
import {sessionTitle, type SessionExportFormat} from '../shared/api';
import type {SessionHistoryProps, SessionAction} from './api';
import {HistoryList, ListHeader, ListNotice, PinButton, useHistoryClock} from '../../../ui/HistoryList';
import {SessionActionDialog} from './SessionActionDialog';
import {canExportNativeSession, filterSessions, formatSessionMeta, resolveExportTarget} from './sessionsScreenModel';

interface SessionsScreenProps extends SessionHistoryProps {
  rows: readonly SessionRow[];
  activeSessionId: string | null;
  onSelectSession: (id: string) => void;
  onNewSession: () => void;
  onPinSession: (id: string, pinned: boolean) => Promise<void>;
  onRefresh: () => void;
}

export function transferFailure(operation: 'import' | 'export', error: unknown) {
  return {message: `Can't ${operation}: ${errorMessage(error)}`, error: true};
}

type OpenAction = (action: SessionAction) => void;

function SessionActions({open, onChanged}: {
  open: RefObject<OpenAction | null>;
  onChanged: SessionHistoryProps['onSessionChanged'];
}) {
  const [action, setAction] = useState<SessionAction>();
  useImperativeHandle(open, () => setAction, []);
  return action && <SessionActionDialog action={action} onChanged={onChanged} onClose={() => setAction(undefined)} />;
}

export function SessionsScreen({
  history,
  rows,
  hasDelegated,
  showDelegated,
  onShowDelegated,
  pins,
  activeSessionId,
  onSelectSession,
  onNewSession,
  onPinSession,
  onSessionChanged,
  onRefresh,
}: SessionsScreenProps) {
  const now = useHistoryClock();
  const openAction = useRef<OpenAction>(null);
  const [exportTargetId, setExportTargetId] = useState<string | null>(null);
  const {busy: transferBusy, feedback, run} = useFormAction(errorMessage);
  const transfer = transferBusy ? feedback.field : undefined;
  const notice = feedback.error !== undefined
    ? transferFailure(feedback.field === 'import' ? 'import' : 'export', feedback.error)
    : {message: feedback.notice, error: false};
  const exportTarget = useMemo(() => resolveExportTarget(rows, activeSessionId, exportTargetId),
    [activeSessionId, exportTargetId, rows]);

  function importSession() {
    return run(async () => {
      const result = await client().importSession();
      if (!result) return;
      onRefresh();
      onSelectSession(result.id);
      return `Imported session ${result.id}.`;
    }, 'import');
  }

  function exportButton(row: SessionRow, format: SessionExportFormat, placement: 'row' | 'card') {
    const inCard = placement === 'card';
    const label = format === 'native' ? 'Export native file…' : 'Export XML (debug)…';
    return <Button label={inCard ? label : 'Export…'} size="sm" variant={inCard ? 'secondary' : 'ghost'}
      isLoading={inCard && transfer === format} isDisabled={transferBusy || (format === 'native' && !canExportNativeSession(row))}
      onClick={() => void run(async () => {
        setExportTargetId(row.id);
        const result = await client().exportSession(row.id, format);
        if (result) return `Exported to ${result.path}`;
      }, format)} />;
  }

  function actions(row: SessionRow, pinned: boolean | undefined) {
    return <HStack gap={1} align="center" wrap="wrap">
      <Button label="Open" size="sm" variant="ghost" onClick={() => onSelectSession(row.id)} />
      <PinButton id={row.id} pinned={pinned} onPin={onPinSession} />
      <Button label="Move…" size="sm" variant="ghost" onClick={() => openAction.current?.({kind: 'move', row})} />
      <Button label="Rename…" size="sm" variant="ghost" onClick={() => openAction.current?.({kind: 'rename', row})} />
      {exportButton(row, 'native', 'row')}
      <Button label="Delete…" size="sm" variant="ghost" onClick={() => openAction.current?.({kind: 'delete', row})} />
    </HStack>;
  }

  const items = new Map<SessionRow, ReactNode>();
  for (const row of rows) {
    items.set(row, <SessionResult key={row.id} row={row} now={now} pins={pins} activeSessionId={activeSessionId} actions={actions} />);
  }

  return (
    <VStack as="section" aria-label="Sessions" className="standalone-sessions" gap={3}>
      <ListHeader title="Sessions" count={rows.length} onRefresh={onRefresh}>
        <Button label="New session" size="sm" onClick={onNewSession} />
        <Button label="Import native session…" size="sm" variant="primary"
          isLoading={transfer === 'import'} isDisabled={transferBusy} onClick={importSession} />
      </ListHeader>

      <Card>
        <VStack gap={2}>
          <Heading level={3}>Import and export</Heading>
          <Text as="p" type="supporting">
            Import an omp, Claude Code, Codex, or OpenCode session file, or export a session using a native file dialog.
          </Text>
          {exportTarget ? (
            <HStack gap={2} align="center" justify="between" wrap="wrap">
              <StackItem size="fill">
                <Text type="supporting">
                  Selected for export: {sessionTitle(exportTarget)}
                  {exportTarget.harness ? ` (${exportTarget.harness})` : ''}
                </Text>
              </StackItem>
              <HStack gap={2} wrap="wrap">
                {exportButton(exportTarget, 'native', 'card')}
                {exportButton(exportTarget, 'xml', 'card')}
              </HStack>
            </HStack>
          ) : (
            <Text type="supporting">
              Open a session or choose Export on a row below to export it.
            </Text>
          )}
          {notice.message && <ListNotice error={notice.error}>{notice.message}</ListNotice>}
        </VStack>
      </Card>

      <VStack gap={2}>
        <SessionResults rows={rows} pins={pins} items={items} history={history} onRefresh={onRefresh} onSelectSession={onSelectSession}
          controls={hasDelegated && <CheckboxInput size="sm" label="Show delegated sessions"
            value={showDelegated} onChange={onShowDelegated} />} />
      </VStack>

      <SessionActions open={openAction} onChanged={onSessionChanged} />
    </VStack>
  );
}

function SessionResults({rows, pins, items, history, onRefresh, onSelectSession, controls}: Pick<SessionsScreenProps,
  'rows' | 'pins' | 'history' | 'onRefresh' | 'onSelectSession'> & {
  items: ReadonlyMap<SessionRow, ReactNode>;
  controls: ReactNode;
}) {
  const [query, setQuery] = useState('');
  const filtered = useMemo(() => filterSessions(rows, query, pins), [rows, query, pins]);
  return <HistoryList keepRowsWhileLoading title="Sessions" query={query} setQuery={setQuery}
    placeholder="Search sessions by title, project, or harness…" onRetry={onRefresh}
    onEnter={() => { if (filtered[0]) onSelectSession(filtered[0].id); }}
    controls={controls}
    loading={history.status === 'loading' && (rows.length ? 'refreshing' : true)}
    error={history.status === 'error' ? `Could not load sessions. ${history.detail}` : undefined}>
    {filtered.map(row => items.get(row))}
  </HistoryList>;
}

function SessionResult({row, now, pins, activeSessionId, actions}: Pick<SessionsScreenProps, 'pins' | 'activeSessionId'> & {
  row: SessionRow;
  now: number;
  actions: (row: SessionRow, pinned: boolean | undefined) => ReactNode;
}) {
  const isPinned = pins?.has(row.id);
  const isActive = row.id === activeSessionId;
  return <ListItem isSelected={isActive}
    label={<Text weight={isActive ? 'semibold' : undefined}>{sessionTitle(row)}</Text>}
    description={formatSessionMeta(row, now, !!isPinned)}
    endContent={actions(row, isPinned)} />;
}
