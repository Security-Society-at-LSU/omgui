type Listener = () => void;

export function createSubscriptions(connect?: (notify: Listener) => Listener) {
  const listeners = new Set<Listener>();
  let disconnect: Listener | undefined;
  function notify() {
    for (const listener of listeners) listener();
  }
  function subscribe(listener: Listener) {
    const first = !listeners.size;
    listeners.add(listener);
    if (first) disconnect = connect?.(notify);
    return () => {
      if (!listeners.delete(listener) || listeners.size) return;
      const stop = disconnect;
      disconnect = undefined;
      stop?.();
    };
  }
  return {subscribe, notify};
}

export function pollVisible(document: Document, interval: number, load: (quiet: boolean) => Promise<void>, initial = true) {
  const owner = document.defaultView!;
  let timer: number | undefined;
  let generation = 0;
  async function refresh(quiet: boolean) {
    const current = ++generation;
    owner.clearTimeout(timer);
    if (document.hidden) return;
    await load(quiet);
    if (current === generation && !document.hidden) schedule();
  }
  const schedule = () => { timer = owner.setTimeout(() => void refresh(true), interval); };
  const reload = () => void refresh(false);
  owner.addEventListener('focus', reload);
  document.addEventListener('visibilitychange', reload);
  if (initial) reload();
  else schedule();
  return () => {
    generation++;
    owner.clearTimeout(timer);
    owner.removeEventListener('focus', reload);
    document.removeEventListener('visibilitychange', reload);
  };
}
