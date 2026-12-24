import type {MessageActivity, ActivityPreview} from '../../../app/shared/api';

const lexicalToken = /\s*(?:[\p{L}\p{M}\p{N}_]+|[^\s])?\s*/uy;
const maxAnimatedLength = 1_024;
const maxRevealSteps = 9;

export function previewFollowPosition(lastTail: number | undefined, viewport: Pick<HTMLElement, 'scrollTop' | 'scrollHeight' | 'clientHeight'>) {
  const top = viewport.scrollTop;
  if (top === lastTail) return top;
  return viewport.scrollHeight - top - viewport.clientHeight <= 1 ? top : undefined;
}

export interface PreviewReveal {
  text: string;
  animate: boolean;
  end: number;
  steps?: readonly number[];
}

export function updatePreviewReveal(previous: PreviewReveal | undefined, text: string, animate: boolean): PreviewReveal {
  if (previous?.text === text && previous.animate === animate) return previous;
  const end = previous?.end ?? 0;
  const immediate = {text, animate, end: text.length};
  if (!animate || end >= text.length || text.length - end > maxAnimatedLength
      || previous && !text.startsWith(previous.text)) return immediate;

  lexicalToken.lastIndex = end;
  const steps: number[] = [];
  while (lexicalToken.lastIndex < text.length && lexicalToken.test(text)) steps.push(lexicalToken.lastIndex);
  if (steps.length <= 1) return immediate;

  if (steps.length > maxRevealSteps) {
    const remaining = steps.length - 1;
    for (let i = 1; i < maxRevealSteps; i++) steps[i] = steps[Math.ceil(i * remaining / (maxRevealSteps - 1))];
    steps.length = maxRevealSteps;
  }
  return {text, animate, end: steps[0], steps};
}

interface LineCounts {
  added?: number;
  removed?: number;
}

type PreviewMode = 'plain' | 'source' | 'patch' | 'diff';
type TextRange = {start: number; end: number};
export interface PreviewRow {
  line: string;
  start: number;
  tone?: 'added' | 'removed';
  sourceStart?: number;
  language?: string;
  changed?: TextRange;
}

export function fileLanguage(path: string | undefined) {
  const extension = path && /\.([\w+]+)$/.exec(path)?.[1].toLowerCase();
  switch (extension) {
    case 'cts': case 'mts': return 'ts';
    case 'cjs': case 'mjs': return 'js';
    case 'h': return 'c';
    case 'rs': return 'rust';
    default: return extension || undefined;
  }
}

function markReplacement(before: PreviewRow, after: PreviewRow) {
  if (before.sourceStart === undefined || after.sourceStart === undefined) return;
  const oldText = before.line.slice(before.sourceStart);
  const newText = after.line.slice(after.sourceStart);
  if (oldText === newText) return;
  const limit = Math.min(oldText.length, newText.length);
  let prefix = 0;
  while (prefix < limit && oldText[prefix] === newText[prefix]) prefix++;
  if (prefix > 0 && oldText.codePointAt(prefix - 1)! > 0xffff) prefix--;
  let suffix = 0;
  while (prefix + suffix < limit && oldText.at(-1 - suffix) === newText.at(-1 - suffix)) suffix++;
  if (suffix > 0 && oldText.codePointAt(oldText.length - suffix - 1)! > 0xffff) suffix--;
  if (prefix === 0 && suffix === 0) return;
  before.changed = {start: before.sourceStart + prefix, end: before.line.length - suffix};
  after.changed = {start: after.sourceStart + prefix, end: after.line.length - suffix};
}

