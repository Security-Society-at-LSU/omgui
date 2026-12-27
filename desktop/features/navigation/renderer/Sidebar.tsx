import {createPortal} from 'react-dom';
import {hostClient} from '../../../ui/client';
import type {SidebarPage} from './api';
import {useSlots} from './slots';
import {formatRelativeTime} from '../../../ui/history';
import {createContext, memo, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type PointerEvent, type ReactNode} from 'react';
import {
  Badge, Button, CheckboxInput, Divider, HStack, Icon, Spinner, StackItem, Text, VStack,
} from '@astryxdesign/core';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import type {SessionRow} from '../../../app/shared/api';
import {sessionTitle} from '../../sessions/shared/api';
import {type SessionHistoryProps, type SessionAction, type SessionSections} from '../../sessions/renderer/api';
import {MobileHost} from './MobileNav';
import {
  MAX_DELEGATED_DEPTH,
  buildSectionNodes,
  collectRenderedIds,
  formatDelegatedSummary,
  indexDelegatedSessions,
  isDelegatedExpanded,
  loadDelegatedExpanded,
  mostUrgent,
  rowUrgency,
  saveDelegatedExpanded,
  type SessionTreeNode,
  type SessionUrgency,
} from './delegatedSessions';
import type {ProjectAction} from '../../projects/renderer/api';
import type {UsageSelection} from '../../usage/renderer/api';
import {formatShortcut, KEYMAP} from '../../../ui/keymap';
import {CircleCheck, FolderIcon, NotebookPen, Pencil, Pin, PlusIcon, Settings2, SlidersHorizontal} from 'lucide-react';

interface SidebarProps extends SessionHistoryProps {
  host?: HTMLElement;
  sections: SessionSections;
  search: string;
  searching: boolean;
  onSearch: (query: string) => void;
  onSetProjectExpanded: (project: string, open: boolean) => void;
  pinError: string | null;
  onPin: (id: string, pinned: boolean) => Promise<void>;
  projectPins: ReadonlySet<string> | null;
  onPinProject: (project: string, pinned: boolean) => Promise<void>;
  projectListError: boolean;
  onRetryProjects: () => void;
  onNewProject: (host?: HTMLElement) => void;
  onOpenProjects: (host?: HTMLElement) => void;
  onNewInProject: (project: string) => void;
  onMoveSession: (session: string, project: string | null) => Promise<void>;
  onProjectChanged: (project: string, renamedTo?: string) => void;
  onRetryPins: () => void;
  selection: string | null;
  newSessionIcon: ReactNode;
  onSelect: (id: string | null) => void;
  onRetry: () => void;
  onOpenPage: (page: SidebarPage, selection?: UsageSelection, host?: HTMLElement | null) => void;
  onClose?: () => void;
  mobile?: {waiting: number; onInbox: () => void};
  searchFocusRequest?: number;
}

function projectShortcutHint() {
  const entry = KEYMAP.find(item => item.id === 'project.create')!;
  return `${entry.label} (${formatShortcut(entry.keys, navigator.platform)})`;
}

const statusIcons = {
  'Needs you': <Icon icon="warning" color="warning" size="xsm" label="Needs you" />,
  Running: <Spinner size="sm" aria-label="Running" />,
  Done: <Icon icon={CircleCheck} color="success" size="xsm" label="Done" />,
  Pinned: <Icon icon={Pin} color="secondary" size="xsm" label="Pinned" />,
};

function rowAction(label: string, target: string, icon: ReactNode, clickAction: () => void | Promise<void>, isDisabled?: boolean) {
  return <Button label={`${label}: ${target}`} tooltip={label} variant="ghost" size="sm" isIconOnly
    className="sidebar-row-action" icon={icon} isDisabled={isDisabled} clickAction={clickAction} />;
}

type ObserveRow = (row: HTMLElement, update: (visible: boolean) => void) => () => void;

