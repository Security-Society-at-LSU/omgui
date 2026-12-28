import {parseSessionId} from '../../../app/shared/sessionId';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';
import {parseProjectName} from '../../../app/shared/projectName';

export type TerminalApi = ApiFor<typeof terminalRequests>;

export type TerminalSnapshot = {
  state: 'running' | 'exited' | 'cancelled';
  output: string;
  truncated: boolean;
  message?: string;
};

const commandLimit = 16 * 1024;
export const terminalOutputLimit = 64 * 1024;

export function assertTerminalCommand(command: unknown): asserts command is string {
  if (typeof command !== 'string' || !command.trim()) throw new Error('Enter a command to run.');
  if (command.length > commandLimit) throw new Error('Command is too long.');
  if (/[\x00-\x08\x0a-\x1f\x7f-\x9f\u2028\u2029]/.test(command)) {
    throw new Error('Run one line at a time. Remove line breaks and control characters.');
  }
}

function terminalTarget([session, handle]: readonly unknown[]): [string, string] {
  if (typeof handle !== 'string' || handle.length !== 36 ||
      !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(handle)) {
    throw new TypeError('Invalid terminal handle');
  }
  return [parseSessionId(session), handle];
}

export const terminalRequests = defineRequests({
  terminalStart: request<TerminalSnapshot, [session: string, handle: string, project: string]>(3,
    args => [...terminalTarget(args), parseProjectName(args[2])]),
  terminalRead: request<TerminalSnapshot, [session: string, handle: string]>(2, terminalTarget),
  terminalStop: request<void, [session: string, handle: string]>(2, terminalTarget),
  terminalSubmit: request<void, [session: string, handle: string, command: string]>(3, args => {
    const command = args[2];
    assertTerminalCommand(command);
    return [...terminalTarget(args), command];
  }),
}, {
  activation: {
    terminalStart: 'Using the local shell requires a user gesture.',
    terminalSubmit: 'Using the local shell requires a user gesture.',
  },
});