const hunkHeader = /^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@/m;
const patchFile = /^\*\*\* (Add|Update|Delete) File: (\S.*)$|^\[(.+)#[\da-fA-F]{4}\]$/;
const rangeOperation = /^(?:CUT|PUT) (\d+)\.=(\d+)(?=[: ]|$)/;

export function scanPreview(text: string, mode: PreviewMode, language?: string, render = true):
  {rows: PreviewRow[]; counts?: LineCounts; language?: string} {
  const lines = text.split('\n');
  let start = 0;
  const rows: PreviewRow[] = render ? lines.map(line => {
    const row = mode === 'source' ? {line, start, sourceStart: 0, language} : {line, start};
    start += line.length + 1;
    return row;
  }) : [];
  if (mode === 'plain' || mode === 'source') return {rows};

  const request = mode === 'patch';
  const unified = hunkHeader.test(text);
  let context = unified;
  const languages = new Set<string | undefined>();
  function selectFile(path: string) {
    if (!render) return;
    language = fileLanguage(path);
    languages.add(language);
  }
  let oldRemaining = 0;
  let newRemaining = 0;
  let patch: 'anchor' | 'patch' | undefined;
  let bare = !request && !unified;
  let marker = false;
  let added = 0;
  let removed = 0;
  let unknownAdded = false;
  let unknownRemoved = false;

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    const row: PreviewRow | undefined = rows[i];
    const line = raw.endsWith('\r') ? raw.slice(0, -1) : raw;
    if (request && line === '*** End Patch') break;
    const file = request && patchFile.exec(line);
    const header = unified && !patch && hunkHeader.exec(line);
    if (header) {
      oldRemaining = Number(header[1] ?? 1);
      newRemaining = Number(header[2] ?? 1);
      continue;
    }
    if (file) {
      patch = file[3] ? 'anchor' : 'patch';
      selectFile(file[3] ?? file[2]);
      if (file[1] === 'Delete') {
        unknownRemoved = true;
        if (row) row.tone = 'removed';
      }
      continue;
    }
    if (!patch && !oldRemaining && !newRemaining && line.startsWith('--- ') && lines[i + 1]?.startsWith('+++ ')) {
      bare = false;
      const next = lines[++i];
      context = true;
      const path = next.startsWith('+++ /dev/null') ? line : next;
      selectFile(path.slice(4).split(/[\t\r]/, 1)[0]);
      continue;
    }
    context ||= /^(?:diff --git |@@(?: |$))/.test(line);
    const tone = line[0] === '+' ? 'added' : line[0] === '-' ? 'removed' : undefined;
    const numbered = !request && !context && /^[ +\-] *\d+ /.exec(line);
    if (unified && !patch) {
      if (tone === 'removed' && oldRemaining) oldRemaining--;
      else if (tone === 'added' && newRemaining) newRemaining--;
      else if (line[0] === ' ' && oldRemaining && newRemaining) {
        oldRemaining--;
        newRemaining--;
      } else continue;
    } else if (bare) {
      marker ||= !!numbered || /^[+-]\S/.test(line);
      bare = !!tone || line[0] === ' ' || !line || line === '\\ No newline at end of file';
    }
    if (patch || unified || bare) {
      if (tone === 'added') added++;
      if (tone === 'removed' && patch !== 'anchor') removed++;
    }
    if (patch === 'anchor' && !tone) {
      const range = rangeOperation.exec(line);
      if (range) removed += Math.max(0, Number(range[2]) - Number(range[1]) + 1);
      else if (/^(?:CUT|PUT) \d+\*(?=[: ]|$)|^REM$/.test(line)) unknownRemoved = true;
      if (/^PUT \S+ @/.test(line)) unknownAdded = true;
    }
    if (row && (tone || numbered || context && line[0] === ' ')) {
      row.tone = tone;
      row.sourceStart = numbered ? numbered[0].length : 1;
      row.language = language;
      if (!request && tone === 'added' && rows[i - 1]?.tone === 'removed' && rows[i - 2]?.tone !== 'removed')
        markReplacement(rows[i - 1], row);
    } else if (row && request && (/^CUT \d/.test(line) || line.trimEnd() === 'REM')) row.tone = 'removed';
  }
  const counts = patch || unified || bare && (marker || added > 0 && removed > 0)
    ? {added: unknownAdded ? undefined : added, removed: unknownRemoved ? undefined : removed} : undefined;
  return {rows, counts, language: languages.size === 1 ? language : undefined};
}

export function filePreviewLineCounts({kind, input, output}: ActivityPreview, status: MessageActivity['status']):
  (LineCounts & {source: 'write' | 'request' | 'diff'}) | undefined {
  if (kind === 'command') return;
  if (kind === 'write') {
    if (!input) return;
    let added = input.endsWith('\n') ? 0 : 1;
    for (let i = input.indexOf('\n'); i !== -1; i = input.indexOf('\n', i + 1)) added++;
    return {added, source: 'write'};
  }
  if (status === 'error' || status === 'cancelled') return;
  for (const source of status === 'done' ? ['diff', 'request'] as const : ['request', 'diff'] as const) {
    const request = source === 'request';
    const text = request ? input : output;
    if (!text) continue;
    const {counts} = scanPreview(text, request ? 'patch' : 'diff', undefined, false);
    if (counts && (!request || counts.added || counts.removed)) return {...counts, source};
  }
}
