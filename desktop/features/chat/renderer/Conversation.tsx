import type {MobileActions} from '../../navigation/renderer/api';
import {useSlots} from './slots';
import {errorMessage} from '../../../app/shared/errorMessage';
import {createContext, createRef, use, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent as ReactMouseEvent, type ReactNode, type RefObject} from 'react';
import {createPortal} from 'react-dom';
import {
  Button, ChatLayout, ChatMessageList, HStack, Heading, Icon,
  Layout, LayoutContent, LayoutHeader, Spinner, StackItem, Text, Token, VStack,
} from '@astryxdesign/core';
import {TileTabs} from '../../../ui/TileTabs';
import type {ProjectWorkspace} from '../../projects/shared/api';
import type {VoiceSignal} from '../../composer/shared/api';
import {Message, prepareMessageRows, type ActivityChatJump} from './MessageRows';
import {activityPageStart, type Transcript, type TranscriptRead} from '../../transcript/shared/api';
import {builtinKind, type Tile, type BuiltinInstance} from '../../tiling/shared/api';
import {TileDialogHost} from '../../../ui/TileDialog';
import {useFormAction} from '../../../ui/useFormAction';
import {usePaneSlot} from '../../../ui/usePaneSlot';
import {harnessNames} from '../../../ui/harnessNames';
import './composerKeywords.css';
import './composerSuggestions.css';
import {FolderIcon} from 'lucide-react';
import {useConversationFind} from './ConversationFind';
import type {DelegatedChild} from '../../session-activity/renderer/api';
import type {SurfaceReferenceItem} from '../../surfaces/renderer/api';
import {useToast} from '@astryxdesign/core/Toast';
import {bindTileZoom} from '../../../ui/tileZoom';
import type {ThoughtStreamPolicy} from '../../theme/renderer/api';

const emptyGalleries: ReadonlyMap<string, readonly SurfaceReferenceItem[]> = new Map();

interface ConversationOptions {
  id: string | null;
  project?: string | null;
  harness?: string | null;
  workspace?: ProjectWorkspace | null;
  mobileActions?: MobileActions;
  openProjects: () => void;
  activityChatJump?: ActivityChatJump;
  title: string;
  renderTitle?: (cwd?: string, branch?: string) => ReactNode;
  openChildSession: (id: string) => void;
  focusRequest: number;
  editor: RefObject<HTMLTextAreaElement | null>;
  compactNav?: ReactNode;
  compactNew?: ReactNode;
  topbarControls?: ReactNode;
  answer: (decisionId: string, values: string[], reason: string) => Promise<void>;
}

type SessionContextProps = Pick<ConversationOptions, 'id' | 'project' | 'harness' | 'workspace'> & {
  title?: ReactNode;
  context?: Pick<Transcript, 'cwd' | 'branch' | 'mode'>;
};

function modeToken(mode?: string, highlight = false) {
  if (!mode || mode === 'normal') return null;
  return <Token size="sm" className="session-context-mode" label={mode === 'plan' ? 'Plan mode' : mode}
    color={highlight || mode === 'plan' ? 'yellow' : 'default'} />;
}

function SessionContext({id, title, project, harness, context, workspace}: SessionContextProps) {
  const {NewSessionControls} = useSlots();
  const mode = modeToken(context?.mode);
  const cwd = id ? context?.cwd : workspace?.folder;
  return <VStack gap={1} className="session-context" aria-label="Session context">
    <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" className="session-context-primary">
      <HStack gap={2} vAlign="center" wrap="wrap" className="session-context-leading">
        {title}
      </HStack>
      {(!id || harness || mode) && <HStack gap={2} vAlign="center" wrap="wrap" className="session-context-trailing">
        {!id ? <NewSessionControls /> : harness && <Token size="sm" label={harnessNames[harness] ?? harness} className="session-context-harness" />}
        {mode}
      </HStack>}
    </HStack>
    {cwd && <HStack gap={2} vAlign="center" className="session-context-directory">
      <Icon icon={FolderIcon} size="sm" color="secondary" />
      <Text type="supporting" maxLines={id ? 1 : undefined} wordBreak="break-word"
        className="session-context-folder">{cwd}</Text>
      {context?.branch && <Token size="sm" label={context.branch} className="session-context-branch" />}
    </HStack>}
    {!id && <Text type="supporting">
      {!project ? 'Choose a folder when you start, or select a project below.'
        : workspace === undefined ? 'Checking the project’s working folder…'
        : workspace === null ? 'Could not read the project’s working folder.'
        : !workspace.available ? 'The project’s folder is unavailable. Start or send to review repair options.'
        : 'New chats in this project start in this folder.'}
    </Text>}
  </VStack>;
}

