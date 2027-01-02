import {useFormSubmission, type SaveFeedback} from '../../../ui/useFormAction';
import {createSubscriptions} from '../../../ui/subscriptions';
import {client} from './client';
import {errorMessage} from '../../../app/shared/errorMessage';
import {useEffect, useState, useSyncExternalStore, type RefObject} from 'react';
import type {ProfilesApi, ProfilesSnapshot} from '../shared/api';
import type {ProfileEditor, ProfileLayoutCommands} from './api';

type ProfilesState = {snapshot?: ProfilesSnapshot; error?: string; loading: boolean; busy: boolean};

export type ProfileWorkspace = RefObject<ProfileLayoutCommands | null>;

export function createProfilesStore(read: () => Promise<ProfilesSnapshot>,
  actions: () => Pick<ProfilesApi, 'profilesSwitch'> = client) {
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

  async function attempt(change: () => Promise<ProfilesSnapshot>) {
    try {
      return await change();
    } catch (cause) {
      await refresh();
      throw cause;
    }
  }

  return {
    subscribe,
    getState: () => state,
    refresh,
    async activate(slug: string, workspace: ProfileWorkspace) {
      const source = state.snapshot?.activeSlug;
      if (source === slug) return;
      if (!source) throw new Error('Wait for the active profile to load before switching.');
      const layout = workspace.current?.snapshot;
      const next = await actions().profilesSwitch(slug);
      const current = state.snapshot?.activeSlug;
      if (next.activeSlug !== slug || (next.active && next.active.slug !== slug) || (current !== source && current !== slug)) {
        throw new Error('The active profile changed while switching. Review it before trying again.');
      }
      set(next);
      if (workspace.current?.snapshot?.dirty && layout !== workspace.current.snapshot) throw new Error('The layout changed while switching. Use Save as to keep it.');
      if (next.active) workspace.current?.applyLayout(next.active);
    },
    set,
    async apply(change: () => Promise<ProfilesSnapshot>) {
      const next = await attempt(change);
      set(next);
      return next;
    },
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
export const getProfilesSnapshot = () => store.getState().snapshot;
export const editProfile: <T>(work: () => Promise<T>) => Promise<T> = store.edit;

export function useProfilesSnapshot() {
  return useSyncExternalStore(store.subscribe, getProfilesSnapshot);
}

export const activateProfile = store.activate;
export const applyProfileChange = store.apply;
export const setProfiles = store.set;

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

  const update: ProfileEditor['update'] = (change, notice, saved) => mutate(async () => {
    saved?.((await store.apply(change)).active);
    return notice;
  });

  return {...state, refresh: refreshProfiles, error: error ?? state.error, notice, setError, mutate, createProfile, update};
}
