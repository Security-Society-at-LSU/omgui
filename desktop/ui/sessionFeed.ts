import {createContext, useContext, useMemo, useSyncExternalStore} from 'react';
import {type SessionChanges} from '../app/shared/api';

export type SessionInvalidation = Pick<SessionChanges, 'resync' | 'changed' | 'removed' | 'deltas'>;

export type StateChange = Omit<SessionInvalidation, 'deltas'>;
interface SessionReads {
  operations: {
    get(id: string): {revision?: number} | undefined;
    subscribe(id: string, notify: () => void): () => void;
  };
  subscribe(listener: (changes: StateChange) => void, id?: string): () => void;
}

export const SessionFeed = createContext<SessionReads | null>(null);
export const useSessionChanges = () => useContext(SessionFeed)!.subscribe;

export function revisionSource(feed: SessionReads | null, id: string | null) {
  if (!id || !feed) return {subscribe: () => () => {}, read: () => undefined};
  const {operations} = feed;
  return {
    subscribe: (notify: () => void) => operations.subscribe(id, notify),
    read: () => operations.get(id)?.revision,
  };
}

export function useSessionRevision(id: string | null) {
  const feed = useContext(SessionFeed);
  const {subscribe, read} = useMemo(() => revisionSource(feed, id), [feed, id]);
  return useSyncExternalStore(subscribe, read, read);
}

export function sessionStateChanged({resync, changed, removed}: StateChange, id: string) {
  return resync || changed.includes(id) || removed.includes(id);
}
