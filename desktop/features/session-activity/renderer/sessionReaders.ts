import {errorMessage} from '../../../app/shared/errorMessage';
import {sessionStateChanged, type useSessionChanges} from '../../../ui/sessionFeed';

export type ChangeScope<T> = 'all' | 'selected' | 'no-feed'
  | ((snapshot: T | undefined, changed: readonly string[], removed: readonly string[]) => boolean);

export type Snapshot<T> = {snapshot?: T; error?: string};
export type Poll<T> = (snapshot: T | undefined, failed: boolean) => number | undefined;
type Observer<T> = {receive: (value: Snapshot<T>) => void; scope: ChangeScope<T>; poll?: Poll<T>};
export type Subscribe = ReturnType<typeof useSessionChanges>;
export type Load<U> = (id: string, revision: string | null) => Promise<U>;

export function createSessionReaders<T, U>(
  subscribe: Subscribe,
  apply: (update: U, previous?: T) => T | undefined,
  cursor?: (update: U) => string,
) {
  const sessions = new Map<string, ReturnType<typeof open>>();

  function open(key: string, id: string, load: Load<U>) {
    const observers = new Set<Observer<T>>();
    let current: Snapshot<T> = {};
    let scope: ChangeScope<T> | undefined;
    let unsubscribe: (() => void) | undefined;
    let revision: string | null = null;
    let running = false;
    let version = 0;
    let nextFeedAt = -Infinity;
    let pending: 'refresh' | 'feed' | 'poll' | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;

    function publish(value: Snapshot<T>) {
      current = value;
      for (const observer of observers) observer.receive(value);
    }

    function cancel() {
      clearTimeout(timer);
      pending = undefined;
    }

    function request(reason: 'feed' | 'refresh' = 'refresh') {
      if (pending === 'refresh' || pending === reason) return;
      clearTimeout(timer);
      pending = running && cursor ? 'feed' : reason;
      if (!running) schedule();
    }

    function schedule() {
      if (!observers.size) return;
      let delay = pending === 'feed' ? nextFeedAt - performance.now() : 0;
      if (!pending) {
        delay = Math.min(...Array.from(observers, ({poll}) =>
          poll?.(current.snapshot, current.error !== undefined) ?? Infinity));
        if (delay === Infinity) return;
        pending = 'poll';
      }
      if (delay > 0 || pending === 'poll') timer = setTimeout(() => request(), delay);
      else if (cursor) void run();
      else {
        pending = 'refresh';
        queueMicrotask(run);
      }
    }

    async function run() {
      if (!pending) return;
      pending = undefined;
      running = true;
      nextFeedAt = performance.now() + (cursor ? 80 : 200);
      const reading = version;
      try {
        const update = await load(id, revision);
        if (reading !== version) return;
        const snapshot = apply(update, current.snapshot);
        revision = cursor?.(update) ?? null;
        if (snapshot !== undefined) publish({snapshot});
      } catch (error) {
        if (reading !== version) return;
        revision = null;
        publish({snapshot: cursor ? undefined : current.snapshot, error: errorMessage(error)});
      } finally {
        running = false;
        schedule();
      }
    }

    function follow(next: ChangeScope<T>) {
      if (scope === next) return;
      unsubscribe?.();
      scope = next;
      if (next === 'no-feed') return;
      unsubscribe = subscribe(changes => {
        if (typeof next === 'function' && !sessionStateChanged(changes, id)
          && !next(running ? undefined : current.snapshot, changes.changed, changes.removed)) return;
        if (cursor && changes.removed.includes(id)) {
          version++;
          cancel();
          revision = null;
          publish({error: 'This session is no longer available.'});
        } else request('feed');
      }, next === 'selected' ? id : undefined);
    }

    function leave(observer: Observer<T>) {
      if (!observers.delete(observer)) return;
      if (!observers.size) {
        version++;
        sessions.delete(key);
        unsubscribe?.();
        cancel();
      } else {
        const remaining = [...observers];
        if (remaining.every(other => other.scope === 'selected')) follow('selected');
        if (pending === 'poll' && !remaining.some(other => other.poll)) cancel();
      }
    }

    const reader = {
      join(observer: Observer<T>) {
        observers.add(observer);
        const wider = scope === 'selected' && observer.scope !== 'selected';
        if (scope === undefined || wider) follow(observer.scope);
        const busy = running || pending === 'refresh' || pending === 'feed';
        if (wider) version++;
        if (wider || observers.size === 1 || current.error !== undefined || scope === 'no-feed') {
          if (wider || cursor || !running || current.snapshot !== undefined) request();
        } else if (current.snapshot !== undefined && (cursor || !busy)) observer.receive(current);
        return () => leave(observer);
      },
      refresh(update?: (snapshot: T) => T) {
        if (!cursor) version++;
        if (update && current.snapshot !== undefined) publish({...current, snapshot: update(current.snapshot)});
        request();
      },
    };
    sessions.set(key, reader);
    return reader;
  }

  return {
    watch(key: string, id: string, load: Load<U>, observer: Observer<T>) {
      return (sessions.get(key) ?? open(key, id, load)).join(observer);
    },
    refresh(key: string, update?: (snapshot: T) => T) {
      sessions.get(key)?.refresh(update);
    },
  };
}
