import {client} from './client';
import {useCallback, useEffect, useId, useMemo, useRef, useState, type FormEvent} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Text} from '@astryxdesign/core/Text';
import type {ModelCatalog} from '../shared/api';

let queuedCatalog: Promise<ModelCatalog> | undefined;
function loadCatalog() {
  return queuedCatalog ??= Promise.resolve().then(() => {
    queuedCatalog = undefined;
    return client().modelsCatalog();
  });
}

export function submit(save: () => void) {
  return (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    save();
  };
}

export function defaultOptions(value: string, options: string[], label = (option: string) => option) {
  return <>
    <option value="">Default</option>
    {value && !options.includes(value) && <option value={value}>{value}</option>}
    {options.map(option => <option key={option} value={option}>{label(option)}</option>)}
  </>;
}

export function useEditorAction(describeError: (cause: unknown) => string = String) {
  const pending = useRef(false);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{error?: string; notice?: string}>({});
  const clear = useCallback(() => setFeedback({}), []);

  async function run(action: () => Promise<string | void>) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    clear();
    try {
      const notice = await action();
      if (notice) setFeedback({notice});
    } catch (cause) {
      setFeedback({error: describeError(cause)});
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  return {busy, feedback, clear, run};
}

export function Feedback({error, notice}: {error?: string; notice?: string}) {
  return <>{error && <Text as="p" role="alert" className="preferences-error">{error}</Text>}
    {notice && <Text as="p" role="status">{notice}</Text>}</>;
}

export function ResourceStatus({error, reload, loading}: {error?: string; reload: () => void; loading: boolean}) {
  if (error) return <><Feedback error={error} /><Button label="Retry" size="sm" onClick={reload} /></>;
  return loading ? <Text as="p" role="status">Loading…</Text> : null;
}

export function ModelSelectors({value, placeholder, onChange}: {
  value: string; placeholder: string; onChange: (value: string) => void;
}) {
  const id = useId();
  const [catalog, setCatalog] = useState<ModelCatalog>();
  const requested = useRef(false);
  const openOnArrival = useRef<HTMLInputElement | null>(null);
  useEffect(() => {
    const input = openOnArrival.current;
    openOnArrival.current = null;
    if (catalog && input?.matches(':enabled:focus') && input.ownerDocument.defaultView?.navigator.userActivation.isActive) {
      input.showPicker();
    }
  }, [catalog]);
  const suggestions = useMemo(() => <datalist id={id}>
    {catalog?.roles.map(({role}) => <option key={`@${role}`} value={`@${role}`} />)}
    {catalog?.models.map(({selector}) => <option key={selector} value={selector} />)}
  </datalist>, [catalog, id]);
  return <>
    <label>Model selectors<input value={value} list={id} placeholder={placeholder}
      onFocus={() => {
        if (requested.current) return;
        requested.current = true;
        void loadCatalog().then(setCatalog, () => {
          requested.current = false;
          openOnArrival.current = null;
        });
      }}
      onKeyDown={event => {
        if (event.key === 'Enter') return event.preventDefault();
        openOnArrival.current = !catalog && !value && event.key === 'ArrowDown' ? event.currentTarget : null;
      }}
      onBlur={() => { openOnArrival.current = null; }}
      onChange={event => onChange(event.currentTarget.value)} /></label>
    {suggestions}
  </>;
}
