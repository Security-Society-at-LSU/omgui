import {emptyDraft, restoreDraft, type Draft} from './promptDraft';

export type SessionKey = string | null;
export type Snapshot = {draft: Draft; error?: string};
export type DraftEdit = Partial<Snapshot> & {take?: Draft; restore?: Draft};
type Listener = () => void;
const emptySnapshot: Snapshot = {draft: emptyDraft};

function editInput(input: Snapshot, edit: DraftEdit) {
  let {draft = input.draft} = edit;
  const error = 'error' in edit ? edit.error : input.error;
  if (edit.take === draft) draft = emptyDraft;
  if (edit.restore) draft = restoreDraft(edit.restore, draft === emptyDraft ? undefined : draft);
  if (!draft.text && !draft.images.length && !draft.files.length) draft = emptyDraft;
  if (draft === input.draft && error === input.error) return input;
  return draft === emptyDraft && error === undefined ? emptySnapshot : {draft, error};
}

export function createDraftStore<Operation = never>() {
  type Session = {input: Snapshot; operation?: Operation};
  const initial: Session = {input: emptySnapshot};
  const sessions = new Map<SessionKey, Session>();
  const listeners = {
    input: new Map<SessionKey, Set<Listener>>(),
    operation: new Map<SessionKey, Set<Listener>>(),
  };
  const get = (id: SessionKey) => sessions.get(id) ?? initial;
  const getSnapshot = (id: SessionKey) => get(id).input;
  const getOperation = (id: SessionKey) => get(id).operation;

  function subscribe(id: SessionKey, listener: Listener, slice: 'input' | 'operation' = 'input') {
    const channel = listeners[slice];
    let group = channel.get(id);
    if (!group) channel.set(id, group = new Set());
    group.add(listener);
    return () => {
      if (group.delete(listener) && !group.size) channel.delete(id);
    };
  }

  function notify(id: SessionKey, before: Session) {
    const current = get(id);
    if (current.input !== before.input) listeners.input.get(id)?.forEach(listener => listener());
    if (current.operation !== before.operation) listeners.operation.get(id)?.forEach(listener => listener());
  }

  function replace(id: SessionKey, edit: DraftEdit, operation?: Operation) {
    const before = get(id);
    const input = editInput(before.input, edit);
    operation ??= before.operation;
    if (input !== before.input || operation !== before.operation) {
      if (input === emptySnapshot && operation === undefined) sessions.delete(id);
      else sessions.set(id, {input, operation});
    }
    return before;
  }

  function commit(id: SessionKey, edit: DraftEdit, operation?: Operation) {
    const before = replace(id, edit, operation);
    notify(id, before);
  }

  return {
    getSnapshot, subscribe, getOperation, commit,
    setDraft: (id: SessionKey, draft: Draft) => commit(id, {draft}),
    setError: (id: SessionKey, error: string | undefined) => commit(id, {error}),
    take: (id: SessionKey, take: Draft) => commit(id, {take}),
    restore: (id: SessionKey, restore: Draft) => commit(id, {restore}),
    clear(id: string) {
      const before = get(id);
      if (sessions.delete(id)) notify(id, before);
    },
    moveNewDraft(id: string, initial: Draft, stillHere: boolean) {
      const {draft} = getSnapshot(null);
      if (draft === emptyDraft || (!stillHere && draft !== initial)) return;
      const source = replace(null, {draft: emptyDraft});
      const target = replace(id, {draft});
      notify(null, source);
      notify(id, target);
    },
  };
}
