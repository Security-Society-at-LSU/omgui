import {plainText, isPlainRecord, int} from '../../../app/shared/validation';
import {hasPngSignature} from '../../../app/shared/attachments';
import {isRasterLink} from '../../images/shared/api';
import {parseSessionId} from '../../../app/shared/sessionId';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

export const SURFACE_DOCUMENT_EXTENSIONS = ['pdf', 'xlsx', 'xlsm', 'docx', 'pptx', 'png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp'] as const;
export const SURFACE_HTML_EXTENSIONS = ['html', 'htm', 'xhtml'] as const;

export type SurfaceMode = 'pixel' | 'document';
export type BrowserCapture = 'screencast' | 'virtualDisplay';
export type SurfaceEntry = ReturnType<typeof parseEntryValue>;
export type SurfaceOffer = ReturnType<typeof parseOffer>;
export type SurfacesSnapshot = NonNullable<ReturnType<typeof parseSurfacesSnapshot>>;

export interface SurfaceFrame {
  generation: number;
  width: number;
  height: number;
  mime: 'image/png' | 'image/jpeg' | '';
  data: Uint8Array | null;
  problem: string | null;
}

export type SurfaceLink = ReturnType<typeof parseLink>;
export type SurfacePage = SurfaceDocument['pages'][number];
export type SurfaceDocument = ReturnType<typeof parseSurfaceDocument>;
export type SurfacePreview = NonNullable<ReturnType<typeof parseSurfacePreview>>;

export type SurfacePreviewTarget = {kind: 'file' | 'surface' | 'url'; value: string};

export interface SurfaceModifiers {
  shift: boolean;
  ctrl: boolean;
  alt: boolean;
  meta: boolean;
}

export type SurfaceButton = 'left' | 'middle' | 'right' | 'back' | 'forward';

export type SurfaceInput =
  | {kind: 'mouseMove'; x: number; y: number}
  | {kind: 'mouseButton'; x: number; y: number; button: SurfaceButton; pressed: boolean; modifiers: SurfaceModifiers}
  | {kind: 'scroll'; x: number; y: number; dx: number; dy: number; modifiers: SurfaceModifiers}
  | {kind: 'key'; key: string; code: string; pressed: boolean; modifiers: SurfaceModifiers}
  | {kind: 'text'; text: string}
  | {kind: 'resize'; width: number; height: number};

export type SurfacesApi = ApiFor<typeof surfacesRequests>;

const formats = new Set<string>([...SURFACE_DOCUMENT_EXTENSIONS, ...SURFACE_HTML_EXTENSIONS]);
const ephemeralSurface = /^surface:\/\/(?:browser\/tab\d+|docs\/\d+)$/u;

