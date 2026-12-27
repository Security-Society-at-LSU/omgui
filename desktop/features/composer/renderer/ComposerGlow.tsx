import {useLayoutEffect, useReducer, useRef, useState} from 'react';
import {observeResizeAfterLayout} from '../../../ui/sharedResizeObserver';
import {painter, type GlowState, type GlowUpdate} from './glowPainter';
import type {VoiceSignal} from '../shared/api';
import {useSlots as useSettings} from './slots';

declare const process: {readonly env: {readonly NODE_ENV?: string}};

type Props = {state: Exclude<GlowState, 'voice'> | undefined; voice: VoiceSignal | null};

export function ComposerGlow({state, voice}: Props) {
  const {useGlowSettings} = useSettings();
  const settings = useGlowSettings();
  const mode = voice ? 'voice' : state;
  const active = settings?.glow.enabled && mode && settings.glow[mode] ? mode : undefined;
  const [retained, setRetained] = useState<GlowState | undefined>(active);
  const shown = active ?? (retained && settings?.glow.enabled && settings.glow[retained] ? retained : undefined);
  if (shown !== retained) setRetained(shown);
  const ref = useRef<HTMLCanvasElement>(null);
  const background = shown !== undefined && shown !== 'voice';
  const worker = useRef<Worker | null>(null);
  const [windowRevision, moved] = useReducer(n => n + 1, 0);
  useLayoutEffect(() => {
    if (!background) return;
    return () => {
      worker.current?.terminate();
      worker.current = null;
    };
  }, [background]);
  useLayoutEffect(() => {
    const canvas = ref.current;
    if (!canvas || !settings) return;
    const doc = canvas.ownerDocument;
    const win = doc.defaultView!;
    const motion = win.matchMedia('(prefers-reduced-motion: reduce)');
    if (!active) {
      let exiting = true;
      const finish = () => { if (exiting) setRetained(undefined); };
      if (!canvas.dataset.ready || doc.hidden || (settings.reduceMotion ?? motion.matches)) return finish();
      const stop = observeResizeAfterLayout(canvas, () => {
        stop?.();
        const fade = canvas.getAnimations().find(a => 'transitionProperty' in a && a.transitionProperty === 'opacity');
        if (!fade) return finish();
        fade.finished.then(finish, finish);
      });
      doc.addEventListener('visibilitychange', finish);
      if (settings.reduceMotion === null) motion.addEventListener('change', finish);
      return () => {
        exiting = false;
        stop?.();
        doc.removeEventListener('visibilitychange', finish);
        motion.removeEventListener('change', finish);
      };
    }
    const voicePaint = active === 'voice'
      ? painter(canvas.getContext('2d')!, {state: active, settings: settings.glow, voice, clock: win}) : null;
    let visible = false;
    let bounds: GlowUpdate['bounds'] | undefined;
    const refresh = () => {
      if (!visible || doc.hidden || !bounds) {
        voicePaint?.pause();
        worker.current?.postMessage(null);
        return;
      }
      const reduced = settings.reduceMotion ?? motion.matches;
      canvas.dataset.reduced = String(reduced);
      if (active !== 'voice') {
        const update: GlowUpdate = {state: active, settings: settings.glow, bounds, reduced};
        if (!worker.current) {
          worker.current = new Worker(process.env.NODE_ENV === 'development'
            ? '/features/composer/renderer/composerGlow.worker.ts' : './composerGlow.worker.js', {type: 'module'});
          worker.current.addEventListener('message', ({data}) => {
            if (data === 'ready') canvas.dataset.ready = 'true';
          });
          update.canvas = canvas.transferControlToOffscreen();
          worker.current.postMessage(update, [update.canvas]);
        } else worker.current.postMessage(update);
        return;
      }
      voicePaint!.refresh(bounds, reduced);
      canvas.dataset.ready = 'true';
    };
    const intersection = new win.IntersectionObserver(([entry]) => {
      visible = entry.isIntersecting;
      if (bounds) refresh();
    });
    intersection.observe(canvas);
    const stop = observeResizeAfterLayout(canvas, entry => {
      if (canvas.ownerDocument !== doc) return moved();
      if (!entry) return;
      if (canvas.checkVisibility({visibilityProperty: true, contentVisibilityAuto: true})) {
        const body = canvas.offsetParent!;
        const {width: w, height: h} = body.getBoundingClientRect();
        const {width, height} = entry.contentRect;
        const r = Math.min(parseFloat(win.getComputedStyle(body).borderTopLeftRadius), w / 2, h / 2);
        bounds = {width, height, w, h, r};
      } else bounds = undefined;
      if (visible) refresh();
    });
    doc.addEventListener('visibilitychange', refresh);
    motion.addEventListener('change', refresh);
    return () => {
      voicePaint?.pause();
      worker.current?.postMessage(null);
      intersection.disconnect();
      stop?.();
      doc.removeEventListener('visibilitychange', refresh);
      motion.removeEventListener('change', refresh);
    };
  }, [active, shown, settings, voice, windowRevision]);
  return shown ? <canvas key={background ? 'worker' : 'voice'} ref={ref} className="composer-glow"
    data-state={shown} data-exiting={!active || undefined} aria-hidden="true" /> : null;
}
