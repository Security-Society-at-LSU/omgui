import type {RemoteShellKey} from './api';

export const REMOTE_SHELL_POLL_MS = 200;
export const REMOTE_SHELL_STATE_MS = 2_000;
export const REMOTE_SHELL_KEYS: Record<RemoteShellKey, string> = {interrupt: '\x03', eof: '\x04'};
