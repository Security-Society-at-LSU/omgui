// Copyright (c) Meta Platforms, Inc. and affiliates.

import {client} from './client';
import {useSlots} from './slots';

import {createContext, isValidElement, memo, type ReactNode, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {
  Button, Collapsible, HStack, Icon, Link, Markdown, Text, VStack, createIncrementalState,
  parseMarkdownIncremental, type MarkdownComponents,
} from '@astryxdesign/core';
import {createMarkdownPlugin, type MarkdownExtensionNode} from '@astryxdesign/core/Markdown/plugins';
import {FileText, SquareTerminal} from 'lucide-react';
import {noticeLabel, type TranscriptActivity} from '../shared/api';
import {isRasterLink, imagePreviewPath, type LocalImageStatus, referenceName} from '../../images/shared/api';
import {parseTranscriptFileLink} from '../../files/shared/api';
import {groupPreviews, isSettledPreview, mayGroupPreviews, type PreviewItem} from './previewGalleryModel';
import {imageSurfaceTarget, surfaceTarget} from '../../surfaces/shared/api';
import {createTranscriptFootnotes} from './transcriptFootnoteModel';
import {webLinksPlugin} from './webLinkModel';

const SessionContext = createContext<string | undefined>(undefined);
const FootnoteScopeContext = createContext('');
const unavailable = {
  missing: 'File not found in this session folder.',
  unsupported: 'Only still PNG, JPEG, and WebP images within the size limit can be previewed.',
  disallowed: 'Only safe images in this local session folder can be opened.',
};

const pendingProbes = new Map<string, Promise<LocalImageStatus>>();
function probeImage(session: string, target: string, path: string): Promise<LocalImageStatus> {
  const key = `${session}\0${path}`;
  const pending = pendingProbes.get(key);
  if (pending) return pending;
  const request = client().probeSessionImage(session, target).finally(() => { pendingProbes.delete(key); });
  pendingProbes.set(key, request);
  return request;
}

function ImageReference({session, target, description}: {session: string; target: string; description: string}) {
  const {SurfaceReference, ImageInspector} = useSlots();
  const name = referenceName(target) || description || 'Unnamed image';
  const label = description && description !== name ? `${name} — ${description}` : name;
  const path = imagePreviewPath(target);
  const blocked = path === 'unsupported' || path === 'disallowed';
  const [status, setStatus] = useState<LocalImageStatus | 'checking' | 'retrying'>(blocked ? path : 'checking');
  const checking = status === 'checking' || status === 'retrying';
  const retry = useRef<HTMLButtonElement>(null);
  const control = useRef<HTMLSpanElement>(null);
  const moveFocus = useRef(false);

  useEffect(() => {
    if (!checking) return;
    let cancelled = false;
    function finish(status: LocalImageStatus) {
      if (cancelled) return;
      if (status === 'ready') moveFocus.current = retry.current === document.activeElement;
      setStatus(status);
    }
    void probeImage(session, target, path).then(finish, () => finish('disallowed'));
    return () => { cancelled = true; };
  }, [checking, path, session, target]);

  useLayoutEffect(() => {
    if (!moveFocus.current) return;
    moveFocus.current = false;
    control.current?.querySelector('button')?.focus();
  }, [status]);

  if (status === 'ready') {
    return <Text type="inherit" ref={control}>
      <SurfaceReference session={session} target={{kind: 'file', value: path}} description={description}
        fallback={<ImageInspector label={`Open ${label}`} alt={description || name}
          load={() => client().readSessionImage(session, target)} />} />
    </Text>;
  }
  return <>
    <Text type="inherit" role="status">{checking
      ? `Checking image: ${label}…`
      : `Image unavailable: ${label}. ${unavailable[status]}`}
    </Text>
    {!blocked && status !== 'checking' && <> <Button ref={retry} size="sm" variant="ghost" label={`Retry ${name}`}
      aria-disabled={checking || undefined} onClick={() => { if (!checking) setStatus('retrying'); }} /></>}
  </>;
}

function textLabel(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(textLabel).join('');
  return isValidElement<{alt?: string; children?: ReactNode}>(node)
    ? node.props.alt ?? textLabel(node.props.children) : '';
}

function containsImage(node: ReactNode): boolean {
  if (Array.isArray(node)) return node.some(containsImage);
  return isValidElement<{children?: ReactNode}>(node)
    && (node.type === TranscriptImage || containsImage(node.props.children));
}

const maxMathLength = 4_096;
let cachedTemml: typeof import('temml').default | undefined;

function TranscriptMath({value, display}: {value: string; display: 'inline' | 'block'}) {
  const ref = useRef<HTMLElement>(null);
  const [Temml, setTemml] = useState(cachedTemml);
  const withinLimit = value.length <= maxMathLength;

  useEffect(() => {
    if (!withinLimit || Temml) return;
    void import('temml').then(module => {
      cachedTemml = module.default;
      setTemml(cachedTemml);
    }, () => {});
  }, [Temml, withinLimit]);

  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const delimiter = display === 'block' ? '$$' : '$';
    const source = `${delimiter}${value}${delimiter}`;
    let rendered = false;
    if (withinLimit && Temml) {
      try {
        Temml.render(value, node, {
          displayMode: display === 'block',
          trust: false,
          throwOnError: true,
          maxExpand: 500,
          maxSize: [20, 200],
        });
        const math = node.firstElementChild;
        rendered = math?.namespaceURI === 'http://www.w3.org/1998/Math/MathML'
          && math.localName === 'math' && !math.querySelector('a');
      } catch (error) {
        if (!(error instanceof Temml.ParseError || error instanceof RangeError)) throw error;
      }
    }

    if (rendered) {
      node.dataset.transcriptMath = source;
      node.style.userSelect = 'all';
      node.style.whiteSpace = '';
    } else {
      delete node.dataset.transcriptMath;
      node.style.userSelect = '';
      node.style.whiteSpace = 'pre-wrap';
      node.textContent = source;
    }
  }, [Temml, display, value, withinLimit]);

  return <Text type="inherit" display={display} ref={ref}>{null}</Text>;
}

