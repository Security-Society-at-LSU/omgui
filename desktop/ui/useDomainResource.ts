import {useCallback, useEffect, useReducer, useRef, useState, type RefObject} from 'react';

const POLL_MS = 1_500;
export type PollTarget = RefObject<HTMLElement | null>;
export type StampListener = (error: string, stamp?: string) => void;
export type StampWatch = (page: Pick<Document, 'hidden'>, listener: StampListener) => () => void;
type DomainLoader<T> = (isCurrent: () => boolean, revision: string | null) => Promise<T | null> | undefined;

export function useDomainResource<T>(load: DomainLoader<T> | null,
  poll?: PollTarget, policy?: RefObject<(() => void) | null> | StampWatch) {
  const watch = typeof policy === 'function' ? policy : undefined;
  const deferred = typeof policy === 'object' ? policy : undefined;
  const [state, setState] = useState<{load: typeof load; value?: T; error?: string}>();
  const [refresh, reload] = useReducer((value: number) => value + 1, 0);
  const generation = useRef(0);
  const revision = useRef<string | null>(null);
  const setValue = useCallback((next: T) => {
    generation.current++;
    const token = next !== null && typeof next === 'object' && (
      watch ? 'stamp' in next && next.stamp : 'revision' in next && next.revision
    );
    revision.current = typeof token === 'string' ? token : null;
    setState({load, value: next});
  }, [load, watch]);
  useEffect(() => {
    if (!load) return;
    let active = true;
    let reading = false;
    const refreshGeneration = generation.current;
    const visible = () => !poll || poll.current?.ownerDocument.hidden === false;
    const read = async (error?: string, stamp?: string) => {
      if (reading || !visible()) return;
      reading = true;
      const started = generation.current;
      const isCurrent = () => active && started === generation.current && (!!deferred || visible());
      try {
        if (error) throw new Error(error);
        if (started !== refreshGeneration && stamp === revision.current) return;
        const request = load(isCurrent, started === refreshGeneration ? null : revision.current);
        if (!request) return;
        const next = await request;
        if (!isCurrent() || next === null) return;
        setValue(next);
      } catch (cause) {
        if (!isCurrent()) return;
        generation.current++;
        revision.current = null;
        setState(current => ({load, value: current?.load === load ? current.value : undefined, error: String(cause)}));
      } finally { reading = false; }
    };
    if (deferred && !visible()) deferred.current = read;
    else void read();
    const unsubscribe = watch?.({get hidden() { return !visible(); }}, read);
    const timer = poll && !deferred && !watch ? setInterval(read, POLL_MS) : undefined;
    return () => {
      active = false;
      if (deferred) deferred.current = null;
      unsubscribe?.();
      clearInterval(timer);
    };
  }, [load, poll, deferred, refresh, setValue, watch]);
  return {
    value: state?.load === load ? state.value : undefined,
    error: state?.load === load ? state.error : undefined,
    reload,
    retry: () => {
      setState(undefined);
      reload();
    },
    setValue,
  };
}
