import {client} from './client';
import {useMemo, useRef, useState, useSyncExternalStore} from 'react';
import type {JamAction, JamApi, JamReviews, JamSnapshot} from '../shared/api';

type State<T> = {detail: string | null; snapshot?: T; error?: string};
const empty = {detail: null};
type Feed<T> = {
  jamSnapshot(id: string, revision: string | null, detail: string | null, waitMs: number): Promise<T | null>;
  jamAction: JamApi['jamAction'];
};

export class JamSession<T extends {revision: string} = JamSnapshot> {
  constructor(readonly id: string, private api: Feed<T>, private onIdle?: () => void) {}
  private listeners = new Set<() => void>();
  private state: State<T> = empty;
  private generation = 0;
  private revision: string | null = null;
  private polling = false;
  private immediate?: Promise<void>;
  read = () => this.state;
  subscribe = (notify: () => void) => {
    this.listeners.add(notify);
    if (!this.polling) void this.poll();
    return () => { this.listeners.delete(notify); };
  };
  private async poll() {
    this.polling = true;
    while (this.listeners.size) await (this.immediate ?? this.load(25_000));
    this.polling = false;
    this.onIdle?.();
  }
  private async load(waitMs: number) {
    const {generation, revision} = this;
    const {detail} = this.state;
    let snapshot: T | null;
    try {
      snapshot = await this.api.jamSnapshot(this.id, revision, detail, waitMs);
    } catch (cause) {
      if (generation !== this.generation) return;
      const error = cause instanceof Error ? cause.message : String(cause);
      if (error !== this.state.error) this.publish({...this.state, error});
      if (waitMs) await new Promise<void>(resolve => setTimeout(resolve, 2_000));
      return;
    }
    if (generation !== this.generation) return;
    if (snapshot) this.revision = snapshot.revision;
    if (snapshot || this.state.error !== undefined) this.publish({detail, snapshot: snapshot ?? this.state.snapshot});
  }
  private publish(state: State<T>) {
    this.state = state;
    this.notify();
  }
  private notify() {
    for (const notify of this.listeners) notify();
  }
  refresh = () => {
    const generation = ++this.generation;
    this.revision = null;
    const request = this.load(0).then(() => {
      if (generation === this.generation) this.immediate = undefined;
    });
    this.immediate = request;
    return request;
  };
  setDetail = async (detail: string | null) => {
    if (detail === this.state.detail) return;
    this.state = {...this.state, detail};
    const request = this.refresh();
    this.notify();
    await request;
  };
  act = async (action: JamAction) => {
    await this.api.jamAction(this.id, action);
    await this.refresh();
  };
}

function createJamFeed<T extends {revision: string}>(jamSnapshot: Feed<T>['jamSnapshot']) {
  const sessions = new Map<string, JamSession<T>>();
  const api: Feed<T> = {jamSnapshot, jamAction: (id, action) => client().jamAction(id, action)};
  return function useFeed(id: string) {
    const session = useMemo(() => ({
      read: (): State<T> => sessions.get(id)?.read() ?? empty,
      subscribe(notify: () => void) {
        const entry = sessions.get(id) ?? new JamSession(id, api, () => sessions.delete(id));
        sessions.set(id, entry);
        return entry.subscribe(notify);
      },
      async act(action: JamAction) { await sessions.get(id)?.act(action); },
      async refresh() { await sessions.get(id)?.refresh(); },
      async setDetail(detail: string | null) { await sessions.get(id)?.setDetail(detail); },
    }), [id]);
    const state = useSyncExternalStore(session.subscribe, session.read);
    return {state, act: session.act, refresh: session.refresh, setDetail: session.setDetail};
  };
}

export const useJamSession = createJamFeed<JamSnapshot>((...args) => client().jamSnapshot(...args));
export const useJamReviews = createJamFeed<JamReviews>((id, revision, _detail, waitMs) => client().jamReviews(id, revision, waitMs));
export type JamReviewFeed = ReturnType<typeof useJamReviews>;

export function useJamActions<T extends JamAction>(act: (action: T) => Promise<void>, onError?: () => Promise<void>) {
  type Pending = Map<string | T, T>;
  const inFlight = useRef<Pending>(null);
  const [pending, setPending] = useState<Pending>(() => new Map());
  const [error, setError] = useState<string>();

  async function run(action: T, key: string | T = action, after?: () => void) {
    const active = inFlight.current ??= new Map<string | T, T>();
    if (active.has(key)) return;
    active.set(key, action);
    setPending(new Map(active));
    setError(undefined);
    try {
      await act(action);
      after?.();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      if (onError) await onError();
    } finally {
      active.delete(key);
      setPending(new Map(active));
    }
  }

  return {run, pending, error, dismiss: () => setError(undefined)};
}
