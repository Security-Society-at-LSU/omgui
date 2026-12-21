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
