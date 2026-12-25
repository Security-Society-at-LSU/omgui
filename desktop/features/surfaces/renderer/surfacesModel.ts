import type {SurfaceButton, SurfaceEntry, SurfaceInput, SurfaceLink, SurfaceModifiers, SurfaceMode, SurfacesSnapshot} from '../shared/api';

export const LAUNCHER = 'launcher';
const TAB_LABEL_CHARS = 18;
const LINE_PX = 40;
export const ZOOM = {min: 0.25, max: 4, step: 1.25} as const;

export interface SurfaceWorkbench<T extends string> {
  readonly visible: ReadonlySet<T>;
  instanceFor(kind: 'surfaces' | 'chat'): T;
  revealTile(tile: T, beside: T): boolean;
}

export class SurfaceSelections {
  private visible = new Map<string, string>();

  update(instance: string, uri: string | null) {
    if (uri) this.visible.set(instance, uri);
    else this.visible.delete(instance);
    return new Set(this.visible.values());
  }

  reveal<T extends string>(bench: SurfaceWorkbench<T> | null, session: string, uri: string) {
    const target = bench && ([...bench.visible].find(instance => this.visible.get(instance) === uri)
      ?? bench.instanceFor('surfaces'));
    const overlay = !bench || !target || !bench.revealTile(target, bench.instanceFor('chat'));
    const request = {uri};
    return {
      session, uri, overlay,
      forTile: (instance: string, shown: boolean) => !overlay && shown && instance === target ? request : undefined,
    };
  }
}

export function activeSurface(open: readonly SurfaceEntry[], choice: string | null): SurfaceEntry | null {
  if (choice === LAUNCHER) return null;
  return open.find(entry => entry.uri === choice) ?? open[0] ?? null;
}

export function tabLabel(name: string): string {
  const chars = [...name];
  return chars.length > TAB_LABEL_CHARS ? `${chars.slice(0, TAB_LABEL_CHARS - 1).join('').trimEnd()}…` : name;
}

export function kindLabel(server: string, mode: SurfaceMode): string {
  if (server === 'browser') return 'Browser';
  if (server === 'docs' || mode === 'document') return 'Document';
  if (server === 'vm') return 'VM or desktop (VNC)';
  if (server === 'docker') return 'Docker';
  if (server === 'peer-docker') return 'Docker · View only';
  return server;
}

export function browserNote(snapshot: SurfacesSnapshot): {text: string; warning: boolean} {
  const {browser} = snapshot;
  if (!browser) {
    return {text: 'Pages open in this tile only with a Chromium-based browser such as Chrome or Edge, and none was found. Install one, or run `npx playwright install chromium`.', warning: true};
  }
  const kind = snapshot.capture === 'virtualDisplay' ? 'Headed' : 'Headless';
  const sandbox = browser.sandbox ? '' : ', without Chrome’s sandbox (this kernel restricts user namespaces)';
  return {text: `${kind} ${browser.label}${sandbox}`, warning: false};
}

export function captureNote(snapshot: SurfacesSnapshot): {text: string; warning: boolean} | null {
  if (snapshot.virtualDisplayUnavailable !== null) {
    return {text: `Virtual display unavailable: ${snapshot.virtualDisplayUnavailable}`, warning: true};
  }
  if (snapshot.capturePending) {
    return {text: 'The open browser tabs keep the current capture; new tabs use this one once they close.', warning: false};
  }
  if (snapshot.capture === 'virtualDisplay') {
    return {text: 'Each tab runs headed Chrome on its own Xvfb display, captured raw.', warning: false};
  }
  return null;
}

type Size = Pick<SurfaceEntry, 'width' | 'height'>;
type Point = {x: number; y: number};
type Placement = Point & {scale: number};

export function placement(box: Size, size: Size): Placement | null {
  if (box.width <= 0 || box.height <= 0 || size.width <= 0 || size.height <= 0) return null;
  const scale = Math.min(box.width / size.width, box.height / size.height);
  return {scale, x: (box.width - size.width * scale) / 2, y: (box.height - size.height * scale) / 2};
}

export function toSurface(point: Point, place: Placement, size: Size, clamp: boolean): Point | null {
  const x = (point.x - place.x) / place.scale;
  const y = (point.y - place.y) / place.scale;
  if (x >= 0 && y >= 0 && x < size.width && y < size.height) return {x, y};
  if (!clamp) return null;
  return {x: Math.min(Math.max(x, 0), size.width - 1), y: Math.min(Math.max(y, 0), size.height - 1)};
}

export function modifiers(event: {shiftKey: boolean; ctrlKey: boolean; altKey: boolean; metaKey: boolean}): SurfaceModifiers {
  return {shift: event.shiftKey, ctrl: event.ctrlKey, alt: event.altKey, meta: event.metaKey};
}

export function mouseButton(button: number): SurfaceButton | null {
  return (['left', 'middle', 'right', 'back', 'forward'] as const)[button] ?? null;
}