function createRowObserver(): ObserveRow {
  const rows = new Map<Element, (visible: boolean) => void>();
  let observer: IntersectionObserver | undefined;
  return (row, update) => {
    observer ??= new IntersectionObserver(entries => {
      for (const entry of entries) rows.get(entry.target)?.(entry.isIntersecting);
    }, {root: row.closest('.sidebar-list'), rootMargin: '50% 0%'});
    rows.set(row, update);
    observer.observe(row);
    return () => {
      observer?.unobserve(row);
      rows.delete(row);
    };
  };
}

const SessionClock = createContext(0);

function SessionTimes({enabled, children}: {enabled: boolean; children: ReactNode}) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!enabled) return;
    const timer = window.setInterval(() => setNow(Date.now()), 60_000);
    return () => clearInterval(timer);
  }, [enabled]);
  return <SessionClock value={now}>{children}</SessionClock>;
}

function SessionAge({updated}: {updated: number}) {
  const now = useContext(SessionClock);
  return <Text className="session-age" type="supporting" hasTabularNumbers>
    {formatRelativeTime(updated, now).replace(/ ago$/, '')}
  </Text>;
}

function SidebarRow({
  label, kind, status, active, expanded, isDisabled, onClick, children, actions, observe, trailing, dragSession,
  target = label, pinned, onPin, onAction, sessionId,
}: {
  target?: string;
  sessionId?: string;
  pinned: boolean | undefined;
  onPin: () => Promise<void>;
  onAction: (kind: 'rename' | 'delete') => void;
  dragSession?: (event: PointerEvent<HTMLElement>) => void;
  label: string;
  kind: 'Session' | 'Project';
  status?: keyof typeof statusIcons;
  active?: boolean;
  expanded?: boolean;
  isDisabled?: boolean;
  onClick: () => void;
  children: ReactNode;
  actions: ReactNode;
  observe: ObserveRow;
  trailing?: ReactNode;
}) {
  const [showActions, setShowActions] = useState(false);
  const [nearby, setNearby] = useState(false);
  const [focused, setFocused] = useState(false);
  const attach = useCallback((row: HTMLElement | null) => {
    if (row) return observe(row, setNearby);
  }, [observe]);
  const actionsId = useId();
  const noun = kind.toLowerCase();
  return (
    <HStack ref={attach} className="session-entry" data-active={active ? 'true' : undefined}
      onFocus={() => setFocused(true)}
      onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) setFocused(false); }}
      data-actions-open={showActions ? '' : undefined} gap={0} vAlign="center">
      <Button label={label} tooltip={status ? `${label}: ${status}` : undefined} aria-description={status}
        aria-current={kind === 'Session' && active ? 'true' : undefined} aria-expanded={expanded}
        draggable={false} onPointerDown={dragSession}
        className="session-row" data-sidebar-session={sessionId} variant="ghost" size="sm" isDisabled={isDisabled} onClick={onClick}>
        {children}
      </Button>
      {(nearby || focused || showActions) && <>
        {!showActions && trailing}
        <Button label={`${kind} actions: ${label}`} aria-expanded={showActions} aria-controls={actionsId}
          variant="ghost" size="sm" isIconOnly icon={<Icon icon="moreHorizontal" size="sm" />}
          className="sidebar-row-action sidebar-action-toggle" onClick={() => setShowActions(open => !open)} />
        <HStack id={actionsId} gap={0} vAlign="center" className="sidebar-row-actions">
          {actions}
          {rowAction(`Rename ${noun}`, target, <Icon icon={Pencil} size="xsm" />, () => onAction('rename'))}
          {rowAction(`${pinned ? 'Unpin' : 'Pin'} ${noun}`, target, <Icon icon={Pin} size="xsm" />, onPin, pinned === undefined)}
          {rowAction(`Delete ${noun}`, target, <Icon icon="close" size="xsm" />, () => onAction('delete'))}
        </HStack>
      </>}
      {status && <HStack className="sidebar-row-status" vAlign="center">{statusIcons[status]}</HStack>}
    </HStack>
  );
}