function ReadError({message, retry}: {message: string; retry: () => void}) {
  return <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap" className="transcript-error">
    <Text role="alert" type="supporting">Could not load the conversation. {message} Retrying automatically.</Text>
    <Button label="Retry conversation" size="sm" onClick={retry} />
  </HStack>;
}

const followThreshold = 10;
const messagePageSize = 32;
type ReadingPosition = {first: number; top: number};
type HistoryInput = 'page' | 'all' | 'home' | number;

function bottom(scroller: HTMLElement) {
  return scroller.scrollHeight - scroller.clientHeight;
}

function isNearHistoryEdge(scroller: HTMLElement) {
  return scroller.scrollTop <= scroller.clientHeight / 2;
}

function visibleRow(scroller: HTMLElement, button: HTMLButtonElement | null) {
  const first = button?.nextElementSibling ?? null;
  if (!first || !button?.parentElement) return null;
  const viewportTop = scroller.getBoundingClientRect().top + scroller.clientTop;
  if (first.getBoundingClientRect().bottom > viewportTop) return first;
  const rows = button.parentElement.children;
  let lo = 0;
  let hi = rows.length - 1;
  while (lo < hi) {
    const middle = (lo + hi) >>> 1;
    if (rows[middle].getBoundingClientRect().bottom > viewportTop) hi = middle;
    else lo = middle + 1;
  }
  return rows[lo];
}

function afterFrame(view: Window, run: () => void, afterGrowth = false) {
  let frame = view.requestAnimationFrame(() => {
    if (afterGrowth) frame = view.requestAnimationFrame(run);
    else run();
  });
  return () => view.cancelAnimationFrame(frame);
}

function afterScrollFrame(scroller: HTMLElement, run: () => void, afterGrowth = false) {
  const view = scroller.ownerDocument.defaultView!;
  const observer = new view.ResizeObserver(() => {
    if (!scroller.clientHeight) return;
    observer.disconnect();
    run();
  });
  const cancel = afterFrame(view, () => observer.observe(scroller), afterGrowth);
  return () => {
    cancel();
    observer.disconnect();
  };
}

