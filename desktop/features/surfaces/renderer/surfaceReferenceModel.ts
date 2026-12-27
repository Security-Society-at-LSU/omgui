import type {SurfaceReferenceItem} from './api';
import {parseMarkdownAst, type MarkdownAstNode} from '@astryxdesign/core/Markdown/parser';
import type {MessageActivity} from '../../../app/shared/api';
import {type SurfacePreviewTarget, surfaceTarget} from '../shared/api';
import {fitsUtf8, isRecord} from '../../../app/shared/validation';

const SURFACE_TOOL_RE = /(?:^|[^A-Za-z0-9])surface_(open_browser|navigate|open_file|screenshot|click|type|scroll|page_text|elements|document_data)(?![A-Za-z0-9_])/;
const SURFACE_URI_RE = /^surface:\/\/([^/]+)\/(.+)$/u;
const INPUT_MARKER = '\n\nInput:\n';
const RESULT_MARKER = '\n\nResult:\n';
const MAX_SECTION_BYTES = 16 * 1024;
const MAX_LABEL_CHARS = 80;
const MAX_TURN_REFERENCES = 6;

function cleanLabel(raw: string): string {
  const cleaned = raw.replace(/[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}]/gu, '').trim();
  const chars = [...cleaned];
  if (chars.length <= MAX_LABEL_CHARS) return cleaned;
  return `${chars.slice(0, MAX_LABEL_CHARS - 1).join('').trimEnd()}…`;
}

function hostNormalized(url: string): string {
  if (!url || url.includes('://') || /^(?:about|data|file|chrome):/.test(url)) return url;
  return url.startsWith('localhost') || url.startsWith('127.') ? `http://${url}` : `https://${url}`;
}

export function canonicalWebUrl(raw: string): string | undefined {
  if (typeof raw !== 'string') return undefined;
  const trimmed = raw.trim();
  if (!trimmed || /[\p{Cc}\uD800-\uDFFF]/u.test(trimmed)) return undefined;
  try {
    const url = new URL(hostNormalized(trimmed));
    if ((url.protocol !== 'http:' && url.protocol !== 'https:') || url.username || url.password) return undefined;
    url.hash = '';
    return url.href;
  } catch {
    return undefined;
  }
}

