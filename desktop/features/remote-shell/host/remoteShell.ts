import {parseNativeId, parseRemoteShellOverview, parseRemoteShellRead, REMOTE_SHELL_KEYS} from '../shared/remoteShell';
import {remoteShellRequests as requests} from '../shared/wiring';
import type {ClientHandle, DesktopHandle, Owners} from '../../../app/host/api';

export interface RemoteShellNative {
  remoteShellState(dataDir: string, owner: string, operator: boolean): Promise<string>;
  remoteShellOpen(dataDir: string, owner: string, host: string): Promise<string>;
  remoteShellRead(dataDir: string, owner: string, id: string, cursor: number): Promise<string>;
  remoteShellWrite(dataDir: string, owner: string, id: string, input: string): Promise<void>;
  remoteShellClose(dataDir: string, owner: string, id: string): Promise<void>;
  remoteShellAnswerHostKey(dataDir: string, owner: string, prompt: string, trust: boolean): Promise<void>;
  remoteShellRelease(dataDir: string, owner: string): Promise<void>;
}

export const REMOTE_SHELL_NATIVE_EXPORTS = [
  'remoteShellState', 'remoteShellOpen', 'remoteShellRead', 'remoteShellWrite', 'remoteShellClose', 'remoteShellAnswerHostKey',
  'remoteShellRelease',
] as const satisfies readonly (keyof RemoteShellNative)[];

export function registerRemoteShell(
  handle: DesktopHandle,
  client: ClientHandle,
  native: RemoteShellNative,
  dataDir: string,
  owners: Owners,
  isOperator: (owner: object) => boolean,
) {
  client(requests.remoteShellState, async owner =>
    parseRemoteShellOverview(await native.remoteShellState(dataDir, owners.get(owner), isOperator(owner))));
  client(requests.remoteShellOpen, async (owner, host) =>
    parseNativeId(await native.remoteShellOpen(dataDir, owners.get(owner), host)));
  client(requests.remoteShellRead, async (owner, id, cursor) =>
    parseRemoteShellRead(await native.remoteShellRead(dataDir, owners.get(owner), id, cursor)));
  function write(owner: object, id: string, input: string) {
    return native.remoteShellWrite(dataDir, owners.get(owner), id, input);
  }
  client(requests.remoteShellSubmit, (owner, id, command) => write(owner, id, command + '\r'));
  client(requests.remoteShellKey, (owner, id, key) => write(owner, id, REMOTE_SHELL_KEYS[key]));
  client(requests.remoteShellClose, (owner, id) => native.remoteShellClose(dataDir, owners.get(owner), id));
  handle(requests.remoteShellAnswerHostKey, (window, prompt, trust) =>
    native.remoteShellAnswerHostKey(dataDir, owners.get(window), prompt, trust));
  return (owner: object) => {
    const token = owners.release(owner);
    if (!token) return;
    void native.remoteShellRelease(dataDir, token).catch(error => console.warn('Closing remote shell failed:', error));
  };
}