function createTranscriptScroll(id: string | null, positions: Map<string, ReadingPosition>, setStart: (index: number) => void) {
  const ref = createRef<HTMLDivElement>();
  const transcript = createRef<HTMLDivElement>();
  const earlier = createRef<HTMLButtonElement>();
  let first = 0;
  let lastTop = 0;
  let viewportHeight = 0;
  let following = true;
  let awaitingComposer = false;
  let completedJump: ActivityChatJump | undefined;
  let restore: {input?: HistoryInput; gesture?: boolean} | undefined;
  let afterPrepend: (() => void | (() => void)) | undefined;

  function position(scroller: HTMLElement, follow: boolean, target?: number) {
    if (target !== undefined) scroller.scrollTo({top: target, behavior: 'instant'});
    lastTop = scroller.scrollTop;
    following = follow;
    if (!id) return;
    if (follow) positions.delete(id);
    else positions.set(id, {first, top: lastTop});
  }

  function prepend(input: HistoryInput | 'fill') {
    const scroller = ref.current;
    if (!scroller?.clientHeight) return false;
    if (restore) {
      if (input === 'home' || input === 'all') restore.input = input;
      else if (input !== 'fill' && typeof restore.input !== 'string') {
        restore.input = input === 'page' ? input : (restore.input ?? 0) + input;
      }
      return true;
    }
    if (!first || (typeof input === 'number' && scroller.scrollTop >= 1)) return false;
    const onePage = input !== 'all' && input !== 'home';
    if (onePage && afterPrepend) return true;
    if (input === 'home') {
      afterPrepend = () => {
        const wait = following && scroller.scrollTop === 0;
        const home = () => position(scroller, false, 0);
        home();
        if (wait) return afterScrollFrame(scroller, home, true);
      };
    } else if (input === 'fill') {
      if (!following || bottom(scroller) > followThreshold || scroller.ownerDocument.activeElement === earlier.current) return false;
      afterPrepend = () => {
        position(scroller, following, scroller.scrollHeight);
        if (first) return afterFrame(scroller.ownerDocument.defaultView!, () => prepend('fill'));
      };
    } else {
      const row = visibleRow(scroller, earlier.current);
      const y = row?.getBoundingClientRect().top ?? 0;
      const offset = scroller.scrollHeight - scroller.scrollTop;
      afterPrepend = () => position(scroller, following, row?.isConnected
        ? scroller.scrollTop + row.getBoundingClientRect().top - y : scroller.scrollHeight - offset);
    }
    setStart(onePage ? Math.max(0, first - messagePageSize) : 0);
    return true;
  }

  function commit(index: number) {
    first = index;
    const apply = afterPrepend;
    afterPrepend = undefined;
    if (ref.current) return apply?.();
  }

  function jumpTo(jump: ActivityChatJump, index: number) {
    const scroller = ref.current;
    if (!scroller || index < 0 || completedJump === jump) return;
    if (first > index) return setStart(index);
    return afterScrollFrame(scroller, () => {
      const target = transcript.current?.querySelector<HTMLElement>(
        `[data-activity-chat-anchor="${CSS.escape(jump.anchor)}"]`);
      if (!target) return;
      completedJump = jump;
      restore = undefined;
      target.scrollIntoView({block: 'center', inline: 'nearest', behavior: 'instant'});
      target.focus({preventScroll: true});
      position(scroller, false);
    }, true);
  }

  function onClick(event: ReactMouseEvent<HTMLElement>) {
    const doc = event.currentTarget.ownerDocument;
    if ((doc.activeElement === doc.body || doc.activeElement === event.currentTarget.closest('.conversation')) &&
        doc.getSelection()?.isCollapsed &&
        !(event.target as Element).closest('.composer-area, button, a, input, textarea, dialog')) {
      transcript.current?.focus({preventScroll: true});
    }
  }

  function showEarlier(input: HistoryInput) {
    transcript.current?.focus({preventScroll: true});
    return prepend(input);
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if ((!first && !restore) || event.defaultPrevented || event.shiftKey || event.altKey || event.metaKey ||
        (event.target !== event.currentTarget && event.target !== earlier.current)) return;
    if (event.key === 'Home') {
      event.preventDefault();
      showEarlier('home');
    } else if (!event.ctrlKey && (event.key === 'PageUp' || event.key === 'ArrowUp')) {
      const pixels = event.key === 'PageUp' ? (ref.current?.clientHeight ?? 0) * 0.875 : 40;
      if (showEarlier(pixels)) event.preventDefault();
    }
  }

  function listen() {
    const scroller = ref.current;
    if (!id || !scroller) return;
    const saved = positions.get(id);
    lastTop = scroller.scrollTop;
    following = !saved;
    restore = {};
    const view = scroller.ownerDocument.defaultView!;
    let focusingEarlier = false;
    let touch: Touch | undefined;
    const clearFocus = () => { focusingEarlier = false; };
    const listeners = new view.AbortController();
    const {signal} = listeners;
    const passive = {passive: true, signal};
    scroller.addEventListener('scroll', () => {
      const {clientHeight, scrollTop} = scroller;
      const movement = scrollTop - lastTop;
      if (!clientHeight || !movement) return;
      const end = bottom(scroller);
      const clamped = following && viewportHeight > 0 && clientHeight > viewportHeight && lastTop > end;
      lastTop = scrollTop;
      if (clamped) return;
      const remaining = end - scrollTop;
      const up = movement < 0 && !focusingEarlier && remaining >= 1;
      clearFocus();
      if (restore) {
        if (up && !restore.gesture) prepend(-movement);
        return;
      }
      const load = first && up && isNearHistoryEdge(scroller);
      if (remaining <= followThreshold && !load) position(scroller, true);
      else if (movement < 0 || !following) position(scroller, false);
      if (load) prepend('page');
    }, passive);
    scroller.addEventListener('focusin', event => { focusingEarlier = event.target === earlier.current; }, {signal});
    scroller.addEventListener('focusout', clearFocus, {signal});
    scroller.addEventListener('pointerdown', clearFocus, passive);
    const overHistory = (event: Event) => (first || restore) &&
      !(event.target as Element).closest('.composer-area, dialog, .transcript-activity-preview');
    const requestUp = (pixels: number) => {
      clearFocus();
      if (restore) restore.gesture = true;
      prepend(pixels);
    };
    scroller.addEventListener('wheel', event => {
      const unit = event.deltaMode === 1 ? 40 : event.deltaMode === 2 ? scroller.clientHeight : 1;
      if (!event.ctrlKey && event.deltaY < 0 &&
          -event.deltaY >= Math.abs(event.deltaX) && overHistory(event)) requestUp(-event.deltaY * unit);
    }, passive);
    scroller.addEventListener('touchstart', event => {
      touch = event.touches.length === 1 && overHistory(event) ? event.touches[0] : undefined;
    }, passive);
    scroller.addEventListener('touchmove', event => {
      if (!touch || event.touches.length !== 1) return;
      const next = event.touches[0];
      const dy = next.clientY - touch.clientY;
      if (dy > Math.abs(next.clientX - touch.clientX)) requestUp(dy);
      touch = next;
    }, passive);
    scroller.addEventListener('click', event => {
      if (!(event.target as Element).closest('.astryx-chat-layout-scroll-button button')) return;
      stopRestore();
      restore = undefined;
      position(scroller, true);
    }, {capture: true, signal});
    const stopRestore = afterScrollFrame(scroller, () => {
      if (!restore) return;
      const {input} = restore;
      restore = undefined;
      const up = typeof input === 'number' ? input : 0;
      const move = up || input === 'home';
      if (saved || move) {
        const target = input === 'home' ? 0 : (saved?.top ?? bottom(scroller)) - up;
        scroller.scrollTo({top: target, behavior: 'instant'});
      }
      position(scroller, !saved && (!move || bottom(scroller) - scroller.scrollTop <= followThreshold));
      if (typeof input === 'string') prepend(input);
      else if (input === undefined) prepend('fill');
      else if (isNearHistoryEdge(scroller)) prepend('page');
    });
    return () => {
      listeners.abort();
      stopRestore();
      restore = undefined;
    };
  }

  function observe(ready: boolean, hasComposer: boolean) {
    const reattached = awaitingComposer;
    awaitingComposer = ready && !hasComposer;
    const scroller = ref.current;
    const list = transcript.current;
    if (!ready || !id || !scroller || !list) return;
    const composer = hasComposer ? scroller.querySelector('.composer-area') : null;
    if (!first && !composer) return;
    if (composer && reattached && !restore && following && scroller.clientHeight) position(scroller, true, scroller.scrollHeight);
    const view = scroller.ownerDocument.defaultView!;
    viewportHeight = composer ? scroller.clientHeight : 0;
    let composerHeight = composer?.getBoundingClientRect().height ?? 0;
    let cancel: (() => void) | undefined;
    const observer = new view.ResizeObserver(entries => {
      if (first && entries.some(entry => entry.target !== composer)) prepend('fill');
      if (!composer || entries.every(entry => entry.target === list)) return;
      const resized = viewportHeight !== scroller.clientHeight;
      viewportHeight = scroller.clientHeight;
      const previous = composerHeight;
      composerHeight = composer.getBoundingClientRect().height;
      const growth = composerHeight - previous;
      if (!viewportHeight || (!resized && growth <= 0) || restore || !following) return;
      const start = scroller.scrollTop;
      const end = bottom(scroller);
      const gap = end - start;
      if (gap <= 0 || (!resized && gap > Math.ceil(growth))) return;
      cancel?.();
      cancel = afterFrame(view, () => {
        if (!restore && following && scroller.scrollTop === start && bottom(scroller) === end) position(scroller, true, end);
      }, true);
    });
    if (composer) observer.observe(composer, {box: 'border-box'});
    if (first) observer.observe(list);
    observer.observe(scroller);
    return () => {
      observer.disconnect();
      cancel?.();
      viewportHeight = 0;
    };
  }

  return {
    commit, jumpTo, listen, observe, revealHistory: () => prepend('all'),
    layout: {ref, className: 'chat-layout', density: 'balanced' as const, onClick},
    list: {ref: transcript, align: 'top' as const, gap: 4 as const, onKeyDown},
    earlier: <Button ref={earlier} label="Show earlier messages" variant="ghost" size="sm" onClick={() => showEarlier('page')} />,
  };
}

