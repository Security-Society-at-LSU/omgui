import {sessionStateIds, type SessionChanges} from '../../../app/shared/api';
import {sessionStateChanged, type SessionInvalidation, type StateChange} from '../../../ui/sessionFeed';

const resync: SessionInvalidation = {resync: true, changed: [], removed: []};
const fallbackIntervalMs = 4_000;

export function createSessionChangeFeed(onMessages: (changes: SessionInvalidation, polling: boolean) => void) {
  const listeners = new Set<(changes: StateChange) => void>();
  function publish(changes: SessionInvalidation, polling = false) {
    onMessages(changes, polling);
    const changed = sessionStateIds(changes);
    if (!changes.resync && !changed.length && !changes.removed.length) return;
    const state = changes.deltas ? {resync: changes.resync, changed, removed: changes.removed} : changes;
    for (const listener of listeners) listener(state);
  }
  return {
    subscribe(listener: (changes: StateChange) => void, id?: string) {
      const notify = id === undefined ? listener : (changes: StateChange) => {
        if (sessionStateChanged(changes, id)) listener(changes);
      };
      listeners.add(notify);
      return () => { listeners.delete(notify); };
    },
    publish,
    resync: () => publish(resync),
    connect(watch: (listener: (changes: SessionChanges | null) => void) => () => void) {
      let active = true;
      let fallback: ReturnType<typeof setInterval> | undefined;
      function receive(changes: SessionChanges | null) {
        if (!active) return;
        if (changes) {
          const recovered = fallback !== undefined;
          clearInterval(fallback);
          fallback = undefined;
          if (recovered && !changes.resync) publish({...resync, removed: changes.removed});
          else if (changes.resync || changes.changed.length || changes.removed.length) publish(changes);
        } else if (fallback === undefined) {
          fallback = setInterval(() => publish(resync, true), fallbackIntervalMs);
          publish(resync);
        }
      }
      let unsubscribe: (() => void) | undefined;
      try {
        unsubscribe = watch(receive);
      } catch {
        receive(null);
      }
      return () => {
        if (!active) return;
        active = false;
        clearInterval(fallback);
        unsubscribe?.();
      };
    },
  };
}
