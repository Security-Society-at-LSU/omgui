import {createContext, createElement, useContext, useLayoutEffect, useMemo, useSyncExternalStore, type ReactNode} from 'react';
import type {TranscriptStore} from './transcriptModel';
import type {TranscriptRead} from '../shared/api';

const Selection = createContext<TranscriptStore | null>(null);

export function SelectedTranscript({store, id, children}: {store: TranscriptStore; id: string | null; children: ReactNode}) {
  useLayoutEffect(() => () => store.select(null), [store]);
  useLayoutEffect(() => store.select(id), [store, id]);
  return createElement(Selection, {value: store}, children);
}

export function useDelegatedTranscript(id: string) {
  const store = useContext(Selection)!;
  const cursor = useMemo(() => store.delegated(id), [store, id]);
  const read = useSyncExternalStore(cursor.subscribe, cursor.getSnapshot);
  return {read, retry: cursor.refresh};
}

export function useSelectedTranscript(id: string | null, mode: 'live' | 'layout' = 'layout') {
  const store = useContext(Selection)!;
  let read: TranscriptRead = useSyncExternalStore(store.subscribe, mode === 'live' ? store.getSnapshot : store.getLayoutSnapshot);
  if (read.id !== id) {
    const cached = store.getCached(id);
    read = cached ? {...cached, revalidating: true} : {id};
  }
  return {read, retry: store.refresh, outputRate: store.getOutputRate};
}
