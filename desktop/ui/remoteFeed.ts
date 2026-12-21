import {errorMessage} from '../app/shared/errorMessage';

type View<T> = {
  accept: (value: T) => void;
  report?: (error?: string) => void;
  loading?: (active: boolean) => void;
};

export interface RemoteFeed<T> {
  readonly observed: boolean;
  readonly version: number;
  refresh(): Promise<void>;
  validate(previous: T): Promise<void>;
  commit(started: number, value: T): void | Promise<void>;
  subscribe(accept: View<T>['accept'], report?: View<T>['report'], loading?: View<T>['loading']): () => void;
}

export function remoteFeed<T>(load: (previous?: T) => Promise<T>, cadence?: number | 'focus'): RemoteFeed<T> {
  const views = new Set<View<T>>();
  let version = 0;
  let reading = false;
  let timer: number | undefined;

  function settle() {
    reading = false;
    for (const view of views) view.loading?.(false);
    if (views.size && typeof cadence === 'number') timer = window.setTimeout(refresh, cadence);
  }

  function publish(value: T) {
    version++;
    for (const view of views) {
      view.report?.();
      view.accept(value);
    }
    settle();
  }

  function refresh() { return validate(); }

  async function validate(previous?: T) {
    if (!views.size) return;
    window.clearTimeout(timer);
    const request = ++version;
    reading = true;
    for (const view of views) view.loading?.(true);
    try {
      const value = await load(previous);
      if (request !== version) return;
      publish(value === null && previous !== undefined ? previous : value);
    } catch (cause) {
      if (request !== version) return;
      for (const view of views) view.report?.(errorMessage(cause));
      settle();
    }
  }

  return {
    refresh, validate,
    get observed() { return views.size > 0; },
    get version() { return version; },
    commit(started, value) {
      if (started !== version) return refresh();
      window.clearTimeout(timer);
      publish(value);
    },
    subscribe(accept, report, loading) {
      const view = {accept, report, loading};
      if (!views.size && cadence === 'focus') window.addEventListener('focus', refresh);
      views.add(view);
      if (reading) loading?.(true);
      else void refresh();
      return () => {
        views.delete(view);
        if (!views.size) {
          version++;
          settle();
          window.clearTimeout(timer);
          if (cadence === 'focus') window.removeEventListener('focus', refresh);
        }
      };
    },
  };
}