function TranscriptLink({href, children}: {href: string; children: ReactNode}) {
  const {SurfaceReference, ProjectFileLink, WebLink} = useSlots();
  const session = useContext(SessionContext);
  const nestedImage = containsImage(children);
  const target = nestedImage ? undefined : surfaceTarget(href);
  const web = target?.kind === 'url' ? <WebLink href={target.value}>{children}</WebLink> : undefined;
  if (!session) return web ?? children;

  const key = `${session}\0${href}`;
  if (!target && isRasterLink(href)) {
    return <ImageReference key={key} session={session} target={href} description={textLabel(children).trim()} />;
  }
  const path = !nestedImage && (!target || target.kind === 'file') && parseTranscriptFileLink(href);
  const fallback = path ? <ProjectFileLink key={key} session={session} path={path}>{children}</ProjectFileLink> : web ?? children;
  return target ? <SurfaceReference key={web ? session : key} session={session} target={target}
    description={textLabel(children).trim()} fallback={fallback} /> : fallback;
}

function TranscriptImage({src, alt}: {src: string; alt: string}) {
  const {SurfaceReference} = useSlots();
  const session = useContext(SessionContext);
  if (!session) return <Text type="inherit">{alt ? `[Image: ${alt}]` : '[Image]'}</Text>;
  const key = `${session}\0${src}`;
  const target = imageSurfaceTarget(src);
  const fallback = <ImageReference key={key} session={session} target={src} description={alt} />;
  return target ? <SurfaceReference key={key} session={session} target={target} description={alt} fallback={fallback} /> : fallback;
}

const markdownComponents: MarkdownComponents = {math: TranscriptMath, link: TranscriptLink, image: TranscriptImage};

type Gallery = MarkdownExtensionNode<'previews', 'gallery', PreviewItem[], 'block'>;

const galleries = [createMarkdownPlugin<'previews', Gallery>({
  name: 'previews', apiVersion: 1,
  transform(document) {
    const children = groupPreviews(document.children,
      (data): Gallery => ({type: 'extension', plugin: 'previews', name: 'gallery', display: 'block', data}));
    return children ? {...document, children} : document;
  },
  renderers: {gallery: {
    render: ({node}) => <Text type="inherit" className="surface-preview-gallery">
      {node.data.map(({url, label, image}, index) => <Text type="inherit" className="surface-preview-item" key={`${index}:${url}`}>
        {image ? <TranscriptImage src={url} alt={label} /> : <TranscriptLink href={url}>{label}</TranscriptLink>}
      </Text>)}
    </Text>,
    toText: node => node.data.map(item => item.label).join('\n'),
  }},
})];

const plainStyle = {whiteSpace: 'pre-wrap', overflowWrap: 'anywhere'} as const;
const footnoteReferenceStyle = {verticalAlign: 'super'} as const;
const footnoteStyle = {borderInlineStart: 'thin solid var(--color-border)', scrollMarginBlockStart: 'var(--spacing-2)'};