function useTranscriptScroll(id: string | null, ready: boolean, hasComposer: boolean,
  positions: Map<string, ReadingPosition>, messages: Transcript['messages'] | undefined,
  jump?: ActivityChatJump, jumpIndex = -1) {
  const [start, setStart] = useState(() => id ? positions.get(id)?.first : undefined);
  const count = messages?.length ?? 0;
  const first = messages ? activityPageStart(messages, Math.min(start ?? Infinity, Math.max(0, count - messagePageSize))) : 0;
  if (count && start !== first) setStart(first);
  const scroll = useMemo(() => createTranscriptScroll(id, positions, setStart), [id, positions]);
  const hasEarlier = first > 0;
  useLayoutEffect(() => scroll.commit(first), [scroll, first]);
  useLayoutEffect(() => {
    if (ready && id && jump) return scroll.jumpTo(jump, jumpIndex);
  }, [scroll, id, ready, first, jump, jumpIndex]);
  useEffect(() => ready ? scroll.listen() : undefined, [scroll, ready]);
  useEffect(() => scroll.observe(ready, hasComposer), [scroll, ready, hasComposer, hasEarlier]);

  const {layout, list, earlier, revealHistory} = scroll;
  return {first, layout, list, earlier: hasEarlier && earlier, revealHistory};
}