const emptyRows: readonly SessionRow[] = [];

const SessionEntry = memo(function SessionEntry({
  row, active, pinned, onSelect, onPin, onAction, observe, mobile, startDrag,
  showDelegatedCaption, summaryCaption, childUrgency, disclosureOpen,
}: {
  startDrag: (row: SessionRow, event: PointerEvent<HTMLElement>) => void;
  row: SessionRow;
  active: boolean;
  pinned: boolean | undefined;
  onSelect: SidebarProps['onSelect'];
  onPin: SidebarProps['onPin'];
  onAction: (action: SessionAction) => void;
  observe: ObserveRow;
  mobile: boolean;
  showDelegatedCaption: boolean;
  summaryCaption?: string;
  childUrgency?: SessionUrgency;
  disclosureOpen?: boolean;
}) {
  const title = sessionTitle(row);
  const project = pinned ? row.project?.trim() : null;
  const label = project ? `${title} (${project})` : title;
  const selfUrgency = rowUrgency(row);
  const urgency = !disclosureOpen && childUrgency ? mostUrgent(selfUrgency, childUrgency) : selfUrgency;
  const status = urgency ?? (pinned ? 'Pinned' : undefined);
  return (
    <SidebarRow label={label} kind="Session" sessionId={row.id} status={status} active={active} observe={observe}
      trailing={mobile && row.updated > 0 && <SessionAge updated={row.updated} />}
      dragSession={mobile ? undefined : event => startDrag(row, event)}
      onClick={() => onSelect(row.id)} target={title} pinned={pinned} onPin={() => onPin(row.id, !pinned)}
      onAction={kind => onAction({kind, row})}
      actions={mobile && rowAction('Move to project', title, <Icon icon={FolderIcon} size="xsm" />,
        () => onAction({kind: 'move', row}))}>
      <VStack gap={0} className="row-label">
        <Text maxLines={1} hasTruncateTooltip={!status} weight={active ? 'semibold' : undefined}>{title}</Text>
        {showDelegatedCaption && <Text type="supporting">Delegated</Text>}
        {summaryCaption && <Text type="supporting">{summaryCaption}</Text>}
        {project && <Text type="supporting" maxLines={1} hasTruncateTooltip={!status}>{project}</Text>}
      </VStack>
    </SidebarRow>
  );
});

type SessionDrag = {
  row: SessionRow;
  source: HTMLElement;
  list: HTMLElement;
  pointer: number;
  bounds: DOMRect;
  grabX: number;
  grabY: number;
  x: number;
  y: number;
  moving: boolean;
};

function destination(drag: SessionDrag) {
  const {list} = drag;
  const hit = list.ownerDocument.elementFromPoint(drag.x, drag.y)?.closest<HTMLElement>('[data-session-destination]');
  if (!hit || !list.contains(hit)) return;
  const project = hit.dataset.sessionDestination || null;
  if (project !== (drag.row.project?.trim() || null)) return project;
}