function useFootnoteTargetId(number: number) {
  return `${useContext(FootnoteScopeContext)}-footnote-${number}`;
}

function FootnoteReference({number}: {number: number}) {
  const id = useFootnoteTargetId(number);
  return <Link label={`Footnote ${number}`} aria-controls={id} type="inherit" size="xsm" hasUnderline
    style={footnoteReferenceStyle} onClick={event => {
      const note = event.currentTarget.ownerDocument.getElementById(id);
      if (!note) return;
      note.focus({preventScroll: true});
      note.scrollIntoView({block: 'start', inline: 'nearest'});
    }}>{number}</Link>;
}

function FootnoteNote({number, content}: {number: number; content: string}) {
  const id = useFootnoteTargetId(number);
  return <HStack as="aside" role="doc-footnote" id={id} aria-label={`Footnote ${number}`} tabIndex={-1}
    gap={2} align="start" paddingInlineStart={2} style={footnoteStyle}>
    <Text color="secondary" weight="semibold" aria-hidden="true">{number}.</Text>
    <MarkdownSection text={content} mode="footnote" />
  </HStack>;
}

const footnotePlugins = [createTranscriptFootnotes({
  reference: {
    render: ({node: {source, data: {label, number}}}) => number === undefined
      ? source ?? `[^${label}]` : <FootnoteReference number={number} />,
    toText: ({source, data: {label}}) => source ?? `[^${label}]`,
  },
  note: {
    render: ({node: {source, data: {number, content}}}) => number === undefined
      ? <Text as="p" display="block" style={plainStyle}>{source ?? content}</Text>
      : <FootnoteNote number={number} content={content} />,
    toText: ({source, data: {content}}) => source ?? content,
  },
})] as const;
const galleryNotes = [...galleries, ...footnotePlugins];
const webLinkPlugins = [webLinksPlugin] as const;
const galleryWeb = [...galleries, webLinksPlugin] as const;
const galleryNoteWeb = [...galleryNotes, webLinksPlugin] as const;
const footnoteWeb = [...footnotePlugins, webLinksPlugin] as const;
const MarkdownSection = memo(function MarkdownSection({text, mode}: {text: string; mode?: 'message' | 'footnote'}) {
  const {codeFences} = useSlots();
  const session = useContext(SessionContext);
  const scope = useId();
  const notes = mode === 'message' && text.includes('[^');
  const previews = !!session && mode !== 'footnote' && mayGroupPreviews(text);
  const web = text.includes('://');
  const extensions = codeFences?.pattern.test(text) ? codeFences.plugins : undefined;
  const builtins = previews
    ? (notes ? (web ? galleryNoteWeb : galleryNotes) : (web ? galleryWeb : galleries))
    : (notes ? (web ? footnoteWeb : footnotePlugins) : (web ? webLinkPlugins : undefined));
  const plugins = useMemo(() => extensions && builtins ? [...builtins, ...extensions] : extensions ?? builtins, [extensions, builtins]);
  const content = <Markdown headingLevelStart={4} components={markdownComponents} plugins={plugins}
    density={mode === 'footnote' ? 'compact' : undefined} data-transcript-message={mode === 'message' ? '' : undefined}>
    {text}
  </Markdown>;
  return mode === 'message' ? <FootnoteScopeContext value={scope}>{content}</FootnoteScopeContext> : content;
});

const minSectionLength = 1024;

function StreamingMarkdown({text}: {text: string}) {
  const completeEnd = text.length > minSectionLength ? text.lastIndexOf('\n') + 1 : 0;
  const canSplit = completeEnd > minSectionLength;
  const parser = useMemo(() => canSplit ? createIncrementalState<true>() : undefined, [canSplit]);
  const completeLines = canSplit ? text.slice(0, completeEnd) : '';
  const sections = useMemo(() => {
    if (!parser) return {parts: [], start: 0};
    parseMarkdownIncremental(completeLines, parser, {math: true, sourceRanges: true});
    const settled = parser.settledBlocks;
    const parts: ReactNode[] = [];
    let start = 0;
    for (let i = 1; i < settled.length; i++) {
      const end = settled[i].range?.start;
      if (end === undefined || end - start < minSectionLength) continue;
      if (isSettledPreview(settled[i - 1]) && isSettledPreview(settled[i])) continue;
      parts.push(<MarkdownSection key={start} text={completeLines.slice(start, end)} />);
      start = end;
    }
    return {parts, start};
  }, [completeLines, parser]);
  const tail = <MarkdownSection key={sections.start} text={text.slice(sections.start)} />;
  return <VStack gap={3} data-transcript-message="">{sections.parts.concat(tail)}</VStack>;
}

