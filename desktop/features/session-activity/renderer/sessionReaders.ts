import {errorMessage} from '../../../app/shared/errorMessage';
import {sessionStateChanged, type useSessionChanges} from '../../../ui/sessionFeed';

export type ChangeScope<T> = 'all' | 'selected' | 'no-feed'
  | ((snapshot: T | undefined, changed: readonly string[], removed: readonly string[]) => boolean);

export type Snapshot<T> = {snapshot?: T; error?: string};
export type Poll<T> = (snapshot: T | undefined, failed: boolean) => number | undefined;
export type Observer<T> = {receive: (value: Snapshot<T>) => void; scope: ChangeScope<T>; poll?: Poll<T>};
export type Subscribe = ReturnType<typeof useSessionChanges>;

type Source<T, Update> = {
  load(): Promise<Update>;
  apply(update: Update, previous?: T): Snapshot<T> | undefined;
  fail(error: string, previous: Snapshot<T>): Snapshot<T>;
  removalError?: string;
};

export function createSessionReaders<T, Update>(subscribe: Subscribe, interval: number, mode: 'snapshot' | 'incremental') {
  const incremental = mode === 'incremental';
  const sessions = new Map<string, ReturnType<typeof open>>();

  function open(key: string, id: string, source: Source<T, Update>) {
    const observers = new Set<Observer<T>>();
    let current: Snapshot<T> = {};
    let scope: ChangeScope<T> | undefined;
    let unsubscribe: (() => void) | undefined;
    let running = false;
    let queued = false;
    let version = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let feedScheduled = false;
    let lastReadAt = -Infinity;

    function publish(value: Snapshot<T>) {
      current = value;
      for (const observer of observers) observer.receive(value);
    }

    function cancel() {
      queued = false;
      clearTimeout(timer);
      timer = undefined;
      feedScheduled = false;
    }

    function request() {
      if (!observers.size || queued) return;
      cancel();
      queued = true;
      if (running) return;
      if (incremental) void run();
      else queueMicrotask(run);
    }

    function schedule() {
      if (queued || feedScheduled) return;
      const delay = lastReadAt + interval - performance.now();
      if (delay <= 0) return request();
      clearTimeout(timer);
      feedScheduled = true;
      timer = setTimeout(request, delay);
    }

    async function run() {
      if (!observers.size) return;
      queued = false;
      running = true;
      lastReadAt = performance.now();
      const reading = version;
      try {
        const update = await source.load();
        if (reading !== version) return;
        const next = source.apply(update, current.snapshot);
        if (next) publish(next);
      } catch (error) {
        if (reading === version) publish(source.fail(errorMessage(error), current));
      } finally {
        running = false;
        if (queued) {
          queued = false;
          if (incremental) schedule();
          else request();
        } else if (timer === undefined) {
          let delay = Infinity;
          for (const {poll} of observers) {
            delay = Math.min(delay, poll?.(current.snapshot, current.error !== undefined) ?? Infinity);
          }
          if (delay < Infinity) timer = setTimeout(request, delay);
        }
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
        if (source.removalError && changes.removed.includes(id)) {
          version++;
          cancel();
          publish(source.fail(source.removalError, current));
        } else schedule();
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
        if (!feedScheduled && !remaining.some(other => other.poll)) {
          clearTimeout(timer);
          timer = undefined;
        }
      }
    }

    const reader = {
      join(observer: Observer<T>) {
        observers.add(observer);
        const wider = scope === 'selected' && observer.scope !== 'selected';
        if (scope === undefined || wider) follow(observer.scope);
        if (wider && running) version++;
        if (observers.size === 1 || wider || current.error !== undefined || scope === 'no-feed') {
          if (incremental || !running || wider || current.snapshot !== undefined) request();
        } else if (current.snapshot !== undefined && (incremental || (!queued && !running && !feedScheduled))) {
          observer.receive(current);
        }
        return {
          close: () => leave(observer),
          refresh() { if (observers.has(observer)) request(); },
        };
      },
      refresh(update?: (snapshot: T) => T) {
        version++;
        if (update && current.snapshot !== undefined) {
          publish({...current, snapshot: update(current.snapshot)});
        }
        request();
      },
    };
    sessions.set(key, reader);
    return reader;
  }

  return {
    watch(key: string, id: string, create: () => Source<T, Update>, observer: Observer<T>) {
      const reader = sessions.get(key) ?? open(key, id, create());
      return reader.join(observer);
    },
    refresh(key: string, update?: (snapshot: T) => T) {
      sessions.get(key)?.refresh(update);
    },
  };
}