export function surfaceTarget(href: string): SurfacePreviewTarget | undefined {
  if (/^surface:\/\/[^/]+\/.+/u.test(href)) {
    return ephemeralSurface.test(href) ? undefined : {kind: 'surface', value: href};
  }
  if (/^https?:\/\//i.test(href)) {
    try {
      const url = new URL(href);
      if (!url.username && !url.password) return {kind: 'url', value: url.href};
    } catch {  }
    return;
  }
  if (/^(?:\/\/|[a-z]+:\/\/)|[?#]|%2f|%5c/i.test(href)) return;
  try {
    const value = decodeURIComponent(href);
    const extension = value.slice(value.lastIndexOf('.') + 1).toLowerCase();
    if (value.includes('.') && formats.has(extension) && !isRasterLink(href)) return {kind: 'file', value};
  } catch {  }
}

export const surfaceTiles = {
  surfaces: {title: 'Surfaces', icon: 'viewColumns', lifecycle: 'own'},
} as const;

export const surfaceGestures = {
  surfaces: [
    'surfacesOpenUrl', 'surfacesOpenInBrowser', 'surfacesOpenFile', 'surfacesOpenSessionFile', 'surfacesConnect', 'surfacesOpenAvailable',
    'surfacesClose', 'surfacesSetCapture', 'surfacesOpenLink',
  ],
  chat: ['surfacesOpenSessionFile', 'surfacesOpenInBrowser'],
  session: ['surfacesOpenInBrowser'],
  agents: ['surfacesOpenInBrowser'],
  peers: ['surfacesOpenInBrowser'],
} as const;

export function imageSurfaceTarget(src: string) {
  const target = surfaceTarget(src);
  return target?.kind === 'url' ? undefined : target;
}

export function previewableReference(url: string, fallback: (url: string) => boolean): boolean {
  const target = surfaceTarget(url);
  return target ? target.kind !== 'url' : fallback(url);
}

export const SURFACES_WAIT_MS = 25_000;
export const SURFACE_FRAME_WAIT_MS = 10_000;
const MAX_URI = 512;
const MAX_URL = 8_192;
const MAX_PATH = 4_096;
const SURFACE_PREVIEW_MAX_EDGE = 640;
const MAX_PREVIEW_BYTES = 2 * 1024 * 1024;
const MAX_KEY = 64;
const MAX_TEXT = 4_096;
const MAX_TEXT_FIELD = 4_096;
const MAX_EDGE = 8_192;
const MAX_SCROLL = 100_000;
const MAX_PAGES = 100_000;
const MAX_LINKS = 512;
const MAX_SURFACES = 512;
const MAX_REVISION = 32;

function nullableText(value: unknown, max: number, label: string): string | null {
  return value === null || value === undefined ? null : plainText(value, max, label);
}

function finite(value: unknown, min: number, max: number, label: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < min || value > max) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

function parseSurfaceUri(value: unknown): string {
  const uri = plainText(value, MAX_URI, 'surface');
  if (!/^surface:\/\/[^/]+\/.+$/u.test(uri)) throw new TypeError('Invalid surface');
  return uri;
}

export function parseSurfaceUrl(value: unknown): string {
  const url = plainText(value, MAX_URL, 'page address').trim();
  if (!url) throw new TypeError('Enter a page address');
  const scheme = /^([a-z][a-z0-9+.-]*):\/\//iu.exec(url)?.[1]?.toLowerCase();
  if ((scheme && scheme !== 'http' && scheme !== 'https') || /^(about|data|file|chrome|javascript|mailto):/iu.test(url)) {
    throw new TypeError('Only http and https pages open in a browser surface');
  }
  return url;
}

function parseSurfaceSessionPath(value: unknown): string {
  const path = plainText(value, MAX_PATH, 'file path');
  if (!path || path.trim() !== path) throw new TypeError('Invalid file path');
  if (/^[a-z][a-z0-9+.-]+:\/\//iu.test(path) || /^(file|data|javascript|about|chrome|mailto):/iu.test(path) ||
      path.startsWith('//') || path.startsWith('\\\\') || /[/\\]$/u.test(path)) {
    throw new TypeError('Invalid file path');
  }
  const body = /^[/\\]/u.test(path) ? path.slice(1) : path;
  for (const segment of body.split(/[/\\]/u)) {
    if (!segment || segment === '..') throw new TypeError('Invalid file path');
  }
  return path;
}

export function parseSurfacePreviewTarget(value: unknown): SurfacePreviewTarget {
  if (!isPlainRecord(value)) throw new TypeError('Invalid preview target');
  const keys = Reflect.ownKeys(value);
  if (keys.length !== 2 || !Object.hasOwn(value, 'kind') || !Object.hasOwn(value, 'value')) {
    throw new TypeError('Invalid preview target');
  }
  switch (value.kind) {
    case 'file': return {kind: 'file', value: parseSurfaceSessionPath(value.value)};
    case 'surface': return {kind: 'surface', value: parseSurfaceUri(value.value)};
    case 'url': return {kind: 'url', value: parseSurfaceUrl(value.value)};
    default: throw new TypeError('Invalid preview target');
  }
}

function parseCapture(value: unknown): BrowserCapture {
  if (value === 'screencast' || value === 'virtualDisplay') return value;
  throw new TypeError('Invalid browser capture');
}

function parseModifiers(value: unknown): SurfaceModifiers {
  if (!isPlainRecord(value)) throw new TypeError('Invalid input modifiers');
  const {shift, ctrl, alt, meta, ...rest} = value;
  if (typeof shift !== 'boolean' || typeof ctrl !== 'boolean' || typeof alt !== 'boolean' || typeof meta !== 'boolean' ||
      Object.keys(rest).length) {
    throw new TypeError('Invalid input modifiers');
  }
  return {shift, ctrl, alt, meta};
}

function coordinate(value: unknown): number {
  return finite(value, 0, MAX_EDGE, 'input position');
}

function parseButton(value: unknown): SurfaceButton {
  if (value === 'left' || value === 'middle' || value === 'right' || value === 'back' || value === 'forward') return value;
  throw new TypeError('Invalid mouse button');
}

export function parseSurfaceInput(value: unknown): SurfaceInput {
  if (!isPlainRecord(value)) throw new TypeError('Invalid surface input');
  const fields = Object.keys(value).length;
  const exactly = (count: number) => {
    if (fields !== count) throw new TypeError('Invalid surface input');
  };
  switch (value.kind) {
    case 'mouseMove':
      exactly(3);
      return {kind: 'mouseMove', x: coordinate(value.x), y: coordinate(value.y)};
    case 'mouseButton':
      exactly(6);
      if (typeof value.pressed !== 'boolean') throw new TypeError('Invalid surface input');
      return {kind: 'mouseButton', x: coordinate(value.x), y: coordinate(value.y), button: parseButton(value.button),
        pressed: value.pressed, modifiers: parseModifiers(value.modifiers)};
    case 'scroll':
      exactly(6);
      return {kind: 'scroll', x: coordinate(value.x), y: coordinate(value.y),
        dx: finite(value.dx, -MAX_SCROLL, MAX_SCROLL, 'scroll'), dy: finite(value.dy, -MAX_SCROLL, MAX_SCROLL, 'scroll'),
        modifiers: parseModifiers(value.modifiers)};
    case 'key': {
      exactly(5);
      const key = plainText(value.key, MAX_KEY, 'key');
      if (!key || typeof value.pressed !== 'boolean') throw new TypeError('Invalid surface input');
      return {kind: 'key', key, code: plainText(value.code, MAX_KEY, 'key code'), pressed: value.pressed,
        modifiers: parseModifiers(value.modifiers)};
    }
    case 'text': {
      exactly(2);
      const text = plainText(value.text, MAX_TEXT, 'text input');
      if (!text) throw new TypeError('Invalid text input');
      return {kind: 'text', text};
    }
    case 'resize':
      exactly(3);
      return {kind: 'resize', width: int(value.width, 1, MAX_EDGE, 'surface size'), height: int(value.height, 1, MAX_EDGE, 'surface size')};
    default:
      throw new TypeError('Invalid surface input');
  }
}

function pngEdges(data: Uint8Array): [number, number] | null {
  if (data.length < 24 || data[12] !== 0x49 || data[13] !== 0x48 || data[14] !== 0x44 || data[15] !== 0x52) return null;
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  return [view.getUint32(16), view.getUint32(20)];
}

export function parseSurfacePreview(value: unknown) {
  if (value === null || value === undefined) return null;
  if (!isPlainRecord(value)) throw new TypeError('Invalid surface preview');
  const {data, width, height, pages, uri} = value;
  if (!(data instanceof Uint8Array) || data.byteLength > MAX_PREVIEW_BYTES || !hasPngSignature(data)) {
    throw new TypeError('Invalid surface preview picture');
  }
  const edges = pngEdges(data);
  if (!edges || edges.some(edge => edge < 1 || edge > SURFACE_PREVIEW_MAX_EDGE)) throw new TypeError('Invalid surface preview picture');
  return {
    data,
    width: int(width, 1, 0xFFFF_FFFF, 'preview width'),
    height: int(height, 1, 0xFFFF_FFFF, 'preview height'),
    pages: int(pages, 0, MAX_PAGES, 'preview pages'),
    uri: uri === null || uri === undefined ? null : parseSurfaceUri(uri),
  };
}

function parseMode(value: unknown): SurfaceMode {
  if (value === 'pixel' || value === 'document') return value;
  throw new TypeError('Invalid surface mode');
}

function parseOffer(value: unknown) {
  if (!isPlainRecord(value)) throw new TypeError('Invalid surface');
  return {
    uri: parseSurfaceUri(value.uri),
    name: plainText(value.name, MAX_TEXT_FIELD, 'surface name'),
    server: plainText(value.server, MAX_TEXT_FIELD, 'surface server'),
    mode: parseMode(value.mode),
    width: int(value.width, 0, 0xFFFF_FFFF, 'surface width'),
    height: int(value.height, 0, 0xFFFF_FFFF, 'surface height'),
  };
}

function parseEntryValue(value: unknown) {
  const offer = parseOffer(value);
  const record = value as Record<string, unknown>;
  if (typeof record.shared !== 'boolean') throw new TypeError('Invalid surface');
  return {
    ...offer,
    shared: record.shared,
    version: int(record.version, 0, 0xFFFF_FFFF, 'document version'),
    problem: nullableText(record.problem, MAX_TEXT_FIELD, 'surface problem'),
  };
}

export function parseSurfaceEntry(json: string): SurfaceEntry {
  return parseEntryValue(JSON.parse(json));
}

export function parseSurfacesSnapshot(json: string | null | undefined) {
  if (json === null || json === undefined) return null;
  const value: unknown = JSON.parse(json);
  if (!isPlainRecord(value)) throw new TypeError('Invalid surfaces snapshot');
  const {revision, browser, capture, virtualDisplayUnavailable, capturePending, open, available} = value;
  if (typeof revision !== 'string' || revision.length > MAX_REVISION || !/^[0-9]+$/u.test(revision) ||
      typeof capturePending !== 'boolean' || !Array.isArray(open) || !Array.isArray(available) ||
      open.length > MAX_SURFACES || available.length > MAX_SURFACES) {
    throw new TypeError('Invalid surfaces snapshot');
  }
  let parsedBrowser = null;
  if (browser !== null) {
    if (!isPlainRecord(browser) || typeof browser.sandbox !== 'boolean') throw new TypeError('Invalid browser');
    parsedBrowser = {label: plainText(browser.label, MAX_TEXT_FIELD, 'browser'), sandbox: browser.sandbox};
  }
  return {
    revision,
    browser: parsedBrowser,
    capture: parseCapture(capture),
    virtualDisplayUnavailable: nullableText(virtualDisplayUnavailable, MAX_TEXT_FIELD, 'virtual display'),
    capturePending,
    open: open.map(parseEntryValue),
    available: available.map(parseOffer),
  };
}

export function parseSurfaceFrame(value: unknown): SurfaceFrame | null {
  if (value === null || value === undefined) return null;
  if (!isPlainRecord(value)) throw new TypeError('Invalid surface frame');
  const {generation, width, height, mime, data, problem} = value;
  if (mime !== 'image/png' && mime !== 'image/jpeg' && mime !== '') throw new TypeError('Invalid surface frame');
  if (data !== null && data !== undefined && !(data instanceof Uint8Array)) throw new TypeError('Invalid surface frame');
  const picture = data instanceof Uint8Array ? data : null;
  if ((picture === null) !== (mime === '')) throw new TypeError('Invalid surface frame');
  return {
    generation: int(generation, 0, Number.MAX_SAFE_INTEGER, 'frame generation'),
    width: int(width, 0, MAX_EDGE, 'frame width'),
    height: int(height, 0, MAX_EDGE, 'frame height'),
    mime,
    data: picture,
    problem: nullableText(problem, MAX_TEXT_FIELD, 'surface problem'),
  };
}

function parseLink(value: unknown) {
  if (!isPlainRecord(value)) throw new TypeError('Invalid document link');
  return {
    x: finite(value.x, -1e7, 1e7, 'document link'),
    y: finite(value.y, -1e7, 1e7, 'document link'),
    width: finite(value.width, 0, 1e7, 'document link'),
    height: finite(value.height, 0, 1e7, 'document link'),
    page: value.page === null || value.page === undefined ? null : int(value.page, 0, MAX_PAGES - 1, 'document link'),
    url: nullableText(value.url, MAX_URL, 'document link'),
  };
}

export function parseSurfaceDocument(json: string) {
  const value: unknown = JSON.parse(json);
  if (!isPlainRecord(value) || !Array.isArray(value.pages) || value.pages.length > MAX_PAGES) {
    throw new TypeError('Invalid document');
  }
  return {
    version: int(value.version, 0, 0xFFFF_FFFF, 'document version'),
    format: plainText(value.format, 16, 'document format'),
    pages: value.pages.map(page => {
      if (!isPlainRecord(page) || !Array.isArray(page.links) || page.links.length > MAX_LINKS) {
        throw new TypeError('Invalid document page');
      }
      return {
        width: finite(page.width, 0, 1e7, 'page size'),
        height: finite(page.height, 0, 1e7, 'page size'),
        links: page.links.map(parseLink),
      };
    }),
  };
}

const MAX_SURFACES_WAIT_MS = 30_000;
const MAX_ADDRESS = 255;
const MAX_PASSWORD = 1_024;
const MIN_PAGE_SCALE = 0.05;
const MAX_PAGE_SCALE = 8;

function parseSurfaceSession(value: unknown): string | null {
  return value === null ? null : parseSessionId(value);
}

function parseSurfaceAddress(value: unknown): string {
  const address = plainText(value, MAX_ADDRESS, 'VNC address').trim();
  if (!address || /\s/u.test(address)) throw new TypeError('Enter the VNC server as host:port');
  return address;
}

function parsePassword(value: unknown): string {
  if (typeof value !== 'string' || value.length > MAX_PASSWORD || value.includes('\0')) {
    throw new TypeError('Invalid VNC password');
  }
  return value;
}

function parseWait(value: unknown): number {
  return int(value, 0, MAX_SURFACES_WAIT_MS, 'wait');
}

function parseRevision(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value !== 'string' || !/^[0-9]{1,32}$/u.test(value)) throw new TypeError('Invalid surfaces revision');
  return value;
}

const surface = 'Opening or closing a surface requires a user gesture.';

function surfaceArgs([session, uri]: readonly unknown[]): [string | null, string] {
  return [parseSurfaceSession(session), parseSurfaceUri(uri)];
}

export const surfacesRequests = defineRequests({
  surfacesSnapshot: request<SurfacesSnapshot | null, [sessionId: string | null, revision: string | null, waitMs: number]>(3,
    ([session, revision, wait]) =>
    [parseSurfaceSession(session), parseRevision(revision), parseWait(wait)]),
  surfacesOpenUrl: request<SurfaceEntry, [sessionId: string | null, url: string]>(2, ([session, url]) =>
    [parseSurfaceSession(session), parseSurfaceUrl(url)]),
  surfacesOpenInBrowser: request<void, [url: string]>(1, ([url]) => [parseSurfaceUrl(url)]),
  surfacesOpenFile: request<SurfaceEntry | null, [sessionId: string | null]>(1, ([session]) => [parseSurfaceSession(session)]),
  surfacesPreview: request<SurfacePreview | null, [sessionId: string, target: SurfacePreviewTarget]>(2, ([session, target]) =>
    [parseSessionId(session), parseSurfacePreviewTarget(target)]),
  surfacesOpenSessionFile: request<SurfaceEntry, [sessionId: string, path: string]>(2, ([session, path]) =>
    [parseSessionId(session), parseSurfaceSessionPath(path)]),
  surfacesConnect: request<SurfaceEntry, [sessionId: string | null, address: string, password: string]>(3, ([session, address, password]) =>
    [parseSurfaceSession(session), parseSurfaceAddress(address), parsePassword(password)]),
  surfacesOpenAvailable: request<SurfaceEntry, [sessionId: string | null, uri: string]>(2, surfaceArgs),
  surfacesClose: request<void, [sessionId: string | null, uri: string]>(2, surfaceArgs),
  surfacesSetCapture: request<void, [capture: BrowserCapture]>(1, ([capture]) => [parseCapture(capture)]),
  surfacesFrame: request<SurfaceFrame | null, [sessionId: string | null, uri: string, generation: number | null, waitMs: number]>(4,
    ([session, uri, generation, wait]) =>
    [parseSurfaceSession(session), parseSurfaceUri(uri),
      generation === null ? null : int(generation, 0, Number.MAX_SAFE_INTEGER, 'frame generation'), parseWait(wait)]),
  surfacesRelease: request<void, [sessionId: string | null, uri: string]>(2, surfaceArgs),
  surfacesInput: request<void, [sessionId: string | null, uri: string, input: SurfaceInput]>(3, ([session, uri, input]) =>
    [parseSurfaceSession(session), parseSurfaceUri(uri), parseSurfaceInput(input)]),
  surfacesDocument: request<SurfaceDocument, [sessionId: string | null, uri: string]>(2, surfaceArgs),
  surfacesPage: request<Uint8Array, [sessionId: string | null, uri: string, version: number, page: number, scale: number]>(5,
    ([session, uri, version, page, scale]) =>
    [parseSurfaceSession(session), parseSurfaceUri(uri), int(version, 0, 0xFFFF_FFFF, 'document version'),
      int(page, 0, MAX_PAGES - 1, 'page'), finite(scale, MIN_PAGE_SCALE, MAX_PAGE_SCALE, 'page scale')]),
  surfacesOpenLink: request<void, [sessionId: string | null, uri: string, version: number, page: number, link: number]>(5,
    ([session, uri, version, page, link]) =>
    [parseSurfaceSession(session), parseSurfaceUri(uri), int(version, 0, 0xFFFF_FFFF, 'document version'),
      int(page, 0, MAX_PAGES - 1, 'page'), int(link, 0, MAX_LINKS - 1, 'link')]),
}, {
  gesture: {
    surfacesOpenUrl: surface,
    surfacesOpenInBrowser: surface,
    surfacesOpenFile: surface,
    surfacesOpenSessionFile: surface,
    surfacesConnect: surface,
    surfacesOpenAvailable: surface,
    surfacesClose: surface,
    surfacesSetCapture: surface,
    surfacesOpenLink: surface,
  },
});