const outputStyle = {...plainStyle, maxHeight: '18rem', overflow: 'auto'} as const;
const maxPreviewLength = 1_200;
const maxPreviewLines = 12;

function previewEnd(text: string) {
  const limit = Math.min(text.length, maxPreviewLength);
  let lines = 1;
  for (let i = 0; i < limit; i++) {
    if (text[i] === '\n' && ++lines > maxPreviewLines) return i;
  }
  if (limit === text.length) return limit;
  const last = text.charCodeAt(limit - 1);
  return last >= 0xd800 && last <= 0xdbff ? limit - 1 : limit;
}

function Reasoning({text, full}: {text: string; full: boolean}) {
  const id = useId();
  const [manual, setManual] = useState<boolean>();
  const expanded = manual ?? full;
  const end = previewEnd(text);
  const hasMore = end < text.length;
  const cropped = hasMore && !expanded;

  return (
    <VStack gap={2} style={{minWidth: 0}}>
      <Text id={id} as="p" display="block" type="supporting" data-transcript-message=""
        tabIndex={expanded && hasMore ? 0 : undefined} style={expanded && full ? plainStyle : outputStyle}>
        {cropped ? text.slice(0, end) : text}
        {cropped && '\n…'}
      </Text>
      {hasMore && (
        <Button size="sm" variant="ghost" label={`${expanded ? 'Show less' : 'Show full'} reasoning`}
          aria-expanded={expanded} aria-controls={id} onClick={() => setManual(!expanded)} />
      )}
    </VStack>
  );
}

const activityIcons = {
  file: FileText, search: 'search', command: SquareTerminal, agent: 'info', tool: 'wrench', thought: 'moreHorizontal',
} as const;

const countTitles = {
  write: 'Lines in the write content',
  request: 'Line changes requested by the edit',
  diff: 'Line changes shown in the tool output',
};