function DelegatedTranscript({agent, positions, stopChild, openChildSession, thoughtStream}: {
  thoughtStream: ThoughtStreamPolicy;
  agent: DelegatedChild; positions: Map<string, ReadingPosition>;
  stopChild: (nodeId: number) => Promise<void>; openChildSession: (id: string) => void;
}) {
  const id = agent.childSessionId;
  const {useDelegatedTranscript} = useSlots();
  const {read: {data, error, streamingId}, retry} = useDelegatedTranscript(id);
  const {busy: stopping, feedback: {error: stopError}, run} = useFormAction(errorMessage);
  const messages = data?.messages;
  const {layout, list, first, earlier} = useTranscriptScroll(id, Boolean(messages?.length), false, positions, messages);
  const model = data?.model ?? agent.summary?.model;
  const harness = agent.harness && (harnessNames[agent.harness] ?? agent.harness);

  return <VStack as="section" role="tabpanel" aria-label={agent.title} gap={0} className="delegated-transcript">
    <HStack gap={2} wrap="wrap" vAlign="center" paddingInline={2} paddingBlock={1}>
      {harness && <Token size="sm" label={harness} />}
      <Token size="sm" label={model ?? 'Model not reported'} />
      {agent.delegatedAccess && <Token size="sm" label={agent.delegatedAccess} />}
      <Text type="supporting" role="status">
        {agent.waitingForInput ? 'Needs input' : agent.statusLabel}
      </Text>
      {data && <Button label="Open child session" variant="ghost" size="sm" onClick={() => openChildSession(id)} />}
      {agent.canStop && <Button label={stopping ? 'Stopping…' : 'Stop child'} variant="destructive" size="sm"
        isDisabled={stopping} onClick={() => void run(() => stopChild(agent.nodeId))} />}
    </HStack>
    {stopError && <Text type="supporting" role="alert">{stopError}</Text>}
    <ChatLayout {...layout} composer={null}>
      <ChatMessageList {...list} aria-label="Delegated transcript" isStreaming={data?.working === true && !agent.waitingForInput}>
        {!data && agent.running ? <Spinner label="Waiting for child transcript…" /> : error && !agent.output ? <ReadError message={error} retry={retry} /> : null}
        {!messages?.length && agent.output && <Text as="p">{agent.output}</Text>}
        {data && !messages?.length && <Text role="status" color="secondary">No transcript messages yet.</Text>}
        {earlier}
        {messages?.slice(first).map((message, index) =>
          <Message key={message.id} sessionId={id} {...message} thoughtStream={thoughtStream} autoExpandPreview={first + index === messages.length - 1}
            streaming={message.id === streamingId}
            working={data?.working === true && message.role === 'tool'} />)}
        {!!data?.decisions.length && <Text type="supporting">Open the child session to answer its pending input.</Text>}
      </ChatMessageList>
    </ChatLayout>
  </VStack>;
}

type ChatProps = {
  thoughtStream: ThoughtStreamPolicy;
  options: ConversationOptions;
  read: TranscriptRead;
  shown: boolean;
  detached: boolean;
  positions: Map<string, ReadingPosition>;
  needsInput: boolean;
  status?: string;
  collapse: ReactNode;
  composer?: ReactNode;
  decisions?: ReactNode;
  retry: () => void;
};

const loadingConversation = <Spinner label="Loading conversation…" />;
const ParentMessages = createContext<{live: TranscriptRead; messages?: Transcript['messages']} | null>(null);

function SessionMessages({id, children}: {id: string | null; children: ReactNode}) {
  const {useSelectedTranscript, useOutgoing} = useSlots();
  const {read: live} = useSelectedTranscript(id, 'live');
  const messages = useOutgoing(live.data?.messages);
  return <ParentMessages value={{live, messages}}>{children}</ParentMessages>;
}

