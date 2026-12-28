import {createContext, useCallback, useContext, useSyncExternalStore} from 'react';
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

export function useSessionRevision(id: string | null) {
  const feed = useContext(SessionFeed);
  const subscribe = useCallback((notify: () => void) => id && feed ? feed.operations.subscribe(id, notify) : () => {}, [feed, id]);
  const read = () => id && feed ? feed.operations.get(id)?.revision : undefined;
  return useSyncExternalStore(subscribe, read, read);
}

export function sessionStateChanged({resync, changed, removed}: StateChange, id: string) {
  return resync || changed.includes(id) || removed.includes(id);
}
