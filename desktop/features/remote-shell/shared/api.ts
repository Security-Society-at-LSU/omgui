import {defineRequests, request, type ApiFor} from '../../../app/shared/request';
import {type Json, text, record, isInt, oneOf} from '../../../app/shared/validation';
import {assertTerminalCommand} from '../../terminal/shared/api';

export type RemoteShellState = ReturnType<typeof parseShellState>;
export type RemoteHostKey = RemoteShellOverview['hostKeys'][number];
export type RemoteShellOverview = ReturnType<typeof parseRemoteShellOverview>;
export type RemoteShellRead = ReturnType<typeof parseRemoteShellRead>;

export type RemoteShellKey = 'interrupt' | 'eof';

export type RemoteShellApi = ApiFor<typeof remoteShellRequests>;

export const shellGestures = {
  terminal: [
    'remoteShellOpen', 'remoteShellSubmit', 'remoteShellKey', 'remoteShellAnswerHostKey',
  ],
} as const;

export function parseNativeId(value: unknown, label = 'remote shell id'): string {
  if (typeof value !== 'string' || !/^[1-9][0-9]{0,19}$/.test(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

export function parseHostName(value: unknown): string {
  if (typeof value !== 'string' || !value || value.length > 255 || /[\s\u0000-\u001f\u007f/\\]/.test(value)) {
    throw new TypeError('Invalid remote host');
  }
  return value;
}

const MAX_OUTPUT = 256 * 1024;
const MAX_ROWS = 256;

function list(value: unknown, label: string): unknown[] {
  if (!Array.isArray(value) || value.length > MAX_ROWS) throw new TypeError(`Invalid ${label}`);
  return value;
}

const parseShellState = oneOf('connecting', 'running', 'exited', 'failed');

function shellStatus(row: Json) {
  return {
    state: parseShellState(row.state, 'remote shell state'),
    message: row.message == null ? null : text(row.message, 'remote shell message'),
  };
}

export function parseRemoteShellOverview(json: string) {
  const value = record(JSON.parse(json), 'remote shells');
  return {
    hosts: list(value.hosts, 'remote hosts').map(parseHostName),
    problems: list(value.problems, 'remote host problems').map(problem => text(problem, 'remote host problem')),
    shells: list(value.shells, 'remote shells').map(row => {
      const shell = record(row, 'remote shell');
      return {id: parseNativeId(shell.id), host: parseHostName(shell.host), ...shellStatus(shell)};
    }),
    hostKeys: list(value.hostKeys, 'host keys').map(row => {
      const key = record(row, 'host key');
      if (!isInt(key.port, 0, 65_535) || typeof key.changed !== 'boolean') {
        throw new TypeError('Invalid host key');
      }
      return {
        id: parseNativeId(key.id, 'host key prompt'), host: text(key.host, 'host key'), hostname: text(key.hostname, 'host key'),
        port: key.port, keyType: text(key.keyType, 'host key'), fingerprint: text(key.fingerprint, 'host key'), changed: key.changed,
      };
    }),
  };
}

export function parseRemoteShellRead(json: string) {
  const value = record(JSON.parse(json), 'remote shell output');
  if (!isInt(value.cursor, 0, Number.MAX_SAFE_INTEGER) || typeof value.truncated !== 'boolean') {
    throw new TypeError('Invalid remote shell output');
  }
  return {...shellStatus(value), output: text(value.output, 'remote shell output', MAX_OUTPUT), cursor: value.cursor, truncated: value.truncated};
}

export const remoteShellRequests = defineRequests({
  remoteShellState: request<RemoteShellOverview>(0, () => []),
  remoteShellOpen: request<string, [host: string]>(1, ([host]) => [parseHostName(host)]),
  remoteShellRead: request<RemoteShellRead, [id: string, cursor: number]>(2, ([id, cursor]) => {
    if (!isInt(cursor, 0, Number.MAX_SAFE_INTEGER)) throw new TypeError('Invalid remote shell cursor');
    return [parseNativeId(id), cursor];
  }),
  remoteShellSubmit: request<void, [id: string, command: string]>(2, ([id, command]) => {
    assertTerminalCommand(command);
    return [parseNativeId(id), command];
  }),
  remoteShellKey: request<void, [id: string, key: RemoteShellKey]>(2, ([id, key]) => {
    if (key !== 'interrupt' && key !== 'eof') throw new TypeError('Invalid remote shell key');
    return [parseNativeId(id), key];
  }),
  remoteShellClose: request<void, [id: string]>(1, ([id]) => [parseNativeId(id)]),
  remoteShellAnswerHostKey: request<void, [prompt: string, trust: boolean]>(2, ([prompt, trust]) => {
    if (typeof trust !== 'boolean') throw new TypeError('Invalid host key answer');
    return [parseNativeId(prompt, 'host key prompt'), trust];
  }),
}, {
  gesture: {
    remoteShellOpen: 'Opening a remote shell requires a user gesture.',
    remoteShellSubmit: 'Using a remote shell requires a user gesture.',
    remoteShellKey: 'Using a remote shell requires a user gesture.',
    remoteShellAnswerHostKey: 'Trusting a remote host key requires a user gesture.',
  },
});