export function wheelDelta(event: {deltaX: number; deltaY: number; deltaMode: number}, scale: number, pageHeight: number):
  {dx: number; dy: number} {
  const unit = event.deltaMode === 1 ? LINE_PX : event.deltaMode === 2 ? pageHeight : 1;
  const limit = (value: number) => Math.max(-100_000, Math.min(100_000, value * unit / scale));
  return {dx: limit(event.deltaX), dy: limit(event.deltaY)};
}

type KeyEvent = Pick<KeyboardEvent, 'key' | 'code' | 'shiftKey' | 'ctrlKey' | 'altKey' | 'metaKey'>;

type Press = Extract<SurfaceInput, {pressed: boolean}>;

function heldId(input: Press): string {
  return input.kind === 'key' ? `key:${input.code}` : `button:${input.button}`;
}

export class InputQueue {
  private pending: SurfaceInput[] = [];
  private readonly pressed = new Map<string, Press>();
  private readonly started = new Set<string>();
  private point = {x: 0, y: 0};
  private modifiers: SurfaceModifiers = {shift: false, ctrl: false, alt: false, meta: false};
  private sending = false;
  private closed = false;

  constructor(
    private readonly send: (input: SurfaceInput) => Promise<void>,
    private readonly failed: (error: unknown) => void,
  ) {}

  get dragging(): boolean {
    for (const press of this.pressed.values()) if (press.kind === 'mouseButton') return true;
    return false;
  }

  key(event: KeyEvent, pressed: boolean): boolean {
    const {key, code} = event;
    if (!key || key === 'Unidentified' || key === 'Dead' || key === 'Process') return false;
    const mods = modifiers(event);
    if (pressed && !mods.ctrl && !mods.alt && !mods.meta && [...key].length === 1 && !/\p{Cc}/u.test(key)) {
      return this.push({kind: 'text', text: key});
    }
    return this.push({kind: 'key', key, code, pressed, modifiers: mods});
  }

  push(input: SurfaceInput): boolean {
    if (this.closed) return false;
    if ('pressed' in input) {
      const id = heldId(input);
      if (input.pressed) this.pressed.set(id, input);
      else if (!this.pressed.delete(id)) return false;
    }
    if ('x' in input) this.point = input;
    if ('modifiers' in input) this.modifiers = input.modifiers;
    if ((input.kind === 'mouseMove' || input.kind === 'resize') && this.pending.at(-1)?.kind === input.kind) {
      this.pending[this.pending.length - 1] = input;
    } else this.pending.push(input);
    if (!this.sending) void this.drain();
    return true;
  }

  get size(): number {
    return this.pending.length;
  }

  releaseHeld(kind?: Press['kind']): void {
    if (!this.pressed.size) return;
    for (const [id, press] of [...this.pressed].reverse()) {
      if (kind && press.kind !== kind) continue;
      this.pressed.delete(id);
      if (this.closed && !this.started.has(id)) continue;
      const modifiers = this.modifiers;
      this.pending.push(press.kind === 'key'
        ? {...press, pressed: false, modifiers}
        : {...press, x: this.point.x, y: this.point.y, pressed: false, modifiers});
    }
    if (!this.sending && this.pending.length) void this.drain();
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.pending = this.pending.filter(input =>
      'pressed' in input && !input.pressed && this.started.delete(heldId(input)));
    this.releaseHeld();
  }

  private async drain(): Promise<void> {
    this.sending = true;
    try {
      for (let input = this.pending.shift(); input; input = this.pending.shift()) {
        if ('pressed' in input) {
          const id = heldId(input);
          if (input.pressed) this.started.add(id);
          else this.started.delete(id);
        }
        try {
          await this.send(input);
        } catch (error) {
          this.failed(error);
        }
      }
    } finally {
      this.sending = false;
    }
  }
}

export function followSurfaces<T, Cursor extends string | number>(
  read: (cursor: Cursor | null) => Promise<T | null>,
  show: (next: T | null, signal: AbortSignal) => Cursor | undefined | Promise<Cursor | undefined>,
  fail: (error: unknown) => void,
) {
  const controller = new AbortController();
  const {signal} = controller;
  let retry: ReturnType<typeof setTimeout> | undefined;
  async function follow() {
    let cursor: Cursor | null = null;
    try {
      while (!signal.aborted) {
        const next = await read(cursor);
        if (signal.aborted) return;
        cursor = await show(next, signal) ?? cursor;
      }
    } catch (error) {
      if (signal.aborted) return;
      fail(error);
      retry = setTimeout(follow, 2_000);
    }
  }
  void follow();
  return () => {
    controller.abort();
    clearTimeout(retry);
  };
}

export function nextZoom(zoom: number, larger: boolean): number {
  return larger ? Math.min(zoom * ZOOM.step, ZOOM.max) : Math.max(zoom / ZOOM.step, ZOOM.min);
}

export function linkAt(links: readonly SurfaceLink[], x: number, y: number): {link: SurfaceLink; index: number} | null {
  const index = links.findIndex(link => x >= link.x && y >= link.y && x <= link.x + link.width && y <= link.y + link.height);
  return index < 0 ? null : {link: links[index]!, index};
}
