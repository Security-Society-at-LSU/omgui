import {parseMarkdownAst, type MarkdownAstNode, type MarkdownAstRoot} from '@astryxdesign/core/Markdown/parser';
import {
  createMarkdownPlugin, isMarkdownExtensionNode, type MarkdownExtensionNode, type MarkdownExtensionRenderers,
  type MarkdownPluginEntry, type MarkdownTokenizerInput, type MarkdownTokenizeResult,
} from '@astryxdesign/core/Markdown/plugins';

const plugin = 'transcript-footnotes';
type Reference = MarkdownExtensionNode<typeof plugin, 'reference', {label: string; number?: number}, 'inline'>;
type Note = MarkdownExtensionNode<typeof plugin, 'note', {label: string; content: string; number?: number}, 'block'>;
export type FootnoteNode = Reference | Note;
type Root = MarkdownAstRoot<MarkdownExtensionNode>;

const reference = (data: Reference['data']): Reference => ({type: 'extension', plugin, name: 'reference', display: 'inline', data});
const note = (data: Note['data']): Note => ({type: 'extension', plugin, name: 'note', display: 'block', data});

const labelSpan = 1002;
const definitionSpan = 64 * 1024;
const labelPattern = /^\[\^([^\s[\]\\]{1,999})\]/u;
const continuationIndent = /^(?: {4}| {0,3}\t)/;
const noMatch = {status: 'no-match'} as const;

function readLabel({source, offset, end}: MarkdownTokenizerInput) {
  return labelPattern.exec(source.slice(offset, Math.min(end, offset + labelSpan)));
}

function labelKey(label: string): string {
  return label.normalize('NFC').toLowerCase().normalize('NFC');
}

function tokenizeReference(input: MarkdownTokenizerInput): MarkdownTokenizeResult<Reference> {
  const match = readLabel(input);
  if (!match) return noMatch;
  const {source, offset, lineStart} = input;
  const end = offset + match[0].length;
  if (source[end] === ':' && /^ *$/.test(source.slice(lineStart, offset))) return noMatch;
  return {status: 'match', end, node: reference({label: match[1]})};
}

function lineEnd(source: string, start: number): number {
  const newline = source.indexOf('\n', start);
  return newline === -1 ? source.length : newline;
}

function containsProtectedProbe(node: MarkdownAstNode, probe: string, inLink = false): boolean {
  if (node.type === 'inlineCode' || (inLink && node.type === 'text')) return node.value.includes(probe);
  if (node.type === 'image') return node.alt.includes(probe);
  return 'children' in node && node.children.some(child => containsProtectedProbe(child, probe, inLink || node.type === 'link'));
}

function insideProtectedInline({source, lineStart, end}: MarkdownTokenizerInput, contentStart: number): boolean {
  if (lineStart === 0) return false;
  const previousStart = source.lastIndexOf('\n', lineStart - 2) + 1;
  if (source.slice(previousStart, lineStart - 1).trim() === '') return false;
  const before = source.slice(Math.max(0, lineStart - definitionSpan), lineStart);
  const after = source.slice(contentStart, end);
  if (!(before.includes('`') && after.includes('`')) && !(before.includes('[') && after.includes(']'))) return false;
  let probe = '\uE000';
  if (before.includes(probe) || after.includes(probe)) {
    const characters = new Set(before + after);
    for (let code = 0xE001; characters.has(probe); code++) probe = String.fromCodePoint(code);
  }
  return containsProtectedProbe(parseMarkdownAst(before + source.slice(lineStart, contentStart) + probe + after), probe);
}

function tokenizeDefinition(input: MarkdownTokenizerInput): MarkdownTokenizeResult<Note> {
  const match = readLabel(input);
  if (!match) return noMatch;
  const {source, lineStart, offset, end} = input;
  const colon = offset + match[0].length;
  if (source[colon] !== ':' || !/^ {0,3}$/.test(source.slice(lineStart, offset))) return noMatch;

  const atSpanLimit = end - offset === definitionSpan;
  let last = lineEnd(source, colon + 1);
  if (last === end && atSpanLimit) return noMatch;
  const firstLine = source.slice(colon + 1, last).replace(/^[ \t]+/, '');
  const lines = firstLine.trim() ? [firstLine] : [];
  let contentLines = lines.length;
  for (let start = last + 1; start < end;) {
    const stop = lineEnd(source, start);
    const line = source.slice(start, stop);
    const indent = continuationIndent.exec(line);
    const blank = line.trim() === '';
    if (!blank && !indent) break;
    if (stop === end && atSpanLimit) return noMatch;
    lines.push(indent ? line.slice(indent[0].length) : line);
    if (!blank) {
      last = stop;
      contentLines = lines.length;
    }
    start = stop + 1;
  }
  if (contentLines === 0 || insideProtectedInline(input, colon + 1)) return noMatch;
  lines.length = contentLines;
  return {status: 'match', end: last, node: note({label: match[1], content: lines.join('\n')})};
}