function SessionDragPill({drag, onTarget, onCancel}: {
  drag: SessionDrag;
  onCancel: () => void;
  onTarget: (project?: string | null) => void;
}) {
  const pill = useRef<HTMLElement>(null);
  const {list} = drag;
  const doc = list.ownerDocument;
  useLayoutEffect(() => {
    const view = doc.defaultView!;
    const element = pill.current!;
    const {height} = drag.bounds;
    let frame = 0;
    function position() {
      frame = 0;
      const {x, y} = drag;
      element.style.transform = new DOMMatrix().translate(x - drag.grabX, y - drag.grabY).toString();
      const bounds = list.getBoundingClientRect();
      if (x >= bounds.left && x <= bounds.right && y >= bounds.top && y <= bounds.bottom) {
        const edge = Math.min(height, bounds.height / 4);
        const delta = Math.min(0, y - bounds.top - edge) + Math.max(0, y - bounds.bottom + edge);
        if (delta) {
          const before = list.scrollTop;
          list.scrollTop += Math.sign(delta) * Math.ceil(Math.abs(delta) / 3);
          if (before !== list.scrollTop) schedule();
        }
      }
      onTarget(destination(drag));
    }
    function schedule() {
      if (!frame) frame = view.requestAnimationFrame(position);
    }
    const listeners = new view.AbortController();
    const {signal} = listeners;
    view.addEventListener('keydown', event => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      onCancel();
    }, {capture: true, signal});
    view.addEventListener('blur', onCancel, {signal});
    drag.source.addEventListener('pointermove', schedule, {signal});
    list.addEventListener('scroll', schedule, {signal});
    drag.source.setAttribute('data-session-dragging', '');
    position();
    return () => {
      listeners.abort();
      view.cancelAnimationFrame(frame);
      drag.source.removeAttribute('data-session-dragging');
    };
  }, [doc, drag, list, onTarget, onCancel]);
  return createPortal(<HStack ref={pill} className="session-drag-pill" aria-hidden vAlign="center"
    style={{width: drag.bounds.width, height: drag.bounds.height}}>
    <Text weight={drag.source.hasAttribute('aria-current') ? 'semibold' : undefined} maxLines={1} color="inherit">
      {sessionTitle(drag.row)}
    </Text>
  </HStack>, doc.body);
}