function Conversation({options, read, shown, detached, positions, needsInput, status, collapse, composer, decisions, retry, thoughtStream}: ChatProps) {
  const {ExtensionSlot, MobileHost, MobileNav, NewSessionControls, PendingMessage,
    useDelegatedChildren, useVoiceHistory, copyTranscriptMath,
    turnSurfaceReferences, voiceAnchors, stepChatTextSize} = useSlots();
  const {title, project, harness, workspace, compactNav, compactNew, topbarControls, openChildSession} = options;
  const {id, data, error: readFailed} = read;
  const {children, stop: stopChild} = useDelegatedChildren({session: id, visible: shown});
  const [childTab, setChildTab] = useState('parent');
  const selectedChild = children?.find(child => child.childSessionId === childTab);
  const parentVisible = shown && !selectedChild;
  const viewingChild = shown && !!selectedChild;
  const {live, messages} = viewingChild ? {live: read, messages: undefined} : use(ParentMessages)!;
  const layoutMessages = messages && messages === live.data?.messages ? data?.messages : messages;
  const streamingId = live.streamingId;
  const jump = options.activityChatJump?.sessionId === id ? options.activityChatJump : undefined;
  useLayoutEffect(() => { if (jump) setChildTab('parent'); }, [jump]);
  const jumpIndex = useMemo(() => jump && layoutMessages ? layoutMessages.findIndex(row => row.id === jump.anchor) : -1,
    [jump, layoutMessages]);
  const voiceHistory = useVoiceHistory(viewingChild ? null : id);
  const working = data?.working ?? false;
  const mobile = options.mobileActions;
  const welcome = !id && !mobile && composer && !readFailed;
  const dockedComposer = welcome ? null : composer;
  const reviewBanner = id && shown && <ExtensionSlot slot="chat.reviewBanner" sessionId={id} />;
  const emptyState = id ? (
    <VStack gap={2} hAlign="center" className="chat-empty">
      {reviewBanner}
      {data
        ? <Text color="secondary" role="status">{working ? 'Waiting for the first message…' : 'No messages yet'}</Text>
        : loadingConversation}
    </VStack>
  ) : welcome ? (
    <VStack width="100%" gap={0} className="new-chat-stage">
      <Heading level={1} weight="normal" className="new-chat-greeting">What’s up next?</Heading>
      {composer}
    </VStack>
  ) : (
    <VStack hAlign="center" className="chat-empty">
      <Heading level={2}>What should we work on?</Heading>
      {mobile && <HStack gap={2} wrap="wrap" hAlign="center" vAlign="center">
        <NewSessionControls mobile />
      </HStack>}
    </VStack>
  );
  const transcriptReady = data !== undefined;
  const hasMessages = Boolean(messages?.length || (transcriptReady && voiceHistory.length));
  const streamingVoice = transcriptReady && voiceHistory.some(block => !block.ended && block.turns.some(turn => !turn.isFinal));
  const {layout, list, first, earlier, revealHistory} = useTranscriptScroll(id,
    parentVisible && (hasMessages || Boolean(decisions)), Boolean(composer), positions, messages, jump, jumpIndex);
  const find = useConversationFind(parentVisible && Boolean(id && hasMessages), detached, list.ref, layout.ref, revealHistory);
  useEffect(() => {
    const document = layout.ref.current?.ownerDocument;
    if (!parentVisible || !document) return;
    const copy = (event: ClipboardEvent) => copyTranscriptMath(event, document);
    document.addEventListener('copy', copy);
    return () => document.removeEventListener('copy', copy);
  }, [detached, layout.ref, parentVisible, copyTranscriptMath]);
  const cwd = live.data?.cwd ?? data?.cwd;
  const galleryMessages = working ? layoutMessages : messages;
  const previousGalleries = useRef(emptyGalleries);
  const galleries = useMemo(() => {
    if (!id || id.startsWith('peer:') || !galleryMessages) return emptyGalleries;
    const next = turnSurfaceReferences(galleryMessages, {working, cwd, previous: previousGalleries.current});
    previousGalleries.current = next;
    return next;
  }, [id, galleryMessages, working, cwd, turnSurfaceReferences]);
  const anchors = useMemo(() => transcriptReady && voiceHistory.length ? voiceAnchors(layoutMessages, voiceHistory) : undefined,
    [transcriptReady, voiceHistory, layoutMessages, voiceAnchors]);
  const renderRows = useMemo(() => layoutMessages && prepareMessageRows(layoutMessages, {
    id, first, streamingId, working, PendingMessage, anchors, jump, jumpIndex, galleries, thoughtStream,
  }), [id, first, layoutMessages, streamingId, working, PendingMessage, anchors, jump, jumpIndex, galleries, thoughtStream]);
  const messageRows = useMemo(() => messages && renderRows?.(messages), [messages, renderRows]);

  const toast = useToast();
  const bindChatZoom = useCallback((node: HTMLDivElement | null) => {
    if (!node || !shown) return;
    return bindTileZoom(node, direction => {
      void stepChatTextSize(direction).catch(cause => toast({body: `Could not set Chat zoom: ${errorMessage(cause)}`, type: 'error'}));
    });
  }, [shown, toast]);

  const session = {id, project, harness, workspace, context: data};
  const showControls = welcome || (!mobile && !selectedChild);
  const heading = <Heading level={1} className="chat-title" maxLines={1}>{title}</Heading>;
  return <Layout ref={bindChatZoom} tabIndex={-1} role="main" padding={0} className="conversation" header={
    <LayoutHeader hasDivider={!welcome} padding={0} className={welcome ? undefined : 'chat-header'}>
      <HStack gap={3} vAlign="center" className="chat-header-row" data-existing-session={welcome ? undefined : Boolean(id)}>
        {compactNav}
        {!welcome && <StackItem size="fill">
          {mobile ? <VStack gap={0} className="mobile-title">
            {heading}
            <MobileHost project={project || (id?.startsWith('peer:') ? 'Remote workspace' : 'Workspace')} />
          </VStack> : id && options.renderTitle ? (
            <HStack gap={1} vAlign="center" aria-label="Session context" aria-description={data?.cwd}>
              {options.renderTitle(data?.cwd, data?.branch)}
              {modeToken(data?.mode, true)}
            </HStack>
          ) : <SessionContext {...session} title={heading} />}
        </StackItem>}
        {showControls && topbarControls}
        {!welcome && !selectedChild && status && (
          <Text type="supporting" role="status" className="chat-status"
            data-tone={['Error', 'Disconnected', 'Unavailable'].includes(status) ? 'error' : needsInput ? 'waiting' : undefined}>{status}</Text>
        )}
        {!welcome && !mobile && find.trigger}
        {showControls && collapse}
        {!welcome && compactNew}
        {mobile && <MobileNav id={id} title={title} actions={mobile}
          openProjects={options.openProjects} find={find.show}>
          <SessionContext {...session} />
          {!selectedChild && topbarControls}
        </MobileNav>}
      </HStack>
      {!welcome && find.panel}
      {!welcome && jump && jumpIndex === -1 && transcriptReady && !read.revalidating && parentVisible &&
        <Text role="status" type="supporting">That activity source is no longer available in Chat.</Text>}
      {!welcome && children?.length ? <HStack paddingInline={2}>
        <TileTabs label="Delegated sessions" scroll value={selectedChild?.childSessionId ?? 'parent'} onChange={setChildTab}
          options={[{value: 'parent', label: 'Parent session'}, ...children.map(child => ({value: child.childSessionId, label: child.title}))]} />
      </HStack> : null}
    </LayoutHeader>
  } content={
    <LayoutContent padding={0} isScrollable={false} className="chat-content">
      {id && shown && selectedChild ? <DelegatedTranscript key={selectedChild.childSessionId} agent={selectedChild}
        positions={positions} stopChild={stopChild} openChildSession={openChildSession} thoughtStream={thoughtStream} /> : (
      <ChatLayout {...layout} data-welcome={welcome ? '' : undefined} data-docked-composer={dockedComposer ? '' : undefined}
        emptyState={emptyState} composer={dockedComposer}>
        {hasMessages || decisions || readFailed ? (
          <ChatMessageList {...list} aria-label="Transcript" isStreaming={streamingVoice || (working && !needsInput)}>
            {readFailed && <ReadError message={readFailed} retry={retry} />}
            {earlier}
            {messageRows}
            {decisions}
            {reviewBanner}
          </ChatMessageList>
        ) : null}
      </ChatLayout>
      )}
    </LayoutContent>
  } />;
}

