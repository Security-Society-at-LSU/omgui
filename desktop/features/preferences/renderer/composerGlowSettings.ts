import {createSubscriptions} from '../../../ui/subscriptions';
import {useSyncExternalStore} from 'react';
import type {BusySendMode, ComposerGlowSettings} from '../shared/api';

const {subscribe, notify} = createSubscriptions();
let busy: BusySendMode = 'queue';
let current: {glow: ComposerGlowSettings; reduceMotion: boolean | null} | undefined;

export function publishComposerSettings(glow: ComposerGlowSettings, reduceMotion: boolean | null, mode: BusySendMode) {
  const previous = current?.glow;
  if (previous && current?.reduceMotion === reduceMotion && previous.enabled === glow.enabled &&
      previous.voice === glow.voice && previous.working === glow.working && previous.waiting === glow.waiting &&
      previous.source === glow.source && previous.palette === glow.palette &&
      previous.colors.every((color, i) => color === glow.colors[i])) {
    if (busy === mode) return;
  } else current = {glow, reduceMotion};
  busy = mode;
  notify();
}

const snapshot = () => current;
const readMode = () => busy;

export function useBusyMessageMode() {
  return useSyncExternalStore(subscribe, readMode, readMode);
}

export function useGlowSettings() {
  return useSyncExternalStore(subscribe, snapshot, snapshot);
}
