import {client} from './client';
import {useEffect, useId, useMemo, useRef, useState, type ChangeEvent, type FormEvent} from 'react';
import {Button, Text} from '@astryxdesign/core';
import type {ModelCatalog} from '../shared/api';

let queuedCatalog: Promise<ModelCatalog> | undefined;
function loadCatalog() {
  return queuedCatalog ??= Promise.resolve().then(() => {
    queuedCatalog = undefined;
    return client().modelsCatalog();
  });
}

type TextControl = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement;
type TextKey<T> = {[K in keyof T]-?: string extends T[K] ? K : never}[keyof T];

export function textFields<T extends object>(draft: T, update: (next: T) => void, disabled?: boolean) {
  return <K extends TextKey<T>>(key: K) => ({
    value: draft[key],
    disabled,
    onChange: (event: ChangeEvent<TextControl>) => update({...draft, [key]: event.currentTarget.value}),
  });
}

export function defaultSelect(title: string, field: {value: string; onChange: (event: ChangeEvent<TextControl>) => void},
  options: string[], label = (option: string) => option) {
  const {value} = field;
  return <label>{title}<select {...field}>
    <option value="">Default</option>
    {value && !options.includes(value) && <option value={value}>{value}</option>}
    {options.map(option => <option key={option} value={option}>{label(option)}</option>)}
  </select></label>;
}

export function useEditor<T extends {draft: object; revision?: string}>(initial: T, {busy = false, startOpen = false} = {}) {
  const [selected, select] = useState<(T & {dirty?: boolean}) | undefined>(startOpen ? initial : undefined);
  const editor = selected ?? initial;
  const update = (patch: Partial<T['draft']>) => select({...editor, draft: {...editor.draft, ...patch}, dirty: true});
  const field = textFields<T['draft']>(editor.draft, update, busy);
  const stale = editor.revision !== initial.revision;
  const resume = () => select({...editor, revision: initial.revision});
  const submit = (save: () => void, invalid = false) => (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!busy && !stale && !invalid) save();
  };
  return {...editor, submit, open: !!selected, dirty: !!selected?.dirty, stale, resume, select, update, field, reset: () => select(undefined)};
}

export function action(label: string, onClick: () => void, isDisabled?: boolean, children?: string) {
  return <Button size="sm" label={label} onClick={onClick} isDisabled={isDisabled}>{children}</Button>;
}

export function ghostAction(label: string, onClick: () => void, isDisabled?: boolean, children?: string) {
  return <Button variant="ghost" size="sm" label={label} onClick={onClick} isDisabled={isDisabled}>{children}</Button>;
}

export function Feedback({error, notice}: {error?: string; notice?: string}) {
  return <>{error && <Text as="p" role="alert" className="preferences-error">{error}</Text>}
    {notice && <Text as="p" role="status">{notice}</Text>}</>;
}

export function resourceStatus(...resources: {value: unknown; error?: string; reload: () => void}[]) {
  const error = resources.find(item => item.error != null)?.error;
  if (error) return <><Feedback error={error} />{action('Retry', () => {
    for (const item of resources) if (item.error) item.reload();
  })}</>;
  return resources.some(item => !item.value) ? <Text as="p" role="status">Loading…</Text> : null;
}

export function useModelSuggestions(models?: {selector: string}[], roles?: ModelCatalog['roles']) {
  const id = useId();
  const suggestions = useMemo(() => <datalist id={id}>
    {roles?.map(({role}) => <option key={`@${role}`} value={`@${role}`} />)}
    {models?.map(({selector}) => <option key={selector} value={selector} />)}
  </datalist>, [id, models, roles]);
  return {id, suggestions};
}

export function ModelSelectors({value, placeholder, onChange}: {
  value: string; placeholder: string; onChange: (event: ChangeEvent<HTMLInputElement>) => void;
}) {
  const [catalog, setCatalog] = useState<ModelCatalog>();
  const {id, suggestions} = useModelSuggestions(catalog?.models, catalog?.roles);
  const requested = useRef(false);
  const openOnArrival = useRef<HTMLInputElement | null>(null);
  useEffect(() => {
    const input = openOnArrival.current;
    openOnArrival.current = null;
    if (catalog && input?.matches(':enabled:focus') && input.ownerDocument.defaultView?.navigator.userActivation.isActive) {
      input.showPicker();
    }
  }, [catalog]);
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
      onChange={onChange} /></label>
    {suggestions}
  </>;
}