function numberReferences(node: Root, definitions: Map<string, Note>, used: Map<Note, number>): Root;
function numberReferences(node: MarkdownAstNode, definitions: Map<string, Note>, used: Map<Note, number>): MarkdownAstNode;
function numberReferences(node: MarkdownAstNode, definitions: Map<string, Note>, used: Map<Note, number>): MarkdownAstNode {
  if (node.type === 'link') return node;
  if (isMarkdownExtensionNode<Reference>(node, plugin, 'reference')) {
    const definition = definitions.get(labelKey(node.data.label));
    if (!definition) return node;
    if (!used.has(definition)) used.set(definition, used.size + 1);
    return reference({label: node.data.label, number: used.get(definition)});
  }
  if (!('children' in node)) return node;
  let children: MarkdownAstNode[] | undefined;
  for (let index = 0; index < node.children.length; index++) {
    const child = node.children[index];
    const next = numberReferences(child, definitions, used);
    if (next !== child && !children) children = node.children.slice(0, index);
    children?.push(next);
  }
  return children ? {...node, children} as MarkdownAstNode : node;
}

function inheritedLinkDefinitions(document: Root, source: string): string {
  let previousEnd = 0;
  const definitions: string[] = [];
  const takeGap = (end: number) => {
    const gap = source.slice(previousEnd, end);
    if (/\S/.test(gap) && parseMarkdownAst(gap).children.length === 0) definitions.push(gap);
  };
  for (const block of document.children) {
    const {start, end} = block.position ?? {};
    if (start?.offset === undefined || end?.offset === undefined) return '';
    if (previousEnd < start.offset) takeGap(start.offset);
    previousEnd = end.offset;
  }
  takeGap(source.length);
  return definitions.length ? definitions.join('\n') + '\n\n' : '';
}

export function createTranscriptFootnotes(renderers: MarkdownExtensionRenderers<FootnoteNode>): MarkdownPluginEntry<FootnoteNode> {
  return createMarkdownPlugin<typeof plugin, FootnoteNode>({
    apiVersion: 1, name: plugin, parseKey: 'transcript-footnotes-v1', renderers,
    syntax: {
      inline: [{startsWith: ['[^'], maxSpan: labelSpan + 1, tokenize: tokenizeReference}],
      block: [{startsWith: ['[^'], maxSpan: definitionSpan, tokenize: tokenizeDefinition}],
    },
    transform(document, {source, display}) {
      if (display !== 'block') return document;
      const definitions = new Map<string, Note>();
      for (const node of document.children) {
        if (!isMarkdownExtensionNode<Note>(node, plugin, 'note')) continue;
        const {start, end} = node.position ?? {};
        if (start?.offset !== undefined && end?.offset !== undefined && node.source !== undefined) {
          let marker = start.offset;
          while (marker < start.offset + 3 && source[marker] === ' ') marker++;
          if (marker + node.source.length !== end.offset || !source.startsWith(node.source, marker)) continue;
        }
        const key = labelKey(node.data.label);
        if (!definitions.has(key)) definitions.set(key, node);
      }
      if (!definitions.size) return document;
      const used = new Map<Note, number>();
      const numbered = numberReferences(document, definitions, used);
      if (!used.size) return document;
      const children = numbered.children.filter(node => !isMarkdownExtensionNode<Note>(node, plugin, 'note') || !used.has(node));
      let inherited: string | undefined;
      for (const [definition, number] of used) {
        const {label, content} = definition.data;
        const prefix = content.includes('[') ? (inherited ??= inheritedLinkDefinitions(document, source)) : '';
        children.push(note({label, content: prefix + content, number}));
      }
      return {...numbered, children};
    },
  });
}
