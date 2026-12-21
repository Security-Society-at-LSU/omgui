import type {SessionControlState} from '../shared/api';
import {missingOmpDefault} from './draftModel';
import {modelErrorText} from '../shared/api';

type SessionCatalogWatch = (page: Pick<Document, 'hidden'>, listener: (watchError: string) => void) => () => void;

const invalidations = new Set<(stamp?: string) => void>();

export function invalidateModelCatalog(stamp?: string) {
  for (const refresh of invalidations) refresh(stamp);
}

export function createCatalogWatches(stamp: (project?: string) => Promise<string>) {
  const global = createSessionCatalogWatch(stamp);
  const projects = new Map<string, SessionCatalogWatch>();
  return (session: string | null, project: string | null): SessionCatalogWatch => session || !project ? global : (page, listener) => {
    let watch = projects.get(project);
    if (!watch) {
      watch = createSessionCatalogWatch(() => stamp(project), {projectScoped: true, onIdle: () => projects.delete(project)});
      projects.set(project, watch);
    }
    return watch(page, listener);
  };
}

export function createSessionCatalogWatch(stamp: () => Promise<string>,
  {projectScoped = false, onIdle}: {projectScoped?: boolean; onIdle?: () => void} = {}): SessionCatalogWatch {
  const listeners = new Map<(watchError: string) => void, Pick<Document, 'hidden'>>();
  let timer: ReturnType<typeof setInterval> | undefined;
  let pending: Promise<string> | undefined;
  let revision: string | undefined;
  let error = '';

  function publish() {
    for (const listener of listeners.keys()) listener(error);
  }
  async function check(force = false) {
    if (force) pending = undefined;
    else if (pending) return;
    let request: Promise<string> | undefined;
    try {
      request = pending = stamp();
      const next = await request;
      if (pending !== request || (!force && next === revision && !error)) return;
      revision = next;
      error = '';
    } catch (cause) {
      if (pending !== request || (!force && error)) return;
      error = `Cannot watch model settings. ${modelErrorText(cause)}`;
    } finally {
      if (pending === request) pending = undefined;
    }
    publish();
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
    publish();
  }
  return (page: Pick<Document, 'hidden'>, listener: (watchError: string) => void) => {
    if (!listeners.size) {
      invalidations.add(refresh);
      timer = setInterval(() => {
        for (const doc of listeners.values()) if (!doc.hidden) return void check();
      }, 1_500);
    }
    listeners.set(listener, page);
    if (revision === undefined && !error) void check();
    else listener(error);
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
