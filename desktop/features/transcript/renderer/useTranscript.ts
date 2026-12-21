import {createContext, createElement, useContext, useLayoutEffect, useMemo, useSyncExternalStore, type ReactNode} from 'react';
import type {TranscriptStore} from './transcriptModel';
import type {TranscriptRead} from '../shared/api';

const Selection = createContext<TranscriptStore | null>(null);

export function SelectedTranscript({store, id, children}: {store: TranscriptStore; id: string | null; children: ReactNode}) {
  useLayoutEffect(() => () => store.select(null), [store]);
  useLayoutEffect(() => store.select(id), [store, id]);
  return createElement(Selection, {value: store}, children);
}

const inactive = () => () => {};
const noTranscript = () => null;

export function useLiveTranscript(visible: boolean) {
  const store = useContext(Selection)!;
  return useSyncExternalStore<TranscriptRead | null>(visible ? store.subscribe : inactive, visible ? store.getSnapshot : noTranscript);
}

export function useDelegatedTranscript(id: string) {
  const store = useContext(Selection)!;
  const cursor = useMemo(() => store.delegated(id), [store, id]);
  const read = useSyncExternalStore(cursor.subscribe, cursor.getSnapshot);
  return {read, retry: cursor.refresh};
}

export function useSelectedTranscript(id: string | null) {
  const store = useContext(Selection)!;
  const selected = useSyncExternalStore(store.subscribe, store.getLayoutSnapshot);
  return {read: currentRead(store, selected, id), retry: store.refresh, outputRate: store.getOutputRate};
}

function currentRead(store: TranscriptStore, selected: TranscriptRead, id: string | null): TranscriptRead {
  if (selected.id === id) return selected;
  const cached = store.getCached(id);
  return cached ? {...cached, revalidating: true} : {id};
}
