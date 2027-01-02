import {client} from './client';
import {useSyncExternalStore} from 'react';
import {applyTheme} from './applyTheme';
import {createThemeStore} from './themeStore';
import {thoughtStreamMode, thoughtStreams} from './thoughtStream';
import type {ThemeDraftRequest, ThemeSnapshot} from '../shared/api';

let schemeQuery: MediaQueryList | undefined;
function systemScheme() {
  return schemeQuery ??= matchMedia('(prefers-color-scheme: dark)');
}
let fullRead = false;
const store = createThemeStore({
  themeRead: (dark, revision) => {
    const full = fullRead;
    fullRead = false;
    return client().themeRead(dark, full ? undefined : revision);
  },
  themeEdit: edit => client().themeEdit(edit),
}, () => systemScheme().matches);
const roots = new Set<HTMLElement>();
let updates: AbortController;
let painted: ThemeSnapshot | null = null;
store.subscribe(() => {
  const {snapshot} = store.getSnapshot();
  if (painted === snapshot) return;
  painted = snapshot;
  for (const root of roots) applyTheme(snapshot, root);
});
function workspaceChanged() {
  fullRead = true;
  refreshTheme();
}

export function watchThemeUpdates(events: EventTarget, desktop: boolean, onWorkspace: () => void, poll: () => void) {
  if (!desktop) {
    events.addEventListener('omgui-workspace-changed', onWorkspace);
    return () => events.removeEventListener('omgui-workspace-changed', onWorkspace);
  }
  const timer = setInterval(poll, 500);
  return () => clearInterval(timer);
}

function trackScrolling(root: HTMLElement) {
  const timers = new Map<Element, ReturnType<typeof setTimeout>>();
  let hovered: Element | undefined;

  function setHovered(element?: Element) {
    if (element === hovered) return;
    if (hovered && !timers.has(hovered)) hovered.removeAttribute('data-omgui-scrolling');
    hovered = element;
    hovered?.setAttribute('data-omgui-scrolling', '');
  }

  function pointerMove(event: PointerEvent) {
    const element = event.target as HTMLElement;
    if (event.pointerType === 'touch' || !element.offsetWidth) return setHovered();
    const vertical = element.scrollHeight > element.clientHeight;
    const horizontal = element.scrollWidth > element.clientWidth;
    if (!vertical && !horizontal) return setHovered();

    const rect = element.getBoundingClientRect();
    const x = (event.clientX - rect.left) * element.offsetWidth / rect.width - element.clientLeft;
    const y = (event.clientY - rect.top) * element.offsetHeight / rect.height - element.clientTop;
    const onBar = (vertical && (x < 0 || x >= element.clientWidth)) ||
      (horizontal && (y < 0 || y >= element.clientHeight));
    setHovered(onBar ? element : undefined);
  }

  function reveal(event: Event) {
    const element = event.target as Element;
    if (!element?.classList) return;
    if (!timers.has(element)) element.setAttribute('data-omgui-scrolling', '');
    clearTimeout(timers.get(element));
    timers.set(element, setTimeout(() => {
      timers.delete(element);
      if (element !== hovered) element.removeAttribute('data-omgui-scrolling');
    }, 450));
  }
  const listeners = new AbortController();
  const options = {capture: true, passive: true, signal: listeners.signal};
  root.addEventListener('pointermove', pointerMove, options);
  root.addEventListener('pointerout', event => {
    if (event.target === hovered) setHovered();
  }, options);
  root.addEventListener('scroll', reveal, options);
  return () => {
    listeners.abort();
    setHovered();
    for (const [element, timer] of timers) {
      clearTimeout(timer);
      element.removeAttribute('data-omgui-scrolling');
    }
  };
}

export function attachTheme(root: HTMLElement) {
  const stopScrolling = trackScrolling(root);
  roots.add(root);
  if (painted) applyTheme(painted, root);
  if (roots.size === 1) {
    refreshTheme();
    const stop = watchThemeUpdates(window, client().host === 'desktop', workspaceChanged, () => {
      for (const root of roots) {
        if (!root.ownerDocument.hidden) { void store.refresh(); break; }
      }
    });
    updates = new AbortController();
    const {signal} = updates;
    systemScheme().addEventListener('change', refreshTheme, {signal});
    window.addEventListener('focus', refreshTheme, {signal});
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) refreshTheme();
    }, {signal});
    signal.addEventListener('abort', stop, {once: true});
  }
  return () => {
    stopScrolling();
    roots.delete(root);
    applyTheme(null, root);
    if (!roots.size) updates.abort();
  };
}

function refreshTheme() {
  void store.refresh(true);
}

export const editTheme = store.edit;
export const refreshThemeNow = () => store.refresh(true);
export const getLiveTheme = () => store.getSnapshot().snapshot;
export const previewTheme = (draft: ThemeDraftRequest) => client().themePreview(draft);
export const duringProfileSwitch = store.duringProfileSwitch;

const readThoughtStream = () => thoughtStreams[thoughtStreamMode(store.getSnapshot().snapshot?.values)];

export function useThoughtStream() {
  return useSyncExternalStore(store.subscribe, readThoughtStream);
}

export function useLiveTheme() {
  return {...useSyncExternalStore(store.subscribe, store.getSnapshot), edit: store.edit};
}
