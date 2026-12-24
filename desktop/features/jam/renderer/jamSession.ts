import {client} from './client';
import {useMemo, useRef, useState, useSyncExternalStore} from 'react';
import type {JamAction, JamApi, JamReviews, JamSnapshot} from '../shared/api';

type State<T> = {detail: string | null; snapshot?: T; error?: string};
const empty = {detail: null};
type Feed<T> = {
  jamSnapshot(id: string, revision: string | null, detail: string | null, waitMs: number): Promise<T | null>;
  jamAction: JamApi['jamAction'];
};

class JamPoll<T extends {revision: string}> {
  constructor(readonly id: string, private api: Feed<T>, detail: string | null, private onIdle: (poll: JamPoll<T>) => void) {
    this.state = {detail};
  }
  private listeners = new Set<(state: State<T>) => void>();
  private state: State<T>;
  private generation = 0;
  private revision: string | null = null;
  private polling = false;
  private immediate?: Promise<void>;
  get active() { return this.listeners.size > 0; }
  get detail() { return this.state.detail; }
  subscribe(notify: (state: State<T>) => void, detail: string | null, force: boolean) {
    const refresh = force || detail !== this.detail;
    if (refresh && !this.active) this.state = {detail};
    const request = refresh ? this.refresh() : this.immediate;
    this.listeners.add(notify);
    if (!this.polling) void this.poll();
    notify(this.state);
    return request;
  }
  unsubscribe(notify: (state: State<T>) => void) {
    this.listeners.delete(notify);
  }
  private async poll() {
    this.polling = true;
    while (this.listeners.size) await (this.immediate ?? this.load(25_000));
    this.polling = false;
    this.onIdle(this);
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
    for (const notify of this.listeners) notify(state);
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
}

export function createJamSessions<T extends {revision: string}>(api: Feed<T>) {
  const polls = new Set<JamPoll<T>>();
  return (id: string) => {
    const listeners = new Set<() => void>();
    let state: State<T> = empty;
    let target: JamPoll<T> | undefined;

    function receive(next: State<T>) {
      state = next.snapshot ? next : {...next, snapshot: state.snapshot};
      for (const notify of listeners) notify();
    }

    function connect(detail: string | null, force = false) {
      target?.unsubscribe(receive);
      const available = [...polls].filter(poll => poll.id === id);
      target = available.find(poll => poll.detail === detail)
        ?? (target?.detail === detail ? target : undefined)
        ?? available.find(poll => !poll.active)
        ?? new JamPoll(id, api, detail, poll => polls.delete(poll));
      polls.add(target);
      return target.subscribe(receive, detail, force || (detail !== state.detail && !target.active));
    }

    return {
      read: () => state,
      subscribe(notify: () => void) {
        if (!listeners.size) connect(state.detail);
        listeners.add(notify);
        return () => {
          listeners.delete(notify);
          if (!listeners.size) target?.unsubscribe(receive);
        };
      },
      async setDetail(detail: string | null, {refresh = false} = {}) {
        if (listeners.size && (refresh || detail !== state.detail)) await connect(detail, refresh);
      },
      async refresh() { if (listeners.size) await target?.refresh(); },
      async act(action: JamAction) {
        await api.jamAction(id, action);
        const active = [...polls].filter(poll => poll.id === id && poll.active);
        await Promise.all(active.map(poll => poll.refresh()));
      },
    };
  };
}

function createJamFeed<T extends {revision: string}>(jamSnapshot: Feed<T>['jamSnapshot']) {
  const sessionFor = createJamSessions<T>({jamSnapshot, jamAction: (id, action) => client().jamAction(id, action)});
  return function useFeed(id: string) {
    const session = useMemo(() => sessionFor(id), [id]);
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
