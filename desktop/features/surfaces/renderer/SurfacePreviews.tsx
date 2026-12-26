import {client} from './client';
import type {SurfaceGalleryProps, SurfaceReferenceProps} from './api';
import {createContext, useContext, useEffect, useRef, useState} from 'react';
import {Text} from '@astryxdesign/core/Text';
import type {SurfacePreview, SurfacePreviewTarget} from '../shared/api';
import {SurfacePreviewCard} from './SurfacePreviewCard';

export const ChatSurfaces = createContext<{
  session: string | null;
  active: ReadonlySet<string>;
  reveal: (session: string, uri: string) => void;
} | null>(null);

export const PreviewScope = createContext('');

const MAX_IN_FLIGHT = 2;
const MAX_CACHE = 64;
const URL_SETTLE_MS = 300;
const cache = new Map<string, SurfacePreview | null>();
const pending = new Map<string, Promise<SurfacePreview | null>>();
const queue: Array<() => void> = [];
let availableSlots = MAX_IN_FLIGHT;

function getCachedPreview(key: string) {
  const value = cache.get(key);
  if (value !== undefined) {
    cache.delete(key);
    cache.set(key, value);
  }
  return value;
}

async function loadPreview(key: string, session: string, target: SurfacePreviewTarget) {
  if (availableSlots > 0) availableSlots--;
  else await new Promise<void>(resolve => queue.push(resolve));
  try {
    const result = await client().surfacesPreview(session, target);
    cache.set(key, result);
    if (cache.size > MAX_CACHE) cache.delete(cache.keys().next().value!);
    return result;
  } finally {
    const next = queue.shift();
    if (next) next();
    else availableSlots++;
  }
}

function thumbnail(key: string, session: string, target: SurfacePreviewTarget) {
  const cached = getCachedPreview(key);
  if (cached !== undefined) return Promise.resolve(cached);
  const loading = pending.get(key);
  if (loading) return loading;
  const request = loadPreview(key, session, target).finally(() => pending.delete(key));
  pending.set(key, request);
  return request;
}

function cardKind({kind, value}: SurfacePreviewTarget) {
  if (kind === 'url' || value.startsWith('surface://browser/')) return 'browser';
  if (kind === 'surface') return value.startsWith('surface://vm/') ? 'desktop' : 'surface';
  if (/\.x?html?$/i.test(value)) return 'browser';
  return /\.(?:png|jpe?g|webp|gif|bmp)$/i.test(value) ? 'image' : 'document';
}

export function SurfaceReference({session, target, description, fallback, className}: SurfaceReferenceProps) {
  const navigation = useContext(ChatSurfaces);
  const scope = useContext(PreviewScope);
  const {kind, value} = target;
  const enabled = navigation?.session === session;
  const key = `${session}\0${scope}\0${kind}\0${value}`;
  const element = useRef<HTMLSpanElement>(null);
  const [preview, setPreview] = useState<SurfacePreview | null | undefined>(() => (enabled ? getCachedPreview(key) : undefined));
  const [opened, setOpened] = useState<{key: string; uri: string}>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const type = cardKind(target);
  const optional = kind === 'url' || (kind === 'file' && type === 'browser');
  useEffect(() => {
    const cached = enabled ? getCachedPreview(key) : undefined;
    setPreview(cached);
    if (!enabled || cached !== undefined) return;
    const node = element.current;
    const view = node?.ownerDocument.defaultView;
    if (!view || !node) return;
    let disposed = false;
    let settle: number | undefined;
    const load = () => {
      void thumbnail(key, session, {kind, value}).then(result => {
        if (!disposed) setPreview(result);
      }, () => { if (!disposed) setPreview(null); });
    };
    const observer = new view.IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      observer.disconnect();
      if (kind === 'url') settle = view.setTimeout(load, URL_SETTLE_MS);
      else load();
    }, {rootMargin: '400px'});
    observer.observe(node);
    return () => { disposed = true; view.clearTimeout(settle); observer.disconnect(); };
  }, [enabled, key, kind, session, value]);

  if (!enabled || !navigation) return fallback;
  if (optional && !preview) return <Text type="inherit" ref={element}>{fallback}</Text>;
  if (preview === null && fallback !== undefined) return fallback;
  const uri = (opened?.key === key ? opened.uri : undefined) ?? preview?.uri ?? (kind === 'surface' ? value : undefined);
  const name = kind === 'url' ? new URL(value).host : kind === 'surface' ? description || value : value.split(/[/\\]/).at(-1) || value;
  const open = async () => {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    try {
      const selected = kind === 'file' && type !== 'browser'
        ? (await client().surfacesOpenSessionFile(session, value)).uri : uri;
      if (!selected) return;
      cache.delete(key);
      if (!element.current) return;
      setOpened({key, uri: selected});
      navigation.reveal(session, selected);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : 'Could not open this surface.');
    } finally { setBusy(false); }
  };
  return <Text type="inherit" ref={element}
    className={className ? `surface-preview-reference ${className}` : 'surface-preview-reference'} data-transcript-text="">
    <SurfacePreviewCard name={name} description={description} kind={type} preview={preview}
      active={!!uri && navigation.active.has(uri)} busy={busy} onOpen={() => void open()} />
    {error && <Text type="supporting" role="alert">{error}</Text>}
  </Text>;
}

export function SurfaceGallery({session, references}: SurfaceGalleryProps) {
  if (references.length === 0) return null;
  return (
    <Text type="inherit" className="surface-preview-gallery">
      {references.map(({target, label}) => (
        <SurfaceReference key={`${target.kind}\0${target.value}`} session={session} target={target}
          description={label} fallback={null} className="surface-preview-item" />
      ))}
    </Text>
  );
}
