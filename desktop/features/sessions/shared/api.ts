import {type SessionRow, type SessionStartResult, type HarnessChoice} from '../../../app/shared/api';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';
import {parseSessionId} from '../../../app/shared/sessionId';
import {isHarnessId} from '../../../app/shared/ipc';

export type SessionExportFormat = 'native' | 'xml';

export interface SessionImportResult {
  id: string;
}

export type SessionsApi = ApiFor<typeof sessionsRequests>;

export type SessionChatMode = 'normal' | 'plan';

export interface SessionLaunchChoices {
  model?: string;
  role?: string;
  effort?: string;
  mode?: SessionChatMode;
  permission?: string;
}

export interface SessionActionsApi {
  listSessions(): Promise<SessionRow[]>;
  renameSession(id: string, title: string): Promise<void>;
  moveSession(id: string, project: string | null): Promise<void>;
  deleteSession(id: string): Promise<void>;
}

export interface SessionLaunchApi {
  harnesses(target?: 'omp2'): Promise<HarnessChoice[]>;
  onHarnessesChanged(listener: () => void): () => void;
  startSession(harness: string, choices?: SessionLaunchChoices, project?: string): Promise<SessionStartResult>;
}

export function sessionTitle(row: Pick<SessionRow, 'title'>) {
  return row.title.trim() || 'Untitled session';
}

export function parseSessionExportFormat(value: unknown): SessionExportFormat {
  if (value !== 'native' && value !== 'xml') {
    throw new TypeError('Invalid session export format');
  }
  return value;
}

export const sessionsRequests = defineRequests({
  importSession: request<SessionImportResult | null>(0, () => []),
  exportSession: request<{path: string} | null, [id: string, format: SessionExportFormat]>(2, ([id, format]) => [
    parseSessionId(id),
    parseSessionExportFormat(format),
  ]),
}, {
  activation: {
    importSession: 'Importing a session requires a user gesture.',
    exportSession: 'Exporting a session requires a user gesture.',
  },
});

export function parseSessionRows(json: string): SessionRow[] {
  const rows: unknown = JSON.parse(json);
  if (!Array.isArray(rows)) throw new TypeError('Expected a session row array');

  return rows.map((row: unknown, index) => {
    if (typeof row !== 'object' || row === null || Array.isArray(row)) {
      throw new TypeError(`Invalid session row at index ${index}`);
    }

    const { id, title, project, delegated, parent, created, completed, harness, node, waiting, working, bound, updated, seq } = row as Record<string, unknown>;
    if (
      typeof id !== 'string' ||
      typeof title !== 'string' ||
      (project !== null && typeof project !== 'string') ||
      typeof delegated !== 'boolean' ||
      (parent !== undefined && parent !== null && typeof parent !== 'string') ||
      (created !== undefined && created !== null && (typeof created !== 'number' || !Number.isInteger(created))) ||
      (completed !== undefined && typeof completed !== 'boolean') ||
      (harness !== null && typeof harness !== 'string') ||
      typeof node !== 'string' ||
      typeof waiting !== 'boolean' ||
      typeof working !== 'boolean' ||
      typeof bound !== 'boolean' ||
      typeof updated !== 'number' || !Number.isInteger(updated) ||
      typeof seq !== 'number' || !Number.isInteger(seq) || seq < 0
    ) {
      throw new TypeError(`Invalid session row at index ${index}`);
    }

    return {
      id, title, project, delegated,
      ...(parent !== undefined && {parent}),
      ...(created !== undefined && {created}),
      ...(completed !== undefined && {completed}),
      harness, node, waiting, working, bound, updated,
    };
  });
}

export function parseHarnesses(json: string): HarnessChoice[] {
  const choices: unknown = JSON.parse(json);
  if (!Array.isArray(choices) || !choices.every(row => row && isHarnessId(row.id)
    && (row.unavailableReason === null || typeof row.unavailableReason === 'string')
    && (row.deferred === undefined
      || (row.id === 'omp2' && row.deferred === true && row.unavailableReason === null)))) {
    throw new TypeError('Invalid harness list');
  }
  return choices;
}
