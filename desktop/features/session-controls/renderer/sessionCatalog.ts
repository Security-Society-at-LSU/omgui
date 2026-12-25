import type {StampListener, StampWatch} from '../../../ui/useDomainResource';
import {client} from './client';
import type {SessionControlState} from '../shared/api';
import {missingOmpDefault} from './draftModel';
import {modelErrorText} from '../shared/api';

const invalidations = new Set<(stamp?: string) => void>();

export function invalidateModelCatalog(stamp?: string) {
  for (const refresh of invalidations) refresh(stamp);
}

export function createCatalogWatches(stamp: (project?: string) => Promise<string>) {
  const global = createSessionCatalogWatch(stamp);
  const projects = new Map<string, StampWatch>();
  const watchSessionCatalog = (session: string | null, project: string | null): StampWatch => session || !project ? global : (page, listener) => {
    let watch = projects.get(project);
    if (!watch) {
      watch = createSessionCatalogWatch(() => stamp(project), {projectScoped: true, onIdle: () => projects.delete(project)});
      projects.set(project, watch);
    }
    return watch(page, listener);
  };
  const watchModelSettings: StampWatch = (page, listener) => global(page, listener, true);
  return {watchSessionCatalog, watchModelSettings};
}

export function createSessionCatalogWatch(stamp: () => Promise<string>,
  {projectScoped = false, onIdle}: {projectScoped?: boolean; onIdle?: () => void} = {}) {
  const listeners = new Map<StampListener, {page: Pick<Document, 'hidden'>; everyStamp: boolean}>();
  let timer: ReturnType<typeof setInterval> | undefined;
  let pending: Promise<string> | undefined;
  let revision: string | undefined;
  let error = '';

  function publish(changed: boolean, sampled = true) {
    for (const [listener, {everyStamp, page}] of listeners) {
      if (everyStamp ? sampled && !page.hidden : changed) listener(error, revision);
    }
  }
  async function check(force = false) {
    if (force) pending = undefined;
    else if (pending) return;
    let request: Promise<string> | undefined;
    let changed = force;
    try {
      request = pending = stamp();
      const next = await request;
      if (pending !== request) return;
      changed ||= next !== revision || !!error;
      revision = next;
      error = '';
    } catch (cause) {
      if (pending !== request) return;
      changed ||= !error;
      error = `Cannot watch model settings. ${modelErrorText(cause)}`;
    } finally {
      if (pending === request) pending = undefined;
    }
    publish(changed);
  }
  function refresh(savedStamp?: string) {
    if (projectScoped) {
      void check(true);
      return;
    }
    if (savedStamp !== undefined) {
      pending = undefined;
      revision = savedStamp;
      error = '';
    }
    publish(true, savedStamp !== undefined);
  }
  return (page: Pick<Document, 'hidden'>, listener: StampListener, everyStamp = false) => {
    if (!listeners.size) {
      invalidations.add(refresh);
      timer = setInterval(() => {
        for (const {page} of listeners.values()) if (!page.hidden) return void check();
      }, 1_500);
    }
    listeners.set(listener, {page, everyStamp});
    if (!everyStamp) {
      if (revision === undefined && !error) void check();
      else listener(error, revision);
    }
    return () => {
      if (!listeners.delete(listener) || listeners.size) return;
      onIdle?.();
      clearInterval(timer);
      invalidations.delete(refresh);
      pending = revision = undefined;
      error = '';
    };
  };
}

export const {watchSessionCatalog, watchModelSettings} = createCatalogWatches(folder => client().modelsSettingsStamp(folder));

export function mergeSessionCatalog(previous: SessionControlState | undefined, next: SessionControlState,
  catalog: boolean, draft: boolean): SessionControlState {
  if (!previous) return next;
  const omp = next.harness === 'omp';
  const keepModels = !catalog || (omp && next.modelUnavailable && !previous.modelUnavailable &&
    !missingOmpDefault(next.harness, next.modelUnavailable));
  const keepRoles = !catalog || (omp && next.rolesUnavailable && !previous.rolesUnavailable);
  if (!keepModels && !keepRoles) return next;
  return {
    ...next,
    ...(keepModels && {models: previous.models, modelUnavailable: previous.modelUnavailable}),
    ...(keepRoles && {roles: previous.roles, roleModels: previous.roleModels, rolesUnavailable: previous.rolesUnavailable}),
    ...(draft && {model: previous.model, effort: previous.effort}),
  };
}
