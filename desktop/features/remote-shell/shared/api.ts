import {defineRequests, request, type ApiFor} from '../../../app/shared/request';
import {isInt} from '../../../app/shared/validation';
import {assertTerminalCommand} from '../../terminal/shared/api';

export type RemoteShellState = 'connecting' | 'running' | 'exited' | 'failed';

interface RemoteShellRow { id: string; host: string; state: RemoteShellState; message: string | null }

export interface RemoteHostKey {
  id: string; host: string; hostname: string; port: number; keyType: string; fingerprint: string; changed: boolean;
}

export interface RemoteShellOverview {
  hosts: string[];
  problems: string[];
  shells: RemoteShellRow[];
  hostKeys: RemoteHostKey[];
}

export interface RemoteShellRead {
  state: RemoteShellState;
  message: string | null;
  output: string;
  cursor: number;
  truncated: boolean;
}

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
