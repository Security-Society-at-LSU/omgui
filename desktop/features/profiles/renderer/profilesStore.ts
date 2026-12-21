import {createSubscriptions} from '../../../ui/subscriptions';
import {client} from './client';
import {errorMessage} from '../../../app/shared/errorMessage';
import {useEffect, useState, useSyncExternalStore} from 'react';
import type {ProfileLayout, ProfilesSnapshot} from '../shared/api';
import type {ProfileEditor} from './api';

type ProfilesState = {snapshot?: ProfilesSnapshot; error?: string; loading: boolean; busy: boolean};

export function createProfilesStore(read: () => Promise<ProfilesSnapshot>) {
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

  return {
    subscribe,
    getState: () => state,
    async refresh() {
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

export function useActiveProfile() {
  return useSyncExternalStore(store.subscribe, () => store.getState().snapshot?.active ?? null);
}

export async function activateProfile(slug: string, currentLayout: () => ProfileLayout | undefined) {
  if (store.getState().snapshot?.activeSlug === slug) return;
  const outgoing = currentLayout();
  if (outgoing) await client().profilesSaveLayout(outgoing);
  const next = await client().profilesSwitch(slug);
  store.set(next);
  return next;
}

export function useProfileEditor() {
  const state = useSyncExternalStore(store.subscribe, store.getState);
  const [error, setError] = useState<string>();
  const [notice, setNotice] = useState<string>();

  useEffect(() => {
    if (!store.getState().loading) void store.refresh();
  }, []);

  async function mutate(work: (commit: typeof store.set) => Promise<string | undefined>) {
    setError(undefined);
    setNotice(undefined);
    try {
      setNotice(await store.edit(() => work(store.set), state.snapshot?.activeSlug));
    } catch (cause) {
      setError(errorMessage(cause));
    }
  }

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
