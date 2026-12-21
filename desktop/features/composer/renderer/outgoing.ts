import type {Transcript} from '../../transcript/shared/api';
import {describePromptFileType} from '../shared/promptFiles';
import type {Draft} from './promptDraft';

type Messages = Transcript['messages'];
export type QueuedAction = 'edit' | 'cancel';
export interface Submission {
  receipt: string;
  draft: Draft;
  withdrawal?: {action: QueuedAction; navigation: number};
}

export interface Outgoing {
  submission?: Submission;
  message: Messages[number];
  start: number;
  queueId?: string;
  accepted?: boolean;
}

export function outgoingMessage(draft: Draft, messages?: Messages): Outgoing {
  let start = messages?.length ?? 0;
  if (messages) while (start && messages[start - 1].role === 'queued') start--;
  const message: Messages[number] = {id: `sending:${crypto.randomUUID()}`, role: 'sending', text: draft.text};
  if (draft.files.length) message.files = draft.files.map(({file}) => ({
    name: file.name, bytes: file.size, kind: describePromptFileType(file.name),
  }));
  return {message, start};
}

export function reconcileOutgoing(messages: Messages, outgoing: Outgoing[]) {
  const used = new Set<number>();
  const queueIds = new Set(outgoing.map(item => item.queueId));
  function claim(index: number) {
    used.add(index);
    return index;
  }
  function match({queueId, message, start, accepted}: Outgoing) {
    let optimistic = -1;
    for (let i = messages.length - 1; i >= 0 && messages[i].role === 'queued'; i--) {
      if (used.has(i)) continue;
      const row = messages[i];
      if (queueId ? row.id !== queueId : row.text !== message.text || queueIds.has(row.id)) continue;
      if (queueId || !accepted) return claim(i);
      optimistic = i;
      break;
    }
    for (let i = start; i < messages.length; i++) {
      const row = messages[i];
      if (row.role === 'user' && row.text === message.text && !used.has(i)) return claim(i);
    }
    return optimistic < 0 ? -1 : claim(optimistic);
  }

  const acceptedMatches = outgoing.map(item => item.accepted ? match(item) : undefined);
  let result: Messages | undefined;
  let settled = 0;
  for (const [i, item] of outgoing.entries()) {
    const {message, queueId, accepted} = item;
    const index = acceptedMatches[i] ?? match(item);
    if (index < 0) {
      const row = accepted ? {...message, role: 'user'} : queueId ? {...message, role: 'queued', id: queueId} : message;
      (result ??= messages.slice()).push(row);
    } else if (messages[index].role === 'queued') {
      if (accepted) (result ??= messages.slice())[index] = {...message, role: 'user'};
    } else if (accepted) {
      settled++;
    } else {
      (result ??= messages.slice())[index] = message;
    }
  }
  return {messages: result ?? messages, complete: settled === outgoing.length};
}
