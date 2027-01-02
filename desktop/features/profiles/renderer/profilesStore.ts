import {useFormSubmission, type SaveFeedback} from '../../../ui/useFormAction';
import {createSubscriptions} from '../../../ui/subscriptions';
import {client} from './client';
import {errorMessage} from '../../../app/shared/errorMessage';
import {useEffect, useState, useSyncExternalStore, type RefObject} from 'react';
import type {ProfilesApi, ProfilesSnapshot} from '../shared/api';
import type {ProfileEditor, ProfileLayoutCommands} from './api';

type ProfilesState = {snapshot?: ProfilesSnapshot; error?: string; loading: boolean; busy: boolean};

export type ProfileWorkspace = RefObject<ProfileLayoutCommands | null>;

export class UnreadableProfile extends Error {
  constructor(readonly slug: string) {
    super(`Can't save the layout because profile ${slug} could not be loaded.`);
  }
}

export function createProfilesStore(read: () => Promise<ProfilesSnapshot>,
  actions: () => Pick<ProfilesApi, 'profilesSave' | 'profilesSwitch'> = client) {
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

  function unreadableNow(slug: string) {
    const {snapshot, error, loading} = state;
    return !loading && !error && snapshot?.activeSlug === slug && snapshot.active === null && snapshot.activeError !== null;
  }

  async function unreadable(slug: string) {
    await refresh();
    return unreadableNow(slug);
  }

  async function attempt(change: () => Promise<ProfilesSnapshot>) {
    try {
      return await change();
    } catch (cause) {
      await refresh();
      throw cause;
    }
  }

  async function saveLayout(source: string, workspace: ProfileWorkspace, switching = false) {
    const owner = workspace.current;
    const layout = owner?.exportLayout(source, switching);
    if (!owner || !layout) return;
    if (!state.snapshot?.active) await refresh();
    const revision = state.snapshot?.active?.revisions.layout;
    if (revision === undefined) throw new UnreadableProfile(source);
    const next = await attempt(() => actions().profilesSave({slug: source, layout: {revision, value: layout}})).catch(cause => {
      if (switching && unreadableNow(source)) throw new UnreadableProfile(source);
      throw cause;
    });
    if (next.activeSlug !== source || state.snapshot?.activeSlug !== source || owner.snapshot !== workspace.current?.snapshot) {
      throw new Error('The layout or profile changed while saving. Review it before trying again.');
    }
    owner.markSaved();
    set(next);
    return 'Layout saved.';
  }

  return {
    subscribe,
    getState: () => state,
    refresh,
    saveLayout,
    async activate(slug: string, workspace: ProfileWorkspace, discardFrom?: string) {
      const source = state.snapshot?.activeSlug;
      if (source === slug && discardFrom === undefined) return;
      if (!source) throw new Error('Wait for the active profile to load before switching.');
      const layout = workspace.current?.snapshot;
      if (discardFrom === undefined) await saveLayout(source, workspace, true);
      else if (source !== discardFrom || !await unreadable(source)) {
        throw new Error('The active profile changed. Review it before switching.');
      }
      const next = await actions().profilesSwitch(slug);
      const current = state.snapshot?.activeSlug;
      if (next.activeSlug !== slug || (next.active && next.active.slug !== slug) || (current !== source && current !== slug)) {
        throw new Error('The active profile changed while switching. Review it before trying again.');
      }
      set(next);
      if (workspace.current?.snapshot?.dirty && layout !== workspace.current.snapshot) throw new Error('The layout changed while switching. Use Save profile as to keep it.');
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

  return {...state, refresh: refreshProfiles, error: error ?? state.error, notice, setError, mutate, createProfile, update, saveLayout: store.saveLayout};
}