function formatDuration(ms: number) {
  if (ms < 1000) return `${ms}ms`;
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${seconds % 60}s`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

function useActivityDuration({status, durationMs, preview}: TranscriptActivity, active: boolean, commandFooter: boolean) {
  const startedAt = active && durationMs === null ? preview?.startedAt : undefined;
  const [clock, setClock] = useState<{startedAt: number; ms: number}>();
  useEffect(() => {
    if (startedAt === undefined) return;
    const start = startedAt;
    let timer: number;
    function tick() {
      const age = Math.max(0, Date.now() - start);
      const interval = commandFooter && age < 60_000 ? 100 : 1000;
      setClock({startedAt: start, ms: age - age % interval});
      timer = window.setTimeout(tick, interval - age % interval);
    }
    tick();
    return () => window.clearTimeout(timer);
  }, [startedAt, commandFooter]);

  if (status === 'awaiting-approval' || status === 'denied') return null;
  const elapsed = durationMs ?? (clock && clock.startedAt === startedAt ? clock.ms : null);
  if (elapsed === null) return null;
  return commandFooter && elapsed < 60_000 ? `${(Math.floor(elapsed / 100) / 10).toFixed(1)}s` : formatDuration(elapsed);
}

function ActivityRow({activity, text, sessionId, autoExpandPreview, fullActivity, working}: {
  activity: TranscriptActivity; text: string; sessionId?: string; autoExpandPreview: boolean; fullActivity: boolean; working: boolean;
}) {
  const {ToolPreview, FullOutputAction, filePreviewLineCounts} = useSlots();
  const {kind, label, status, preview} = activity;
  const id = useId();
  const [manualExpansion, setManualExpansion] = useState<boolean>();
  const expanded = manualExpansion ?? autoExpandPreview;
  const active = working && kind !== 'thought' && (status === 'running' || status === 'streaming');
  const live = active || (working && status === 'pending');
  const statusText = status === 'awaiting-approval' ? 'Awaiting approval'
    : status === 'denied' ? 'Denied — not run'
    : status === 'error' ? 'failed'
    : status === 'streaming' && kind === 'thought' ? null
    : status === 'done' && kind !== 'command' && kind !== 'agent' ? null : status;
  const commandFooter = expanded && preview?.kind === 'command';
  const duration = useActivityDuration(activity, active, commandFooter);
  const headerDuration = !commandFooter && duration;
  const filePreview = expanded && preview?.path && preview.kind !== 'command' ? preview : undefined;
  const counts = filePreview && filePreviewLineCounts(filePreview, status);

  return <VStack gap={1} className="transcript-activity" data-kind={kind} data-status={status ?? undefined}
    data-preview-kind={preview?.kind}>
    <Button size="sm" variant="ghost" className="transcript-activity-trigger"
      label={[label, statusText, headerDuration].filter(Boolean).join(', ')}
      aria-expanded={expanded} aria-controls={id} onClick={() => setManualExpansion(!expanded)}
      icon={<Icon icon={activityIcons[kind]} color={status === 'error' ? 'error' : 'secondary'} size="sm" />}
      endContent={<HStack as="span" gap={2} vAlign="center">
        {statusText && <Text type="supporting" className="transcript-activity-status"
          data-active={active || undefined}>{statusText}</Text>}
        {headerDuration && <Text type="supporting" className="transcript-activity-duration"
          hasTabularNumbers>{headerDuration}</Text>}
        <Icon icon={expanded ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />
      </HStack>}>
      <Text type="supporting">{label}</Text>
    </Button>
    <section id={id} hidden={!expanded} className="transcript-activity-detail" aria-label={`${label} details`}
      data-transcript-message={expanded && kind !== 'thought' ? '' : undefined}>
      {filePreview && <HStack as="header" className="transcript-file-header" vAlign="center" gap={1} paddingInline={2}>
        <Icon icon={FileText} size="xsm" />
        <strong>{filePreview.kind === 'edit' ? 'Edit:' : 'Write:'}</strong>
        <samp title={filePreview.path}><bdi>{filePreview.path}</bdi></samp>
        {counts && (counts.added || counts.removed) ? <span className="transcript-file-counts" title={countTitles[counts.source]}>
          {counts.added ? <span data-count="added">+{counts.added}</span> : null}
          {counts.added && counts.removed ? ' ' : null}
          {counts.removed ? <span data-count="removed">-{counts.removed}</span> : null}
        </span> : null}
      </HStack>}
      {expanded && (kind === 'thought' ? <Reasoning text={text} full={fullActivity} />
        : preview ? <ToolPreview {...preview} live={live} animateInitially={manualExpansion === undefined} />
        : <ToolPreview kind="text" output={text} live={live} animateInitially={false} />)}
      {expanded && activity.fullOutput && <FullOutputAction sessionId={sessionId} output={activity.fullOutput} />}
      {commandFooter && duration && <HStack as="footer" className="transcript-command-clock" aria-label="Command execution time"
        vAlign="center" gap={1} paddingInline={1}>
        execute <Icon icon="clock" size="xsm" /><time className="transcript-activity-duration">{duration}</time>
      </HStack>}
    </section>
  </VStack>;
}

function NoticeAccessory({role, text, sessionId}: {role: string; text: string; sessionId: string}) {
  const {ExtensionSlot} = useSlots();
  return <ExtensionSlot slot="transcript.notice" sessionId={sessionId} notice={{role, text}} />;
}

export const MessageContent = memo(function MessageContent({role, text, sessionId, activity, autoExpandPreview = false, fullActivity = false, working = false, streaming}: {
  role: string; text: string; sessionId?: string; activity?: TranscriptActivity; autoExpandPreview?: boolean; fullActivity?: boolean; working?: boolean; streaming?: boolean;
}) {
  if (role === 'assistant') {
    return <SessionContext value={sessionId}>
      {streaming && !text.includes('[^') && !text.includes(']:')
        ? <StreamingMarkdown text={text} />
        : <MarkdownSection text={text} mode="message" />}
    </SessionContext>;
  }
  const label = noticeLabel(role, text);
  if (label) {
    return (
      <VStack as="section" aria-label={label} className="transcript-irc" data-notice={role} gap={1} padding={3}>
        <Collapsible key={autoExpandPreview ? 'latest' : 'history'} defaultIsOpen={autoExpandPreview} chevronPosition="start"
          trigger={<Text type="code" weight="semibold" color="secondary">{label}</Text>}>
          <Text as="p" type="code" style={plainStyle} data-transcript-message="">{text}</Text>
          {sessionId && <NoticeAccessory role={role} text={text} sessionId={sessionId} />}
        </Collapsible>
      </VStack>
    );
  }
  if (activity) return <ActivityRow activity={activity} text={text} sessionId={sessionId}
    autoExpandPreview={autoExpandPreview} fullActivity={fullActivity} working={working} />;
  return <Text as="p" display="block" style={plainStyle} data-transcript-message="">{text}</Text>;
});
