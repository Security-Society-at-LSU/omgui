import {client} from './client';
import {useFormAction} from '../../../ui/useFormAction';
import {useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Card} from '@astryxdesign/core/Card';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {ListItem} from '@astryxdesign/core/List';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {SessionRow} from '../../../app/shared/api';
import {errorMessage} from '../../../app/shared/errorMessage';
import {sessionTitle, type SessionExportFormat} from '../shared/api';
import type {HistoryState, SessionAction} from './api';
import {HistoryList, ListHeader, ListNotice, PinButton, useHistoryList} from '../../../ui/HistoryList';
import {SessionActionDialog} from './SessionActionDialog';
import {canExportNativeSession, filterSessions, formatSessionMeta, resolveExportTarget} from './sessionsScreenModel';

interface SessionsScreenProps {
  history: HistoryState;
  rows: readonly SessionRow[];
  hasDelegated: boolean;
  showDelegated: boolean;
  onShowDelegated: (show: boolean) => void;
  pins: ReadonlySet<string> | null;
  activeSessionId: string | null;
  onSelectSession: (id: string) => void;
  onNewSession: () => void;
  onPinSession: (id: string, pinned: boolean) => Promise<void>;
  onSessionChanged: (kind: SessionAction['kind'], id: string) => void;
  onRefresh: () => void;
}

export function transferFailure(operation: 'import' | 'export', error: unknown) {
  return {message: `Can't ${operation}: ${errorMessage(error)}`, error: true};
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
  const {query, setQuery, now, filtered} = useHistoryList(rows, pins, filterSessions);
  const [action, setAction] = useState<SessionAction>();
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
        <HistoryList keepRowsWhileLoading title="Sessions" query={query} setQuery={setQuery}
          placeholder="Search sessions by title, project, or harness…" onRetry={onRefresh}
          onEnter={() => { if (filtered[0]) onSelectSession(filtered[0].id); }}
          controls={hasDelegated && <CheckboxInput size="sm" label="Show delegated sessions"
            value={showDelegated} onChange={onShowDelegated} />}
          loading={history.status === 'loading' && (rows.length ? 'refreshing' : true)}
          error={history.status === 'error' ? `Could not load sessions. ${history.detail}` : undefined}>
          {filtered.map(row => {
            const isPinned = pins?.has(row.id);
            const isActive = row.id === activeSessionId;
            return <ListItem
              key={row.id}
              isSelected={isActive}
              label={<Text weight={isActive ? 'semibold' : undefined}>{sessionTitle(row)}</Text>}
              description={formatSessionMeta(row, now, !!isPinned)}
              endContent={<HStack gap={1} align="center" wrap="wrap">
                <Button label="Open" size="sm" variant="ghost" onClick={() => onSelectSession(row.id)} />
                <PinButton id={row.id} pinned={isPinned} onPin={onPinSession} />
                <Button label="Move…" size="sm" variant="ghost" onClick={() => setAction({kind: 'move', row})} />
                <Button label="Rename…" size="sm" variant="ghost" onClick={() => setAction({kind: 'rename', row})} />
                {exportButton(row, 'native', 'row')}
                <Button label="Delete…" size="sm" variant="ghost" onClick={() => setAction({kind: 'delete', row})} />
              </HStack>}
            />;
          })}
        </HistoryList>
      </VStack>

      {action && <SessionActionDialog
        action={action}
        onChanged={onSessionChanged}
        onClose={() => setAction(undefined)}
      />}
    </VStack>
  );
}
