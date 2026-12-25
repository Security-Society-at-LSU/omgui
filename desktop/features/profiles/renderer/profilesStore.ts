import {useFormSubmission, type SaveFeedback} from '../../../ui/useFormAction';
import {createSubscriptions} from '../../../ui/subscriptions';
import {client} from './client';
import {errorMessage} from '../../../app/shared/errorMessage';
import {useEffect, useState, useSyncExternalStore} from 'react';
import type {ProfileLayout, ProfilesApi, ProfilesSnapshot} from '../shared/api';
import type {ProfileEditor} from './api';

type ProfilesState = {snapshot?: ProfilesSnapshot; error?: string; loading: boolean; busy: boolean};

export class UnreadableProfile extends Error {
  constructor(readonly slug: string) {
    super(`Can't save the layout because profile ${slug} could not be loaded.`);
  }
}

export function createProfilesStore(read: () => Promise<ProfilesSnapshot>,
  actions: () => Pick<ProfilesApi, 'profilesSaveLayout' | 'profilesSwitch'> = client) {
  const {subscribe, notify} = createSubscriptions();
  let state: ProfilesState = {loading: false, busy: false};
  let generation = 0;

  function publish(changes: Partial<ProfilesState>) {
    state = {...state, ...changes};
    notify();
  }

  function set(snapshot: ProfilesSnapshot) {
    generation++;
    publish({snapshot, loading: false, error: undefined});
  }

  async function refresh() {
    const request = ++generation;
    if (!state.loading) publish({loading: true});
    try {
      const snapshot = await read();
      if (request === generation) set(snapshot);
    } catch (error) {
      if (request === generation) {
        publish({error: errorMessage(error), loading: false});
      }
    }
  }

  async function unreadable(slug: string) {
    await refresh();
    const {snapshot, error, loading} = state;
    return !loading && !error && snapshot?.activeSlug === slug && snapshot.active === null && snapshot.activeError !== null;
  }

  return {
    subscribe,
    getState: () => state,
    refresh,
    async activate(slug: string, currentLayout: (slug: string) => ProfileLayout | undefined, discardFrom?: string) {
      const source = state.snapshot?.activeSlug;
      if (discardFrom !== undefined) {
        if (source !== discardFrom || !await unreadable(discardFrom)) {
          throw new Error('The active profile changed. Review it before switching.');
        }
      } else {
        if (source === slug) return;
        if (!source) throw new Error('Wait for the active profile to load before switching.');
        const layout = currentLayout(source);
        if (layout) {
          try {
            await actions().profilesSaveLayout(source, layout);
          } catch (cause) {
            if (await unreadable(source)) throw new UnreadableProfile(source);
            throw cause;
          }
        }
      }
      const next = await actions().profilesSwitch(slug);
      set(next);
      return next;
    },
    set,
    async edit<T>(work: () => Promise<T>, expectedSlug?: string): Promise<T> {
      if (state.busy) throw new Error('Another profile action is in progress. Try again when it finishes.');
      if (expectedSlug !== undefined && expectedSlug !== state.snapshot?.activeSlug) {
        throw new Error('The active profile changed. Review the current profile before trying again.');
      }
      publish({busy: true});
      try {
        return await work();
      } finally {
        publish({busy: false});
      }
    },
  };
}

const store = createProfilesStore(() => client().profilesSnapshot());

export const refreshProfiles = store.refresh;
export const editProfile: <T>(work: () => Promise<T>) => Promise<T> = store.edit;

export function useProfilesSnapshot() {
  return useSyncExternalStore(store.subscribe, () => store.getState().snapshot);
}

export const activateProfile = store.activate;

export function useProfileEditor() {
  const state = useSyncExternalStore(store.subscribe, store.getState);
  const [{error, notice}, setFeedback] = useState<SaveFeedback>({});
  const {run} = useFormSubmission(setFeedback, errorMessage);
  const setError = (error?: string) => setFeedback(previous => ({...previous, error}));

  useEffect(() => {
    if (!store.getState().loading) void store.refresh();
  }, []);

  const mutate = (work: (commit: typeof store.set) => Promise<string | void>) =>
    run(() => store.edit(() => work(store.set), state.snapshot?.activeSlug));

  const createProfile: ProfileEditor['createProfile'] = (input, created) => mutate(async commit => {
    const result = await client().profilesCreate(input);
    commit(result.snapshot);
    await created(result.createdSlug);
    return `Created profile ${result.createdSlug}${input.chatFirstPreview ? ' — select Switch to try it' : ''}.`;
  });

  const update: ProfileEditor['update'] = (change, notice, saved) => mutate(async commit => {
    const next = await change();
    commit(next);
    saved?.(next.active);
    return notice;
  });

  return {...state, refresh: refreshProfiles, error: error ?? state.error, notice, setError, mutate, createProfile, update};
}
