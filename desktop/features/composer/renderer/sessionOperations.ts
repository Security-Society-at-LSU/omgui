import type {SessionActionResult} from './api';
import type {ComposerApi} from '../shared/api';
import type {DeliveryOutcome} from '../../../app/shared/api';
import type {Transcript} from '../../transcript/shared/api';
import type {BusySendMode} from '../../preferences/shared/api';
import {createDraftStore, type DraftEdit, type SessionKey} from './draftStore';
import {outgoingMessage, type Outgoing, type QueuedAction} from './outgoing';
import {hasDraftContent, sendDraft, type Draft} from './promptDraft';

type Feedback = {message: string; failed?: boolean};
export interface Operation {
  lifetime: symbol;
  starting?: boolean;
  send?: boolean;
  outgoing?: Outgoing[];
  interrupt?: boolean;
  reconnect?: boolean;
  sendFeedback?: Feedback;
  deliveryFailure?: Feedback;
  revision?: number;
}

export function explain(message: string, error: unknown) {
  return error instanceof Error && error.message ? `${message} ${error.message}` : message;
}

export function createSessionOperations({api, transcripts, navigation, focusEditor, invalidateHistory}: {
  api: ComposerApi;
  transcripts: {
    getSnapshot(): {id: string | null; data?: Pick<Transcript, 'messages'>};
    refetch(id: string, block?: boolean): void;
  };
  navigation: {current: number};
  focusEditor(): void;
  invalidateHistory(): void;
}) {
  const {getOperation: get, commit, ...drafts} = createDraftStore<Operation>();
  function update(id: SessionKey, patch: Partial<Operation>, revise = false, edit: DraftEdit = {}) {
    const next = {...(get(id) ?? {lifetime: Symbol()}), ...patch};
    if (revise) next.revision = (next.revision ?? 0) + 1;
    commit(id, edit, next);
    if (id && (revise || patch.send)) transcripts.refetch(id, revise);
    return next.lifetime;
  }

  async function withdrawQueued(id: string, row: string, action: QueuedAction) {
    const outgoing = get(id)?.outgoing;
    const item = outgoing?.find(entry => entry.queueId === row && entry.submission);
    if (!outgoing || !item?.submission || item.submission.withdrawal) return;
    const withdrawal = {action, navigation: navigation.current};
    const withdrawing = {...item, submission: {...item.submission, withdrawal}};
    update(id, {outgoing: outgoing.map(entry => entry === item ? withdrawing : entry)}, false, {error: undefined});
    try {
      await api.withdrawQueuedMessage(id, item.submission.receipt);
    } catch (error) {
      const current = get(id)?.outgoing;
      if (!current?.includes(withdrawing)) return;
      update(id, {outgoing: current.map(entry => entry === withdrawing ? item : entry)}, true,
        {error: explain(`Could not ${action} the queued message.`, error)});
    }
  }

  async function control(id: string, action: 'interrupt' | 'reconnect'): Promise<SessionActionResult> {
    if (get(id)?.[action]) return `Another ${action} is already in progress.`;
    const patch = action === 'interrupt' ? {interrupt: true} : {reconnect: true, sendFeedback: undefined};
    const lifetime = update(id, patch, false, {error: undefined});
    let failure: string | undefined;
    try {
      if (action === 'interrupt') await api.interrupt(id);
      else await api.reconnectSession(id);
      return get(id)?.lifetime === lifetime ? true : 'The session was removed.';
    } catch (error) {
      failure = explain(`Could not ${action} the session.`, error);
      return failure;
    } finally {
      if (get(id)?.lifetime === lifetime) update(id, {[action]: false}, true, failure ? {error: failure} : {});
      invalidateHistory();
    }
  }

  async function send(id: string, draft: Draft, mode?: BusySendMode, turn?: string): Promise<SessionActionResult> {
    if (get(id)?.send) return 'Another send is in progress.';
    if (!hasDraftContent(draft)) return 'The message is empty.';
    const snapshot = transcripts.getSnapshot();
    const outgoing = outgoingMessage(draft, snapshot.id === id ? snapshot.data?.messages : undefined);
    const lifetime = update(id, {send: true, sendFeedback: undefined, deliveryFailure: undefined,
      outgoing: [...get(id)?.outgoing ?? [], outgoing]}, false, {take: draft});
    const result = await sendDraft({session: id, draft, mode, turn, send: (...args) =>
      get(id)?.lifetime === lifetime ? api.send(...args) : Promise.reject(new Error('The session was removed.'))});
    let outcome: DeliveryOutcome;
    if (result.state === 'queued') {
      const {rowId, receipt} = result;
      const delivery = api.awaitDelivery(id, receipt).catch((error): DeliveryOutcome => ({
        state: 'unconfirmed', message: explain('The delivery receipt was lost.', error),
      }));
      const rows = get(id)?.outgoing;
      if (!rows?.includes(outgoing)) return 'The session was removed.';
      const queued = {...outgoing, queueId: rowId, submission: {draft, receipt}};
      const current = rows.filter(item => !item.submission || item.queueId !== rowId);
      update(id, {send: false, outgoing: current.map(item =>
        item === outgoing ? queued : item.queueId === rowId ? {...item, queueId: undefined} : item)}, true);
      invalidateHistory();
      outcome = await delivery;
    } else {
      outcome = result;
    }
    const state = get(id);
    const pending = state?.outgoing?.find(item => item.message === outgoing.message);
    if (!state?.outgoing || !pending) {
      return result.state === 'queued' ? 'The queued message is no longer available.' : 'The session was removed.';
    }
    const withdrawal = outcome.state === 'withdrawn' ? pending.submission?.withdrawal : undefined;
    let feedback: Feedback | undefined;
    if (outcome.state === 'rejected') {
      feedback = {failed: true, message: `Message not sent. ${outcome.message} Your draft was restored.`};
    } else if (outcome.state === 'unconfirmed') {
      feedback = {failed: true, message: `Could not confirm delivery. ${outcome.message} Check the conversation before sending again.`};
    }
    const restore = outcome.state === 'rejected' || withdrawal?.action === 'edit';
    const accepted = {...outgoing, accepted: true, queueId: pending.queueId};
    update(id, {
      outgoing: outcome.state === 'accepted'
        ? state.outgoing.map(item => item === pending ? accepted : item)
        : state.outgoing.filter(item => item !== pending),
      ...pending.submission ? {deliveryFailure: feedback ?? state.deliveryFailure} : {send: false, sendFeedback: feedback},
    }, true, restore ? {restore: draft} : {});
    if (withdrawal?.action === 'edit' && navigation.current === withdrawal.navigation) focusEditor();
    invalidateHistory();
    return outcome.state === 'accepted' ? true : feedback?.message ?? 'The queued message was withdrawn.';
  }

  return {
    drafts, get, send, withdrawQueued, control,
    subscribe: (id: SessionKey, listener: () => void) => drafts.subscribe(id, listener, 'operation'),
    clear: drafts.clear,
    invalidate: (id: string) => { update(id, {}, true); },
    beginLaunch(submitted?: Draft) {
      if (get(null)?.starting) return false;
      const outgoing = submitted ? [outgoingMessage(submitted)] : undefined;
      update(null, {starting: true, outgoing, sendFeedback: undefined}, false, {take: submitted, error: undefined});
      return true;
    },
    finishLaunch(sendFeedback?: Feedback, restore?: Draft, error?: string) {
      update(null, {starting: false, outgoing: undefined, sendFeedback}, false, error ? {restore, error} : {restore});
    },
    blocked(id: SessionKey, reason?: string) {
      update(id, {deliveryFailure: undefined, sendFeedback: reason
        ? {failed: true, message: `Message not sent. ${reason} Your draft is unchanged.`} : undefined});
    },
    clearOutgoing(id: string, delivered: Outgoing[]) {
      if (get(id)?.outgoing === delivered) update(id, {outgoing: undefined});
    },
  };
}
