import {client} from './client';
import {useState, type CSSProperties} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {ActionDialog} from '../../../ui/TileDialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Heading, Text} from '@astryxdesign/core/Text';
import type {RewindResult, SessionTreeRow} from '../shared/api';
import {
  toggleSessionCollapsed, usePanelActions, usePanelNavigationGuard, useSessionSnapshot, visibleTreeRows,
} from './sessionActivityModel';
import './sessionActivity.css';

const loadTree = (id: string) => client().sessionTree(id);

export interface SessionTreeProps {
  sessionId: string | null;
  shown: boolean;
  onSelectSession: (sessionId: string) => void;
  onClose: () => void;
  onForked: (newSessionId: string) => void;
  onRewound: (sessionId: string, result: RewindResult) => void;
}

export function SessionTreePanel(props: SessionTreeProps) {
  return <SessionTreeContent key={props.sessionId ?? ''} {...props} />;
}

function SessionTreeContent({sessionId, shown, onSelectSession, onForked, onRewound, onClose}: SessionTreeProps) {
  const {current, refresh} = useSessionSnapshot(sessionId, shown, loadTree, 'all');
  const [collapsedIds, setCollapsedIds] = useState<ReadonlySet<string>>(() => new Set());
  const {busyRowId, turnActions, dialog, actionError, statusMessage} =
    useTurnActions({sessionId, onForked, onRewound}, refresh);
  if (!sessionId) {
    return (
      <section className="activity-tile" aria-label="Session tree">
        <Heading level={2}>Session tree</Heading>
        <Text color="secondary">Select a session to view its branches and turns.</Text>
      </section>
    );
  }

  const busy = busyRowId !== undefined;
  const rows = current.snapshot ? visibleTreeRows(current.snapshot.rows, collapsedIds) : [];

  return (
    <section className="activity-tile" aria-label="Session tree">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Heading level={2}>Session tree</Heading>
        <HStack gap={1}>
          <Button size="sm" variant="ghost" label="Refresh" onClick={refresh} />
          <Button size="sm" variant="ghost" label="Close session tree" isIconOnly icon={<Icon icon="close" />} onClick={onClose} />
        </HStack>
      </HStack>

      {(current.error || actionError) && (
        <Text type="supporting" role="alert" className="activity-error">
          {actionError ?? current.error}
        </Text>
      )}
      {statusMessage && <Text type="supporting" role="status">{statusMessage}</Text>}

      {!current.snapshot && !current.error ? (
        <Spinner label="Loading session tree…" />
      ) : rows.length === 0 ? (
        <Text color="secondary">No branches or turns recorded yet.</Text>
      ) : (
        <VStack gap={1} className="tree-list">
          {rows.map(row => {
            const session = row.kind === 'session';
            const forkPoint = row.kind === 'forkPoint';
            const collapsed = session && collapsedIds.has(row.sessionId);
            return (
              <section key={row.rowId} className="tree-row" data-kind={row.kind}
                style={{'--tree-depth': row.depth} as CSSProperties}
                data-current={row.isCurrent ? 'true' : undefined}
                data-on-path={row.onPath ? 'true' : undefined}
              >
                <StackItem size="fill">
                  <HStack gap={2} vAlign="center">
                    {session && row.hasChildren && (
                      <Button
                        size="sm"
                        variant="ghost"
                        isIconOnly
                        icon={<Icon icon={collapsed ? 'chevronRight' : 'chevronDown'} size="sm" />}
                        label={collapsed ? `Expand ${row.label}` : `Collapse ${row.label}`}
                        aria-expanded={!collapsed}
                        onClick={() => setCollapsedIds(prev => toggleSessionCollapsed(prev, row.sessionId))}
                      />
                    )}
                    <StackItem size="fill">
                      <Text className="tree-row-label" maxLines={2}
                        type={forkPoint ? 'supporting' : 'inherit'} color={forkPoint ? 'secondary' : 'inherit'}>
                        {row.label}
                      </Text>
                    </StackItem>
                    {session && row.harness && <Text type="supporting">{row.harness}</Text>}
                    {session && row.delegated && <Text type="supporting">agent</Text>}
                  </HStack>
                </StackItem>

                <HStack gap={1} vAlign="center">
                  {session && !row.isCurrent && (
                    <Button
                      size="sm"
                      label="Open"
                      isDisabled={busy}
                      onClick={() => onSelectSession(row.sessionId)}
                    />
                  )}
                  {row.kind === 'turn' && row.turnNodeId !== undefined &&
                    turnActions(row, 'tree').map((action, index) => (
                      <Button key={index} size="sm" variant="ghost" {...action} />
                    ))}
                </HStack>
              </section>
            );
          })}
        </VStack>
      )}

      {dialog}
    </section>
  );
}

type TurnTarget = Pick<SessionTreeRow, 'turnNodeId' | 'rowId' | 'label'>;

export function useTurnActions({sessionId, onForked, onRewound}: Pick<SessionTreeProps, 'sessionId' | 'onForked' | 'onRewound'>,
  refresh: () => void) {
  const canNavigate = usePanelNavigationGuard();
  const {pending: {busyRowId}, error: actionError, run} = usePanelActions<{busyRowId: string}>();
  const [confirmRewind, setConfirmRewind] = useState<TurnTarget>();
  const [statusMessage, setStatusMessage] = useState<string>();

  function runTurn({rowId, turnNodeId}: TurnTarget, action: 'fork' | 'rewind') {
    if (!sessionId || turnNodeId === undefined) return;
    setStatusMessage(undefined);
    return run('busyRowId', rowId, async () => {
      if (action === 'fork') {
        const forkedId = await client().sessionTreeFork(sessionId, turnNodeId);
        if (canNavigate.current) onForked(forkedId);
      } else {
        const result = await client().sessionTreeRewind(sessionId, turnNodeId);
        setConfirmRewind(undefined);
        if (canNavigate.current) onRewound(sessionId, result);
        setStatusMessage(result.message ?? (result.status === 'recovery'
          ? 'Rewind fell back to a new draft; original session preserved.'
          : 'Rewound session to selected turn.'));
      }
      refresh();
    });
  }

  const busy = Boolean(busyRowId);
  function turnActions(row: TurnTarget, view: 'tree' | 'timeline') {
    const isDisabled = view === 'tree' ? busyRowId !== undefined : busy;
    const forkLabel = view === 'tree' && busyRowId === row.rowId ? 'Working…' : 'Fork';
    return [
      {label: forkLabel, isDisabled, onClick: () => void runTurn(row, 'fork')},
      {label: 'Rewind', isDisabled, onClick: () => setConfirmRewind(row)},
    ];
  }

  const dialog = confirmRewind && (
    <ActionDialog title="Rewind session" purpose="info" width="min(90vw, 27rem)" showClose busy={busy}
      onCancel={() => setConfirmRewind(undefined)} cancel={{variant: 'secondary'}}
      confirm={{
        label: busyRowId === confirmRewind.rowId ? 'Rewinding…' : 'Rewind',
        variant: 'destructive',
        size: 'sm',
        isDisabled: busy,
        onClick: () => void runTurn(confirmRewind, 'rewind'),
      }}>
      <Text>
        Rewind to turn “{confirmRewind.label}”? Turns after this point will be discarded and that prompt restored to your composer.
      </Text>
    </ActionDialog>
  );
  return {busyRowId, turnActions, dialog, actionError, statusMessage};
}
