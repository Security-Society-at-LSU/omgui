import type {UpdatesApi, UpdatesOverview} from '../shared/api';

interface State {
  overview: UpdatesOverview | null;
  pending: string | null;
  error: string | null;
}

export function createUpdatesStore(getApi: () => UpdatesApi) {
  let state: State = {overview: null, pending: null, error: null};
  const listeners = new Set<() => void>();
  let timer: number | NodeJS.Timeout | undefined;
  let nextCheck = 0;
  let activated = false;

  function publish(changes: Partial<State>) {
    state = {...state, ...changes};
    for (const listener of listeners) listener();
  }

  function syncTimer() {
    clearTimeout(timer);
    timer = undefined;
    if (!activated || !state.overview || state.pending || listeners.size === 0) return;
    timer = setTimeout(() => void check(), Math.max(0, nextCheck - Date.now()));
  }

  async function run(label: string, operation: (api: UpdatesApi) => Promise<UpdatesOverview | null>) {
    activated = true;
    if (state.pending) return;
    clearTimeout(timer);
    timer = undefined;
    publish({pending: label, error: null});
    try {
      const overview = await operation(getApi());
      if (overview) publish({overview});
    } catch (error) {
      publish({error: error instanceof Error ? error.message : 'Unexpected updater error'});
    } finally {
      publish({pending: null});
      syncTimer();
    }
  }

  async function check() {
    return run('Checking for updates…', async api => {
      let overview = state.overview;
      try {
        if (!overview) {
          overview = await api.updatesOverview();
          publish({overview});
        }
        overview = await api.updatesCheck();
        return overview;
      } finally {
        nextCheck = Date.now() + (overview?.checkIntervalSecs ?? 21_600) * 1_000;
      }
    });
  }

  function activate() {
    activated = true;
    if (state.overview) syncTimer();
    else if (!state.pending) void check();
  }

  return {
    getSnapshot: () => state,
    subscribe(listener: () => void) {
      listeners.add(listener);
      syncTimer();
      return () => {
        listeners.delete(listener);
        if (!listeners.size) syncTimer();
      };
    },
    activate,
    check,
    run,
  };
}
