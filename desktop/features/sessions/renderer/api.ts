import type {SessionRow} from '../../../app/shared/api';
import type {WorkspaceShortcutId} from '../../../ui/keymap';

export type HistoryState =
  | { status: 'loading' }
  | { status: 'ready'; rows: SessionRow[] }
  | { status: 'error'; detail: string; rows?: SessionRow[] };

export interface SessionListing {
  readonly historyRows: SessionRow[];
  readonly listed: ReadonlyMap<string, SessionRow>;
}

export interface SessionSections extends Omit<SessionGroups, 'projects' | 'activity'> {
  projects: {project: string; rows: SessionRow[]; active: boolean; open: boolean; activity?: 'Running' | 'Done'}[];
}

export interface SessionGroups {
  pinned: SessionRow[];
  projects: Map<string, SessionRow[]>;
  activity?: Map<string, 'Running' | 'Done'>;
  recent: SessionRow[];
}

export type NavigationCommand = Shortcut<
  'session.new' | 'session.next' | 'session.previous' | 'session.first' | 'project.next' | 'project.previous'
>;

type Shortcut<Id extends WorkspaceShortcutId> = Id;

export type SessionAction = {kind: 'rename' | 'move' | 'delete'; row: Pick<SessionRow, 'id' | 'title' | 'project'>};

export interface SessionActionDialogProps {
  action: SessionAction;
  onClose: () => void;
  onChanged: (kind: SessionAction['kind'], id: string) => void;
}

export interface SessionHistoryProps {
  history: HistoryState;
  hasDelegated: boolean;
  showDelegated: boolean;
  onShowDelegated: (show: boolean) => void;
  pins: ReadonlySet<string> | null;
  onSessionChanged: SessionActionDialogProps['onChanged'];
}
