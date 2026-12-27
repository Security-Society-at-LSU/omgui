import type {ToolPreviewProps} from './api';
// Copyright (c) Meta Platforms, Inc. and affiliates.

import {Fragment, memo, type ReactNode, useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {HStack, Icon, Text, VStack, tokenize} from '@astryxdesign/core';
import {FileText} from 'lucide-react';
import {useReducedMotion} from '../../../ui/motion';
import {paintAnsiRange} from '../../../ui/ansiText';
import {parseAnsiOutput, type AnsiOutput} from '../../../ui/ansi';
import {fileLanguage, filePreviewLineCounts, previewFollowPosition, type PreviewRow, scanPreview, type PreviewReveal, updatePreviewReveal} from './toolPreviewModel';

const revealIntervalMs = 42;

function usePreviewText(text: string, animate: boolean, animateInitially: boolean) {
  const [reveal, setReveal] = useState<PreviewReveal>(() => animateInitially
    ? updatePreviewReveal(undefined, text, animate) : {text, animate, end: text.length});
  const next = updatePreviewReveal(reveal, text, animate);
  if (next !== reveal) setReveal(next);

  const {steps, end} = next;
  const playback = useRef<{steps: NonNullable<PreviewReveal['steps']>; started: number}>(null);
  useEffect(() => {
    if (!steps) {
      playback.current = null;
      return;
    }
    const running = playback.current?.steps === steps ? playback.current : {steps, started: performance.now()};
    playback.current = running;
    const {started} = running;
    const last = steps.length - 1;
    const tick = () => {
      const elapsed = performance.now() - started;
      const index = Math.min(last, Math.floor(elapsed / revealIntervalMs));
      if (index > 0) setReveal(current => current.steps === steps
        ? {...current, end: steps[index], steps: index === last ? undefined : steps} : current);
      if (index < last) timer = window.setTimeout(tick, Math.max(1, (index + 1) * revealIntervalMs - elapsed));
    };
    let timer: number | undefined;
    tick();
    return () => window.clearTimeout(timer);
  }, [steps]);

  return end;
}

const PreviewLine = memo(function PreviewLine({
  line, start, tone, sourceStart, language, changedStart = 0, changedEnd = 0, length, terminal, past,
}: Omit<PreviewRow, 'changed'> & {
  changedStart?: number; changedEnd?: number; length: number; terminal?: AnsiOutput; past: boolean;
}) {
  const tokens = useMemo(() => language && sourceStart !== undefined
    ? tokenize(line.slice(sourceStart), language)[0] : undefined, [line, sourceStart, language]);
  function render(content: ReactNode) {
    return <>{start > 0 && '\n'}<code className={past ? 'tool-past-lines' : undefined} data-diff={tone}>{content}</code></>;
  }
  if (terminal) return render(paintAnsiRange(terminal, start, start + length));
  if (!tokens?.length && changedStart === changedEnd) return render(line.slice(0, length));

  const parts: ReactNode[] = [];
  function append(start: number, end: number, className?: string, diffFragment?: boolean) {
    if (start >= end) return;
    const value = line.slice(start, end);
    parts.push(className || diffFragment
      ? <span key={start} className={className} data-diff-fragment={diffFragment || undefined}>{value}</span> : value);
  }
  function paint(start: number, end: number, type?: string) {
    end = Math.min(end, length);
    const className = type && `astryx-token-${type}`;
    if (changedStart < changedEnd && start < changedEnd && end > changedStart) {
      append(start, Math.min(end, changedStart), className);
      append(Math.max(start, changedStart), Math.min(end, changedEnd), className, true);
      append(Math.max(start, changedEnd), end, className);
    } else append(start, end, className);
  }
  let offset = 0;
  if (sourceStart !== undefined && tokens) {
    for (const token of tokens) {
      const start = sourceStart + token.start;
      if (start >= length) break;
      paint(offset, start);
      offset = sourceStart + token.end;
      paint(start, offset, token.type);
    }
  }
  paint(offset, length);
  return render(parts);
});

function lineElement(row: PreviewRow, length: number, latest: number, terminal?: AnsiOutput) {
  return <PreviewLine key={row.start} start={row.start} line={row.line} tone={row.tone}
    sourceStart={row.sourceStart} language={row.language} changedStart={row.changed?.start} changedEnd={row.changed?.end}
    length={length} terminal={terminal} past={row.start < latest} />;
}

function latestLineStart(text: string, end: number) {
  while (end && /\s/.test(text[end - 1])) end--;
  return end ? text.lastIndexOf('\n', end - 1) + 1 : -1;
}

const PreviewText = memo(function PreviewText({rows, text, end, label, part, terminal, latest}: {
  text: string; end: number; label: string; part: 'input' | 'output'; rows: PreviewRow[];
  terminal?: AnsiOutput; latest: number;
}) {
  const lastBreak = end > 0 ? text.lastIndexOf('\n', end - 1) : -1;
  const completed = useMemo(() => {
    const lines = [];
    for (const row of rows) {
      if (row.start > lastBreak) break;
      lines.push(lineElement(row, row.line.length, latest, terminal));
    }
    return lines;
  }, [rows, lastBreak, terminal, latest]);

  if (!end) return null;
  const tail = rows[completed.length];
  return <pre className={`transcript-activity-preview-${part}`} aria-label={label}>
    {completed.concat(lineElement(tail, end - tail.start, latest, terminal))}
  </pre>;
});

function StructuredPreview({input, visibleOutput, live, animateInitially, label, request, result, terminal}: {
  input: string; visibleOutput: string; live: boolean; animateInitially: boolean; label: string;
  request: PreviewRow[]; result: PreviewRow[]; terminal?: AnsiOutput;
}) {
  const reduceMotion = useReducedMotion(live);
  const animate = live && !reduceMotion;
  const inputEnd = usePreviewText(input, animate, animateInitially);
  const outputEnd = usePreviewText(visibleOutput, animate, animateInitially);
  const latestOutput = latestLineStart(visibleOutput, outputEnd);
  return <>
    <PreviewText text={input} end={inputEnd} label={label} part="input" rows={request}
      latest={latestOutput < 0 ? latestLineStart(input, inputEnd) : input.length} />
    <PreviewText text={visibleOutput} end={outputEnd} label="Tool output" part="output" rows={result}
      latest={latestOutput} terminal={terminal?.spans ? terminal : undefined} />
  </>;
}

const PlainOutput = memo(function PlainOutput({output}: {output: string}) {
  const terminal = parseAnsiOutput(output);
  const latest = Math.max(0, latestLineStart(terminal.text, terminal.text.length));
  return <pre className="transcript-activity-preview-output tool-wrapped-output">
    {latest > 0 && <Text type="inherit" className="tool-past-lines">{paintAnsiRange(terminal, 0, latest)}</Text>}
    {paintAnsiRange(terminal, latest)}
  </pre>;
});

function ToolViewport({label, live, children}: {label: string; live: boolean; children: ReactNode}) {
  const viewport = useRef<HTMLDivElement>(null);
  const contents = useRef<HTMLDivElement>(null);
  const lastTail = useRef(live ? 0 : undefined);
  useLayoutEffect(() => {
    const element = viewport.current!;
    const resize = new ResizeObserver(() => {
      if (lastTail.current === undefined) return;
      element.scrollTop = Number.MAX_SAFE_INTEGER;
      lastTail.current = element.scrollTop;
    });
    resize.observe(contents.current!);
    resize.observe(element);
    return () => resize.disconnect();
  }, []);

  return <VStack ref={viewport} gap={0} className="transcript-activity-preview" role="region"
    aria-label={label} tabIndex={0} onScroll={event => {
      lastTail.current = previewFollowPosition(lastTail.current, event.currentTarget);
    }}>
    <VStack ref={contents} gap={0} className="transcript-activity-preview-content">
      {children}
    </VStack>
  </VStack>;
}

const previewLabels = {command: 'Command', edit: 'Changes', write: 'File content', text: 'Tool output'};

const countTitles = {
  write: 'Lines in the write content',
  request: 'Line changes requested by the edit',
  diff: 'Line changes shown in the tool output',
};

export const ToolPreview = memo(function ToolPreview(props: ToolPreviewProps) {
  const {kind, output, live, animateInitially, status = null} = props;
  const label = previewLabels[kind];
  const input = kind === 'text' ? undefined : props.input;
  const path = kind === 'text' ? undefined : props.path;
  const terminal = useMemo(() => kind === 'command' ? parseAnsiOutput(output) : undefined, [kind, output]);
  const visibleOutput = terminal?.text ?? output;
  const language = path ? fileLanguage(path) : undefined;
  const request = useMemo(() => {
    if (input === undefined) return;
    const patch = kind === 'edit' && (!path || /^(?:\*{1,3}(?: |$)|\[[^\n]*#|diff --git |@@|[+-])/m.test(input));
    return scanPreview(input, kind === 'command' ? 'plain' : patch ? 'patch' : 'source', language);
  }, [kind, path, input, language]);
  const outputLanguage = language ?? request?.language;
  const result = useMemo(() => kind === 'text' ? undefined
    : scanPreview(visibleOutput, kind === 'edit' ? 'diff' : 'plain', outputLanguage), [visibleOutput, kind, outputLanguage]);

  const counts = path && (kind === 'edit' || kind === 'write') && request && result
    ? filePreviewLineCounts(kind, status, request, result) : undefined;
  return <>
    {path && kind !== 'command' && <HStack as="header" className="transcript-file-header" vAlign="center" gap={1} paddingInline={2}>
      <Icon icon={FileText} size="xsm" />
      <strong>{kind === 'edit' ? 'Edit:' : 'Write:'}</strong>
      <samp title={path}><bdi>{path}</bdi></samp>
      {counts && (counts.added || counts.removed) ? <span className="transcript-file-counts" title={countTitles[counts.source]}>
        {counts.added ? <span data-count="added">+{counts.added}</span> : null}
        {counts.added && counts.removed ? ' ' : null}
        {counts.removed ? <span data-count="removed">-{counts.removed}</span> : null}
      </span> : null}
    </HStack>}
    <ToolViewport label={label} live={live}>
      {input !== undefined && request && result
        ? <StructuredPreview input={input} visibleOutput={visibleOutput} live={live} animateInitially={animateInitially}
          label={label} request={request.rows} result={result.rows} terminal={terminal} />
        : <PlainOutput output={output} />}
    </ToolViewport>
  </>;
});