function parseJsonSection(raw: string | undefined): Record<string, unknown> | undefined {
  if (!raw || !fitsUtf8(raw, MAX_SECTION_BYTES)) return undefined;
  try {
    const parsed: unknown = JSON.parse(raw);
    return isRecord(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
}

function stringField(record: Record<string, unknown> | undefined, key: string): string | undefined {
  const value = record?.[key];
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function parseToolRow(text: string) {
  const firstNewline = text.indexOf('\n');
  if (firstNewline === -1) return undefined;
  const match = SURFACE_TOOL_RE.exec(text.slice(0, firstNewline));
  if (!match) return undefined;

  const inputIndex = text.indexOf(INPUT_MARKER, firstNewline);
  if (inputIndex === -1) return undefined;
  const inputStart = inputIndex + INPUT_MARKER.length;
  const resultIndex = text.indexOf(RESULT_MARKER, inputStart);

  const input = parseJsonSection(resultIndex === -1 ? text.slice(inputStart) : text.slice(inputStart, resultIndex));
  if (!input) return undefined;

  const result = resultIndex === -1 ? undefined : parseJsonSection(text.slice(resultIndex + RESULT_MARKER.length));
  return {tool: match[1], input, result};
}

function webReference(url: string, title?: string): SurfaceReferenceItem {
  const host = cleanLabel(new URL(url).host || url);
  return {
    target: {kind: 'url', value: url},
    label: (title ? cleanLabel(title) : '') || host,
  };
}

function extractToolReference(text: string, browserUris: Map<string, string>): SurfaceReferenceItem | undefined {
  const parsed = parseToolRow(text);
  if (!parsed) return undefined;
  const {tool, input, result} = parsed;

  if (tool === 'open_browser' || tool === 'navigate') {
    const redirected = tool === 'navigate' ? stringField(result, 'url') : undefined;
    const rawUrl = redirected ?? stringField(input, 'url');
    const url = rawUrl ? canonicalWebUrl(rawUrl) : undefined;
    if (!url) return undefined;
    const uri = stringField(tool === 'open_browser' ? result : input, 'uri');
    if (uri && SURFACE_URI_RE.test(uri)) browserUris.set(uri, url);
    return webReference(url, stringField(result, 'title'));
  }

  if (tool === 'open_file') {
    const path = stringField(input, 'path');
    if (!path || !path.trim() || /[\p{Cc}\uD800-\uDFFF]/u.test(path)) return undefined;
    const basename = path.split(/[/\\]/).filter(Boolean).at(-1) ?? path;
    const label = cleanLabel(basename) || cleanLabel(path);
    return label ? {target: {kind: 'file', value: path}, label} : undefined;
  }

  const uri = stringField(input, 'uri');
  if (!uri || /[\p{Cc}\uD800-\uDFFF]/u.test(uri)) return undefined;
  const match = SURFACE_URI_RE.exec(uri);
  if (!match) return undefined;
  const [, server, address] = match;
  if (server === 'docs') return undefined;
  if (server === 'browser') {
    const url = browserUris.get(uri);
    return url ? webReference(url) : undefined;
  }
  const label = cleanLabel(address) || cleanLabel(uri);
  return label ? {target: {kind: 'surface', value: uri}, label} : undefined;
}

function isAbsolutePath(filePath: string): boolean {
  return filePath.startsWith('/') || filePath.startsWith('\\') || /^[A-Za-z]:[/\\]/.test(filePath);
}

function normalizePathForComparison(filePath: string, cwd?: string): string {
  const windowsStyle = /^[A-Za-z]:[/\\]/.test(filePath) || Boolean(cwd && /^[A-Za-z]:[/\\]/.test(cwd));
  const combined = !isAbsolutePath(filePath) && cwd ? `${cwd}/${filePath}` : filePath;
  const slashed = windowsStyle ? combined.replace(/\\/g, '/') : combined;
  const driveMatch = windowsStyle ? /^([A-Za-z]:)\/(.*)$/.exec(slashed) : null;
  const rootPrefix = driveMatch ? `${driveMatch[1].toLowerCase()}/` : slashed.startsWith('/') ? '/' : '';
  const body = driveMatch ? driveMatch[2] : slashed.startsWith('/') ? slashed.slice(1) : slashed;

  const segments: string[] = [];
  for (const segment of body.split('/')) {
    if (!segment || segment === '.') continue;
    if (segment === '..') {
      if (segments.length > 0 && segments[segments.length - 1] !== '..') segments.pop();
      else if (!rootPrefix) segments.push('..');
      continue;
    }
    segments.push(segment);
  }
  return `${rootPrefix}${segments.join('/')}`;
}

function targetKey(target: SurfacePreviewTarget, cwd?: string): string {
  if (target.kind === 'url') return `url:${canonicalWebUrl(target.value) ?? target.value}`;
  if (target.kind === 'file') return `file:${normalizePathForComparison(target.value, cwd)}`;
  return `surface:${target.value}`;
}

type ReferenceMap = ReadonlyMap<string, readonly SurfaceReferenceItem[]>;
type ParseMarkdown = (text: string, options: {math: true}) => MarkdownAstNode<never>;
type MarkdownTargets = Map<string, readonly SurfacePreviewTarget[]>;

const targetsByGallery = new WeakMap<ReferenceMap, {parseMarkdown: ParseMarkdown; targets: MarkdownTargets}>();

function collectMarkdownTargets(root: MarkdownAstNode<never>): SurfacePreviewTarget[] {
  const linked: SurfacePreviewTarget[] = [];
  function visit(node: MarkdownAstNode<never>) {
    if (node.type === 'link' || node.type === 'image') {
      const target = surfaceTarget(node.url);
      if (target) linked.push(target);
    }
    if ('children' in node) {
      for (const child of node.children) visit(child);
    }
  }
  visit(root);
  return linked;
}

function sameReferences(a: readonly SurfaceReferenceItem[], b: readonly SurfaceReferenceItem[]): boolean {
  return a.length === b.length && a.every(({label, target}, index) => {
    const other = b[index];
    return label === other.label && target.kind === other.target.kind && target.value === other.target.value;
  });
}

export function turnSurfaceReferences(
  messages: readonly {role: string; id: string; text: string; activity?: MessageActivity}[],
  options: {
    working: boolean;
    cwd?: string;
    previous?: ReferenceMap;
    parseMarkdown?: ParseMarkdown;
  },
): ReferenceMap {
  const {working, cwd, previous} = options;
  const parseMarkdown: ParseMarkdown = options.parseMarkdown ?? parseMarkdownAst;
  const cached = previous && targetsByGallery.get(previous);
  const priorTargets = cached?.parseMarkdown === parseMarkdown ? cached.targets : undefined;
  const targets: MarkdownTargets = new Map();
  const browserUris = new Map<string, string>();
  const result = new Map<string, readonly SurfaceReferenceItem[]>();
  let unchanged = previous !== undefined;
  let lastAssistantId: string | undefined;
  const assistantTexts: string[] = [];
  const candidates: SurfaceReferenceItem[] = [];

  function finishTurn() {
    if (lastAssistantId === undefined || !candidates.length) return;
    const seen = new Set<string>();
    for (const text of assistantTexts) {
      const linked = targets.get(text) ?? priorTargets?.get(text) ?? collectMarkdownTargets(parseMarkdown(text, {math: true}));
      targets.set(text, linked);
      for (const target of linked) seen.add(targetKey(target, cwd));
    }
    const items: SurfaceReferenceItem[] = [];
    for (const candidate of candidates) {
      const key = targetKey(candidate.target, cwd);
      if (seen.has(key)) continue;
      seen.add(key);
      items.push(candidate);
      if (items.length === MAX_TURN_REFERENCES) break;
    }
    if (!items.length) return;
    const prior = previous?.get(lastAssistantId);
    if (prior && sameReferences(prior, items)) {
      result.set(lastAssistantId, prior);
    } else {
      result.set(lastAssistantId, items);
      unchanged = false;
    }
  }

  let end = messages.length;
  if (working) {
    while (end > 0) {
      end--;
      if (messages[end].role === 'user') break;
    }
  }
  for (let index = 0; index < end; index++) {
    const message = messages[index];
    if (message.role === 'user') {
      finishTurn();
      lastAssistantId = undefined;
      assistantTexts.length = 0;
      candidates.length = 0;
    } else if (message.role === 'assistant') {
      lastAssistantId = message.id;
      if (message.text) assistantTexts.push(message.text);
    } else if (message.role === 'tool' && message.activity?.status === 'done') {
      const ref = extractToolReference(message.text, browserUris);
      if (ref) candidates.push(ref);
    }
  }
  finishTurn();
  const galleries = unchanged && previous && cached && result.size === previous.size ? previous : result;
  targetsByGallery.set(galleries, {parseMarkdown, targets});
  return galleries;
}