export const Sidebar = memo(function Sidebar({
  host, history, sections: {pinned, projects, recent}, search, searching, onSearch, onSetProjectExpanded,
  hasDelegated, showDelegated, onShowDelegated,
  pins, pinError, onPin, onRetryPins, projectPins, onPinProject, projectListError, onRetryProjects,
  onNewProject, onOpenProjects, onNewInProject, onSessionChanged, onMoveSession, onProjectChanged,
  selection, newSessionIcon, onSelect, onRetry, onOpenPage: openPage, onClose, searchFocusRequest, mobile,
}: SidebarProps) {
  const {SessionActionDialog, ProjectActionDialog, NotesPanel} = useSlots();
  const [action, setAction] = useState<SessionAction | ProjectAction>();
  const closeAction = useCallback(() => setAction(undefined), []);
  const [projectsCollapsed, setProjectsCollapsed] = useState(false);
  const [delegatedExpanded, setDelegatedExpanded] = useState<Map<string, boolean>>(loadDelegatedExpanded);
  const [projectNotes, setProjectNotes] = useState<string>();
  const searchInput = useRef<HTMLInputElement>(null);
  const [observe] = useState(createRowObserver);
  const gesture = useRef<SessionDrag | null>(null);
  const suppressClick = useRef(false);
  const [drag, setDrag] = useState<SessionDrag>();
  const showProjects = !projectsCollapsed || searching || Boolean(drag);
  const [target, setTarget] = useState<string | null>();
  const [moveError, setMoveError] = useState<string>();
  const desktop = hostClient().host === 'desktop';
  const allRows = history.status === 'loading' ? emptyRows : (history.rows ?? emptyRows);
  const delegatedIndex = useMemo(
    () => hasDelegated ? indexDelegatedSessions(allRows, pins) : undefined,
    [hasDelegated, allRows, pins],
  );
  const renderedIds = useMemo(
    () => hasDelegated && !mobile ? collectRenderedIds(pinned, projects, recent) : undefined,
    [hasDelegated, mobile, pinned, projects, recent],
  );
  const toggleDelegated = useCallback((parentId: string, open: boolean) => {
    saveDelegatedExpanded(parentId, open);
    setDelegatedExpanded(current => new Map(current).set(parentId, open));
  }, []);
  const pinnedNodes = useMemo(
    () => delegatedIndex && renderedIds && buildSectionNodes(pinned, delegatedIndex, renderedIds, pins, showDelegated),
    [pinned, delegatedIndex, renderedIds, pins, showDelegated],
  );
  const recentNodes = useMemo(
    () => delegatedIndex && renderedIds && buildSectionNodes(recent, delegatedIndex, renderedIds, pins, showDelegated),
    [recent, delegatedIndex, renderedIds, pins, showDelegated],
  );

  const startDrag = useCallback((row: SessionRow, event: PointerEvent<HTMLElement>) => {
    if (!event.isPrimary || event.button !== 0 || event.pointerType === 'touch' || gesture.current) return;
    const source = event.currentTarget;
    const list = source.closest<HTMLElement>('.sidebar-list');
    const bounds = source.closest('.session-entry')?.getBoundingClientRect();
    if (!list || !bounds) return;
    source.setPointerCapture(event.pointerId);
    gesture.current = {
      row, source, list, bounds, pointer: event.pointerId, moving: false,
      grabX: event.clientX - bounds.left, grabY: event.clientY - bounds.top,
      x: event.clientX, y: event.clientY,
    };
  }, []);

  const cancelDrag = useCallback(() => {
    const active = gesture.current;
    gesture.current = null;
    if (!active) return;
    if (active.source.hasPointerCapture(active.pointer)) active.source.releasePointerCapture(active.pointer);
    if (active.moving) {
      setDrag(undefined);
      setTarget(undefined);
    }
  }, []);

  function updateDrag(event: PointerEvent<HTMLElement>) {
    const active = gesture.current;
    if (!active || active.pointer !== event.pointerId) return;
    const pointerMove = event.type === 'pointermove';
    if (pointerMove && !active.moving) {
      if (Math.hypot(event.clientX - active.x, event.clientY - active.y) < 5) return;
      active.moving = true;
      suppressClick.current = true;
      setMoveError(undefined);
      setDrag(active);
    }
    active.x = event.clientX;
    active.y = event.clientY;
    if (pointerMove) return;
    cancelDrag();
    if (!active.moving || event.type !== 'pointerup') return;
    const project = destination(active);
    if (project) setProjectsCollapsed(false);
    if (project !== undefined) void onMoveSession(active.row.id, project).catch(error => {
      setMoveError(error instanceof Error ? error.message : 'Could not move session.');
    });
  }

  function dropTarget(project: string | null) {
    return {'data-session-destination': project ?? '', 'data-drop-target': target === project || undefined};
  }

  useEffect(() => {
    if (!searchFocusRequest) return;
    function focusSearch(retry: boolean) {
      const input = searchInput.current;
      if (!input) return;
      if (input.isConnected) {
        input.focus();
        input.select();
      } else if (retry) frame = requestAnimationFrame(() => focusSearch(false));
    }
    let frame = requestAnimationFrame(() => focusSearch(true));
    return () => cancelAnimationFrame(frame);
  }, [searchFocusRequest]);

  function retryNotice(message: string, label: string, retry?: () => void, variant?: 'secondary') {
    return <VStack gap={1} className="rail-caption">
      <Text type="supporting" role="alert">{message}</Text>
      {retry && <Button label={label} size="sm" variant={variant} onClick={retry} />}
    </VStack>;
  }

  function flatSessionRow(row: SessionRow) {
    const counts = showDelegated ? undefined : delegatedIndex?.countsByParent.get(row.id);
    const hasHiddenCount = delegatedIndex && counts && counts.total > 0;
    return <SessionEntry key={row.id} row={row} active={row.id === selection} pinned={pins?.has(row.id)}
      onSelect={onSelect} onPin={onPin} onAction={setAction} startDrag={startDrag} observe={observe} mobile={!!mobile}
      showDelegatedCaption={row.delegated === true}
      summaryCaption={hasHiddenCount ? formatDelegatedSummary(counts) : undefined}
      childUrgency={hasHiddenCount ? delegatedIndex.urgencyByParent.get(row.id) : undefined}
      disclosureOpen={false} />;
  }

  function sessionTreeNode(node: SessionTreeNode): ReactNode {
    const {row, depth, children, counts, childUrgency, isOrphan, isPinned} = node;
    const hasChildren = children.length > 0;
    const summary = counts.total > 0 ? formatDelegatedSummary(counts) : undefined;
    const open = hasChildren && isDelegatedExpanded(row.id, counts, delegatedExpanded, searching);
    const showDelegatedCaption = row.delegated === true && (isOrphan || isPinned);
    if (!hasChildren || !summary) {
      return <SessionEntry key={row.id} row={row} active={row.id === selection} pinned={pins?.has(row.id)}
        onSelect={onSelect} onPin={onPin} onAction={setAction} startDrag={startDrag} observe={observe} mobile={false}
        showDelegatedCaption={showDelegatedCaption}
        summaryCaption={summary}
        childUrgency={childUrgency}
        disclosureOpen={false} />;
    }
    const entry = <SessionEntry row={row} active={row.id === selection} pinned={pins?.has(row.id)}
      onSelect={onSelect} onPin={onPin} onAction={setAction} startDrag={startDrag} observe={observe} mobile={false}
      showDelegatedCaption={showDelegatedCaption}
      childUrgency={childUrgency}
      disclosureOpen={open} />;
    return (
      <VStack key={row.id} gap={0.5} className="delegated-group">
        {entry}
        <Button label={`${summary} for ${sessionTitle(row)}`} variant="ghost" size="sm"
          className="delegated-disclosure" aria-expanded={open} isDisabled={searching}
          icon={<Icon icon={open ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" aria-hidden />}
          onClick={() => toggleDelegated(row.id, !open)}>
          <Text type="supporting">{summary}</Text>
        </Button>
        {open && (
          <VStack gap={0.5} className="delegated-children" data-indented={depth < MAX_DELEGATED_DEPTH ? '' : undefined}>
            {children.map(sessionTreeNode)}
          </VStack>
        )}
      </VStack>
    );
  }

  function sessionGroup(label: 'Pinned' | 'Recents', rows: SessionRow[], nodes?: SessionTreeNode[]) {
    const acceptsDrop = label === 'Recents';
    const count = nodes ? nodes.length : rows.length;
    if (!count && !(acceptsDrop && drag?.row.project)) return null;
    return <section aria-label={label} className="rail-group" {...(acceptsDrop && dropTarget(null))}>
      <Text as="h2" type="supporting" className="rail-caption">{label}</Text>
      <VStack gap={0.5}>{nodes ? nodes.map(sessionTreeNode) : rows.map(flatSessionRow)}</VStack>
    </section>;
  }

  return (
    <VStack className="session-sidebar" data-mobile={mobile ? '' : undefined} role="navigation" aria-label="Sessions"
      height="100%" minHeight={0} padding={2} paddingBlockStart={3} gap={2}>
      <VStack gap={mobile ? 2 : 0.5} className="sidebar-top" paddingInline={1}>
        <HStack gap={2} vAlign="center">
          {mobile ? <img src="./icon-192.png" alt="" className="mobile-logo" /> : <i className="local-dot" aria-hidden />}
          <StackItem size="fill">
            {mobile ? <Text weight="semibold" type="large">Oh My GUI</Text> : <VStack gap={0}>
              <Text weight="semibold">{desktop ? 'This computer' : location.hostname.split('.')[0]}</Text>
              <Text type="supporting">{desktop ? 'Local workspace' : 'Remote workspace'}</Text>
            </VStack>}
          </StackItem>
          {onClose && <Button label="Close sessions" isIconOnly icon={<Icon icon="close" size="sm" />} variant="ghost" onClick={onClose} />}
        </HStack>
        <Button label="New session" variant="primary" className="new-session" size={mobile ? 'md' : 'sm'}
          aria-current={selection === null ? 'page' : undefined} icon={newSessionIcon} width="100%" onClick={() => onSelect(null)}>
          {mobile ? 'New session' : 'New'}
        </Button>
        <HStack as="label" className="session-search" vAlign="center" gap={2} paddingBlock={1} paddingInline={2}>
          <Icon icon="search" size="sm" color="secondary" aria-hidden />
          <input ref={searchInput} type="search" aria-label="Search sessions" placeholder={mobile ? 'Search sessions and projects' : 'Search'}
            value={search} onChange={event => onSearch(event.target.value)}
            onKeyDown={event => {
              if (event.nativeEvent.isComposing) return;
              if (event.key === 'Escape' && search) {
                event.preventDefault();
                event.stopPropagation();
                return onSearch('');
              }
              if (!searching || event.key !== 'Enter') return;
              const first = pinned[0] ?? projects.find(group => group.rows.length)?.rows[0] ?? recent[0];
              if (first) onSelect(first.id);
              else if (projects.length === 1) onNewInProject(projects[0]!.project);
            }} />
        </HStack>
        <Button label="Manage projects" tooltip="Manage projects" size="sm" variant="ghost"
          width="100%" className="sidebar-action" icon={<Icon icon={FolderIcon} size="sm" />}
          aria-haspopup="dialog" onClick={() => onOpenProjects(host)}>Projects</Button>
      </VStack>
      {drag && <SessionDragPill drag={drag} onTarget={setTarget} onCancel={cancelDrag} />}
      <SessionTimes enabled={!!mobile}>
      <section className="sidebar-list" aria-label="Session history" data-moving={drag ? '' : undefined}
        onPointerDownCapture={() => { suppressClick.current = false; }} onPointerMove={updateDrag}
        onPointerUp={updateDrag} onPointerCancel={updateDrag} onLostPointerCapture={updateDrag}
        onClickCapture={event => {
          if (suppressClick.current && event.detail) {
            event.preventDefault();
            event.stopPropagation();
          }
        }}>
        {moveError && <Text type="supporting" role="alert" className="rail-caption">{moveError}</Text>}
        {history.status === 'loading' && <Text type="supporting" role="status" className="rail-caption">Loading sessions…</Text>}
        {history.status === 'error' && retryNotice(`Could not refresh sessions. ${history.detail}`, 'Retry', onRetry, 'secondary')}
        {pinError && retryNotice(pinError, 'Retry pins', pins ? undefined : onRetryPins)}
        {projectListError && retryNotice('Could not list projects.', 'Retry listing projects', onRetryProjects)}
        {hasDelegated && <VStack className="rail-caption">
          <CheckboxInput size="sm" label="Show delegated sessions" value={showDelegated} onChange={onShowDelegated} />
        </VStack>}
        {sessionGroup('Pinned', pinned, pinnedNodes)}
        <section aria-label="Project sessions" className="rail-group">
          <HStack gap={0} vAlign="center" className="sidebar-project-actions">
            <StackItem size="fill">
              <Text as="h2" type="supporting">
                <Button label="Projects" variant="ghost" size="sm" aria-expanded={showProjects}
                  isDisabled={searching} onClick={() => setProjectsCollapsed(value => !value)}
                  endContent={<Icon icon={showProjects ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" />}>
                  <Text type="supporting">Projects</Text>
                </Button>
              </Text>
            </StackItem>
            {desktop && <Button label="New project" isIconOnly icon={newSessionIcon} size="sm" variant="ghost"
              tooltip={projectShortcutHint()} onClick={() => { setProjectsCollapsed(false); onNewProject(host); }} />}
          </HStack>
          {showProjects && projects.map(({project, rows, active, open, activity}) => {
            const isPinned = projectPins?.has(project);
            const create = () => onNewInProject(project);
            const newSession = rowAction('New session in project', project, newSessionIcon, create);
            const status = activity ?? (isPinned ? 'Pinned' : undefined);
            return (
              <section key={project} className="project-group" aria-label={project} {...dropTarget(project)}>
                <SidebarRow label={project} kind="Project" status={status} active={active && (!open || !rows.length)} observe={observe}
                  expanded={rows.length ? open : undefined} isDisabled={searching && rows.length > 0}
                  onClick={rows.length ? () => onSetProjectExpanded(project, !open) : create}
                  pinned={isPinned} onPin={() => onPinProject(project, !isPinned)} onAction={kind => setAction({kind, project})}
                  trailing={mobile && newSession}
                  actions={<>
                    {!mobile && newSession}
                    {rowAction('Project notes', project, <Icon icon={NotebookPen} size="xsm" />, () => setProjectNotes(project))}
                  </>}>
                  <HStack gap={1} vAlign="center" className="row-label">
                    <Icon icon={!rows.length ? PlusIcon : open ? 'chevronDown' : 'chevronRight'} size="xsm" color="secondary" aria-hidden />
                    <Icon icon={FolderIcon} size="sm" color="secondary" aria-hidden />
                    <StackItem size="fill"><Text weight={active ? 'semibold' : undefined} maxLines={1} hasTruncateTooltip={!status}>{project}</Text></StackItem>
                  </HStack>
                </SidebarRow>
                {open && <VStack gap={0.5} className="project-sessions">{delegatedIndex && renderedIds
                  ? buildSectionNodes(rows, delegatedIndex, renderedIds, pins, showDelegated).map(sessionTreeNode)
                  : rows.map(flatSessionRow)
                }</VStack>}
              </section>
            );
          })}
        </section>
        {sessionGroup('Recents', recent, recentNodes)}
        {history.status === 'ready' && pinned.length === 0 && projects.length === 0 && recent.length === 0 && (
          <Text type="supporting" className="rail-caption">{searching ? 'No matching sessions' : 'No sessions yet'}</Text>
        )}
      </section>
      </SessionTimes>
      {action && 'row' in action && <SessionActionDialog action={action} onChanged={onSessionChanged} onClose={closeAction} />}
      {action && 'project' in action && <ProjectActionDialog action={action} onChanged={onProjectChanged} onClose={closeAction} />}
      {projectNotes && <Dialog aria-label="Project notes" isOpen purpose="required" width="min(90vw, 42rem)"
        onOpenChange={open => { if (!open) setProjectNotes(undefined); }}>
        <DialogHeader title="Project notes" />
        <NotesPanel project={projectNotes} onClose={() => setProjectNotes(undefined)} />
      </Dialog>}
      <SidebarTools host={host} mobile={mobile} onOpenPage={openPage} />
    </VStack>
  );
});

const SidebarTools = memo(function SidebarTools({host, mobile, onOpenPage: openPage}: Pick<SidebarProps, 'host' | 'mobile' | 'onOpenPage'>) {
  const {UsageSummary, UpdatesButton} = useSlots();
  function onOpenPage(page: SidebarPage, selection?: UsageSelection) {
    openPage(page, selection, host ?? null);
  }
  return (
    <VStack as="section" gap={mobile ? 0 : 0.5} className="sidebar-tools" aria-label="Workspace tools" paddingBlockStart={2}>
      {mobile ? <>
        <Button label="Inbox" variant="ghost" icon={<Icon icon="checkDouble" />} aria-haspopup="dialog"
          endContent={mobile.waiting ? <Badge label={mobile.waiting} /> : undefined} onClick={mobile.onInbox} />
        <UsageSummary compact onOpen={() => onOpenPage('Usage')} />
        <HStack vAlign="center" hAlign="between" gap={2}>
          <Button label="Settings" isIconOnly variant="ghost" icon={<Icon icon={Settings2} />} onClick={() => onOpenPage('Settings')} />
          <MobileHost />
        </HStack>
      </> : <>
        <UsageSummary onOpen={selection => onOpenPage('Usage', selection)} />
        <Divider />
        <UpdatesButton onOpen={() => onOpenPage('Updates')} />
        <Button label="Configs" size="sm" variant="ghost" icon={<Icon icon={SlidersHorizontal} color="secondary" />} onClick={() => onOpenPage('Configs')} />
        <Button label="Settings" size="sm" variant="ghost" icon={<Icon icon={Settings2} color="secondary" />} onClick={() => onOpenPage('Settings')} />
      </>}
    </VStack>
  );
});
