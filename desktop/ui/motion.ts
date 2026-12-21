import {createSubscriptions} from './subscriptions';
import {useSyncExternalStore} from 'react';

let motionQuery: MediaQueryList | undefined;
function systemMotion() {
  return motionQuery ??= matchMedia('(prefers-reduced-motion: reduce)');
}
const motionPreference = 'data-omgui-reduce-motion';
const motion = createSubscriptions(notify => {
  const observer = new MutationObserver(notify);
  observer.observe(document.documentElement, {attributes: true, attributeFilter: [motionPreference]});
  systemMotion().addEventListener('change', notify);
  return () => {
    observer.disconnect();
    systemMotion().removeEventListener('change', notify);
  };
});

export function reducedMotion(preference: string | null, system: () => Pick<MediaQueryList, 'matches'>) {
  return preference === null ? system().matches : preference === 'true';
}

function readReducedMotion() {
  return reducedMotion(document.documentElement.getAttribute(motionPreference), systemMotion);
}

const ignoreMotionChanges = () => () => {};
const motionNotUsed = () => false;

export function useReducedMotion(active: boolean) {
  return useSyncExternalStore(active ? motion.subscribe : ignoreMotionChanges,
    active ? readReducedMotion : motionNotUsed, motionNotUsed);
}
