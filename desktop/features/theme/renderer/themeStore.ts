import {createSubscriptions} from '../../../ui/subscriptions';
import type {ThemeApi, ThemeEdit, ThemeSnapshot, ThemeTarget} from '../shared/api';

type State = {snapshot: ThemeSnapshot | null; error: string | null; switching: boolean};

export function createThemeStore(api: Pick<ThemeApi, 'themeRead' | 'themeEdit'>, dark: () => boolean) {
  let state: State = {snapshot: null, error: null, switching: false};
  let pending: Promise<void> | undefined;
  let generation = 0;
  const {subscribe, notify} = createSubscriptions();
  function publish(next: State) {
    state = next;
    notify();
  }
  async function read(started: number) {
    try {
      const next = await api.themeRead(dark(), state.snapshot?.revision);
      if (started === generation && (next || state.error)) publish({...state, snapshot: next ?? state.snapshot, error: null});
    } catch (cause) {
      if (started !== generation) return;
      const error = cause instanceof Error ? cause.message : String(cause);
      if (state.error !== error) publish({...state, error});
    }
  }
  function refresh(invalidate = false): Promise<void> {
    if (invalidate) generation++;
    if (pending) return pending;
    const started = generation;
    pending = read(started).finally(() => {
      pending = undefined;
      return started === generation ? undefined : refresh();
    });
    return pending;
  }
  return {
    getSnapshot: () => state,
    subscribe,
    refresh,
    async duringProfileSwitch(switchProfile: () => Promise<void>) {
      if (state.switching) throw new Error('A profile switch is already in progress.');
      publish({...state, switching: true});
      try {
        await switchProfile();
      } finally {
        await refresh(true);
        publish({...state, switching: false});
      }
    },
    async edit(command: ThemeEdit, target: ThemeTarget | null | undefined = state.snapshot?.target) {
      if (state.switching) throw new Error('Wait for the profile switch to finish.');
      if (!target || state.error) throw new Error('The active theme is unavailable.');
      try {
        await api.themeEdit({target, command});
      } finally {
        await refresh(true);
      }
    },
  };
}