type ConversationView = 'chat' | 'session';
type ConversationViewProps = {
  tile: ConversationView; instance: BuiltinInstance; visible: ReadonlySet<Tile>; detached: boolean;
};
type RenderConversationTile = (view: ConversationViewProps & {composerOnly: boolean; toggle: () => void}, positions: Map<string, ReadingPosition>,
  localEditor: RefObject<HTMLTextAreaElement | null>) => ReactNode;
const ConversationTileContext = createContext<RenderConversationTile | null>(null);

export function ConversationTile(view: ConversationViewProps) {
  const [positions] = useState(() => new Map<string, ReadingPosition>());
  const localEditor = useRef<HTMLTextAreaElement>(null);
  const [composerOnly, setComposerOnly] = useState(false);
  const toggle = () => setComposerOnly(current => !current);
  return useContext(ConversationTileContext)!({...view, composerOnly, toggle}, positions, localEditor);
}

export function ConversationTilesProvider({options, children, sessionTabs}: {
  options: ConversationOptions; children: ReactNode; sessionTabs: ReadonlyMap<BuiltinInstance, string>;
}) {
  const {Composer, DecisionCards, LiveVoice, ExtensionSlot, VoiceHistory,
    useSelectedTranscript, useConversationStatus, useThoughtStream} = useSlots();
  const {id, focusRequest, editor, answer} = options;
  const {read, retry, outputRate} = useSelectedTranscript(id);
  const {data, error: readFailed, revalidating} = read;
  const [signal, setSignal] = useState<VoiceSignal | null>(null);
  const [voiceLabel, setVoiceLabel] = useState<string>();
  const voiceAfter = useMemo(() => {
    const messages = data?.messages;
    if (!messages) return;
    for (let index = messages.length - 1; index >= 0; index--) {
      const message = messages[index];
      if (message.role !== 'queued' && message.role !== 'sending') return message.id;
    }
  }, [data?.messages]);
  const decisions = data?.decisions;
  const {needsInput, status} = useConversationStatus(read);
  const requestedFocus = useRef(0);
  const focusedRequest = useRef(0);
  const requestEditorFocus = useCallback(() => {
    const input = editor.current;
    const request = requestedFocus.current;
    if (!input?.isConnected || request === focusedRequest.current) return;
    input.ownerDocument.defaultView?.requestAnimationFrame(() => {
      if (!input.isConnected || request !== requestedFocus.current || request === focusedRequest.current) return;
      focusedRequest.current = request;
      input.focus({preventScroll: true});
    });
  }, [editor]);
  useLayoutEffect(() => {
    requestedFocus.current = focusRequest;
    requestEditorFocus();
  }, [focusRequest, requestEditorFocus]);

  const [composerAttached, setComposerAttached] = useState(false);
  const composer = usePaneSlot(useCallback((attached: boolean) => {
    setComposerAttached(attached);
    if (attached) requestEditorFocus();
  }, [requestEditorFocus]));
  const voice = usePaneSlot();
  const voiceTrigger = usePaneSlot();
  const thoughtStream = useThoughtStream();
  const decision = usePaneSlot();
  function renderComposer(input: RefObject<HTMLTextAreaElement | null>, primary: boolean) {
    return <Composer read={read} shown={!primary || composerAttached}
      voice={primary && <VStack ref={voice.attach} gap={0} className="live-voice-slot" />}
      signal={signal}
      voiceTrigger={primary && <HStack ref={voiceTrigger.attach} gap={0} className="session-control-voice-slot" />}
      voiceLabel={primary ? voiceLabel : undefined} outputRate={outputRate} editor={input} rotateWords={thoughtStream.rotateWords} />;
  }
  const portals = <>
    {createPortal(<TileDialogHost.Provider value={composer.host}>{renderComposer(editor, true)}</TileDialogHost.Provider>, composer.host)}
    {decisions?.length ? createPortal(<TileDialogHost.Provider value={decision.host}>
      <DecisionCards decisions={decisions} onAnswer={answer} />
      {id && <ExtensionSlot slot="decisions.accessory" sessionId={id} />}
    </TileDialogHost.Provider>, decision.host, id) : null}
  </>;

  const renderTile: RenderConversationTile = ({tile, instance, visible, detached, composerOnly, toggle}, positions, localEditor) => {
    const shown = visible.has(instance);
    const instances = [...visible];
    const first = (kind: ConversationView) => instances.find(item =>
      builtinKind(item) === kind && (kind !== 'session' || (sessionTabs.get(item as BuiltinInstance) ?? 'decisions') === 'decisions'));
    const chat = first('chat');
    const decisionsInSession = first('session');
    const decisionSlot = decisions?.length ? (decisionsInSession ?? chat) === instance
      ? <section className="decision-slot" ref={decision.attach} />
      : <section className="decision-slot"><DecisionCards key={id} decisions={decisions} onAnswer={answer} /></section>
      : null;
    const title = <Text type="supporting" maxLines={1}>{options.title}</Text>;
    const error = readFailed && <ReadError message={readFailed} retry={retry} />;
    if (tile === 'session') {
      const empty = id && !data ? <Spinner label="Loading decisions…" />
        : <Text color="secondary" role="status">No pending decisions.</Text>;
      return <section className="standalone-decisions" aria-label="Pending decisions">
        <VStack gap={3}>
          <Heading level={2}>Pending decisions</Heading>
          {title}
          {shown && <>
            {!chat && error}
            {decisionSlot}
            {id ? <ExtensionSlot slot="chat.reviewBanner" sessionId={id} empty={!decisionSlot && !readFailed && empty} /> : empty}
          </>}
        </VStack>
      </section>;
    }
    const composerSlot = !shown ? undefined : chat === instance ? <>
      {id && <ExtensionSlot slot="composer.accessory" sessionId={id} />}
      <section ref={composer.attach} />
      {!detached && createPortal(<LiveVoice session={id} controlsHost={voiceTrigger.host} after={voiceAfter}
        transcriptReady={data !== undefined && !revalidating} onSignal={setSignal}
        onLabel={setVoiceLabel} />, voice.host)}
    </> : renderComposer(localEditor, false);
    const label = composerOnly ? 'Show conversation' : 'Composer only';
    const modeButton = <Button label={label} tooltip={label} isIconOnly size="sm" variant="ghost"
      icon={<Icon icon={composerOnly ? 'arrowUp' : 'arrowDown'} size="sm" />} onClick={toggle} />;
    const inlineDecisions = shown && !decisionsInSession ? decisionSlot : undefined;
    if (composerOnly) return <section className="chat-composer-only" aria-label="Session composer">
      <HStack gap={2} vAlign="center" hAlign="between" className="composer-only-header">
        {options.compactNav}
        {title}
        {modeButton}
      </HStack>
      {shown && error}
      {inlineDecisions}
      {composerSlot}
    </section>;
    return <Conversation key={id} options={options} read={read} shown={shown} detached={detached} positions={positions}
      thoughtStream={thoughtStream} collapse={modeButton} needsInput={needsInput} status={status} retry={retry}
      composer={composerSlot} decisions={inlineDecisions} />;
  };

  return <VoiceHistory>
    <ConversationTileContext value={renderTile}>
      <SessionMessages id={id}>{children}</SessionMessages>
      {portals}
    </ConversationTileContext>
  </VoiceHistory>;
}
