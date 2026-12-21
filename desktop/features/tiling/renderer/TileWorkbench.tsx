import {client} from './client';
import {newUserTile, type UserTileDef, type UnavailableUserTile, parseUserTileInstance, type UserTileInstance} from '../../user-tiles/shared/api';
import {Activity, createContext, useContext, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {extensionRegistry} from '../../extensions/shared/api';
import type {CSSProperties, DragEvent as ReactDragEvent, KeyboardEvent, PointerEvent, ReactNode, RefObject} from 'react';
import {createPortal} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader, TileDialogHost} from '../../../ui/TileDialog';
import {Icon, type IconName} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Switch} from '@astryxdesign/core/Switch';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {useSlots} from './slots';
import {DetachedTile, useDetachedTiles} from './detach';
import {observeResize} from '../../../ui/sharedResizeObserver';
import {appendMount} from '../../../ui/resizeOwners';
import {isMobileBrowser} from '../../../ui/responsive';
import {formatShortcut, KEYMAP, matchShortcut, zoomDirection, type LayoutShortcutId, type WorkspaceShortcutId} from '../../../ui/keymap';
import {CommandPicker, TileGroups, SwitchTileButton, type PickerAction} from './CommandPicker';
import {builtinTiles, builtinKind, nextBuiltinInstance, isBuiltinInstance, type BuiltinInstance, isBuiltinTile, isCoreTile, type BuiltinTile, type CoreTile, type LayoutState, type TileMinimum, type Pane, type Split, type Tile, type Tree} from '../shared/api';
import {MAX_LAYOUT_TILES, MAX_RATIO, MIN_RATIO, validMinimum} from '../shared/layout';
import {tileCategory, tileMetadata, describeTile, tileScope, type TileIcon} from './catalog';
import {adjacentPaneInDirection, minimumExtent, reducer, revealTileAction, tileChoices, visibleTiles, type LayoutAction, type LayoutSnapshot, type PaneDirection} from './model';
import {useLayout} from './useLayout';
import {bindZoomKeys, zoomTile} from '../../../ui/tileZoom';
import './tiling.css';

type GlyphName = TileIcon | 'plus' | 'maximize' | 'restore' | 'lock';
const paneMinPixels = 50;
const gripProximity = 24;

type Dispatch = (action: LayoutAction) => void;
type Zone = Extract<LayoutAction, {type: 'move'}>['zone'];
type Dragged = {pane: string; tile: Tile | null};
type DropTarget = {pane: string; zone: Zone; before?: Tile};
type PickerLocation = {source?: Tile; root?: HTMLElement};
type PickerRequest = PickerLocation & {origin: Tile; kind: 'commands' | 'catalog'};
const noPanes: readonly Pane[] = [];
const hideOpenKey = 'omgui.tiling.hideOpen';

function readHideOpen() {
  try { return window.localStorage.getItem(hideOpenKey) === 'true'; }
  catch { return false; }
}

export type TileAuthorStart = {mode: 'create'} | {mode: 'edit'; id: string};
type CatalogStatus = 'loading' | 'ready' | 'error';
type AuthorControls = {
  status: CatalogStatus;
  open: (initial?: TileAuthorStart, host?: HTMLElement | null) => void;
  retry: () => void;
};
type TileChoice = {key: string; label: string; icon: GlyphName; value: Tile | UserTileDef; switchTo?: PickerAction['switchTo']};

function makeTile(choice: TileChoice): Tile {
  return typeof choice.value === 'string' ? choice.value : newUserTile(choice.value.id);
}

function panesIn(tree: Tree, result: Pane[] = []): Pane[] {
  if (tree.type === 'pane') result.push(tree);
  else {
    panesIn(tree.first, result);
    panesIn(tree.second, result);
  }
  return result;
}

function Glyph({name}: {name: GlyphName}) {
  const path = name === 'plus' ? 'M8 3v10M3 8h10'
    : name === 'maximize' ? 'M9 2h5v5m0-5L9 7M7 14H2V9m0 5 5-5'
    : name === 'restore' ? 'M14 2 9 7m0-5v5h5M2 14l5-5M2 9h5v5'
    : name === 'chat' ? 'm8 2 1.4 4.6L14 8l-4.6 1.4L8 14 6.6 9.4 2 8l4.6-1.4L8 2Z'
    : name === 'lock' ? 'M5 7V5a3 3 0 0 1 6 0v2M3 7h10v7H3z'
    : name === 'folder' ? 'M2 4h4l1.5 2H14v7H2z'
    : name === 'notes' ? 'M3 2h7l3 3v9H3zM10 2v4h3M5.5 8h5M5.5 11h5'
    : name === 'script' ? 'M6 4 2 8l4 4m4-8 4 4-4 4' : undefined;
  if (path) return <svg data-omgui-icon={name === 'restore' ? 'minimize' : name === 'script' ? 'file-code' : name === 'notes' ? 'file-text' : name}
    viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round"><path d={path} /></svg>;
  return <Icon icon={name as IconName} size="sm" aria-hidden="true" />;
}

function IconButton({label, icon, onClick, popover, disabled, draggable, onDragStart, onDragEnd}: {
  label: string;
  icon: GlyphName;
  onClick?: () => void;
  popover?: string;
  disabled?: boolean;
  draggable?: boolean;
  onDragStart?: (event: ReactDragEvent<HTMLButtonElement>) => void;
  onDragEnd?: () => void;
}) {
  return <button type="button" className="tile-icon" aria-label={label} title={label} aria-haspopup={popover ? 'dialog' : undefined}
    onClick={onClick} popoverTarget={popover} disabled={disabled} draggable={draggable}
    onDragStart={onDragStart} onDragEnd={onDragEnd}><Glyph name={icon} /></button>;
}

const tabId = (tile: Tile) => `workbench-tab-${tile}`;
const panelId = (tile: Tile) => `workbench-panel-${tile}`;
const messageSelector = 'textarea[aria-label="Message"]';

function refocusTab() {
  requestAnimationFrame(() => {
    document.querySelector<HTMLElement>('[data-pane][data-focused="true"] [role="tab"][aria-selected="true"]')?.focus();
  });
}

const MenuQuery = createContext<readonly string[]>([]);

function resetMenuScroll(event: React.ToggleEvent<HTMLElement>) {
  if (event.newState === 'closed') event.currentTarget.scrollTop = 0;
}

function MenuContents({filter, children}: {filter?: ReactNode; children: ReactNode}) {
  const [query, setQuery] = useState('');
  const search = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    search.current?.focus({preventScroll: true});
  }, []);
  const terms = useMemo(() => query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean), [query]);
  function navigate(event: KeyboardEvent<HTMLElement>) {
    if (event.defaultPrevented || event.nativeEvent.isComposing || event.ctrlKey || event.altKey || event.metaKey) return;
    const root = event.currentTarget;
    const input = root.querySelector('input');
    if (event.key === 'Escape' && query) {
      event.preventDefault();
      setQuery('');
      input?.focus();
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key)) return;
    const buttons = Array.from(root.querySelectorAll<HTMLButtonElement>('.tile-menu-item:enabled'))
      .filter(button => button.getClientRects().length);
    const index = buttons.findIndex(button => button === event.target);
    if (event.key === 'Enter') {
      if (event.target !== input || !terms.length) return;
      event.preventDefault();
      buttons[0]?.click();
    } else {
      event.preventDefault();
      const next = event.key === 'ArrowDown' ? index + 1 : index < 0 ? buttons.length - 1 : index - 1;
      (buttons[next] ?? input)?.focus();
    }
  }

  return <VStack gap={0} className="tile-menu-content" onKeyDown={navigate} data-filtering={terms.length || undefined}>
    <HStack className="tile-menu-search" vAlign="center" gap={2} padding={1} wrap="wrap">
      <VStack style={{flex: '1 1 15ch', minWidth: 0}}>
        <TextInput ref={search} label="Search menu" isLabelHidden startIcon="search" size="sm" width="100%" hasClear
          autoComplete="off" hasSpellCheck={false} placeholder="Search menu…" value={query} onChange={setQuery} />
      </VStack>
      {filter && <VStack style={{flexShrink: 0}}>{filter}</VStack>}
    </HStack>
    <MenuQuery.Provider value={terms}>{children}</MenuQuery.Provider>
    {terms.length > 0 && <Text className="tile-menu-empty" role="status" color="secondary">No matches</Text>}
  </VStack>;
}

function MenuItem({label, icon, tile, disabled, switchTo, onClick}: {
  label: string; icon?: GlyphName; tile?: Tile | UserTileDef; switchTo?: PickerAction['switchTo']; disabled?: boolean; onClick: () => void;
}) {
  const terms = useContext(MenuQuery);
  const scope = tileScope(tile);
  const text = (label + ' ' + (scope ?? '')).toLocaleLowerCase();
  if (terms.length && !terms.every(term => text.includes(term))) return null;
  const item = <Button className="tile-menu-item" size="sm" variant="ghost" width="100%" label={label}
    icon={icon && <Glyph name={icon} />} isDisabled={disabled} onClick={onClick} aria-description={scope} />;
  if (!switchTo) return item;
  return <HStack gap={1} vAlign="center" width="100%">
    {item}
    <SwitchTileButton title={switchTo.title}
      onClick={event => {
        event.currentTarget.closest<HTMLElement>('[popover]')?.hidePopover();
        switchTo.run();
      }} />
  </HStack>;
}

function AuthorMenuItems({status, onOpen, onRetry}: {
  status: CatalogStatus; onOpen: AuthorControls['open']; onRetry: () => void;
}) {
  return <>
    {status === 'error' && <MenuItem label="Retry loading user tiles" onClick={onRetry} />}
    <MenuItem label="Create tile" icon="plus" onClick={() => onOpen({mode: 'create'})} />
    <MenuItem label="Manage tiles" icon="script" onClick={() => onOpen()} />
  </>;
}

function TileMenuChoices({choices, render, grouped = true}: {
  choices: readonly TileChoice[]; render: (choice: TileChoice) => ReactNode; grouped?: boolean;
}) {
  const terms = useContext(MenuQuery);
  if (!grouped) return <>{choices.map(render)}</>;
  return <TileGroups items={choices} category={choice => tileCategory(choice.value)} filtering={!!terms.length} render={render} />;
}

function AddMenu({id, pane, filter, available, reveal, hidden, canAdd, titleFor, dispatch, retry}: {
  id: string; pane: Pane; filter: ReactNode; available: readonly TileChoice[]; reveal: readonly TileChoice[]; hidden: readonly Pane[];
  canAdd: boolean; titleFor: (tile: Tile) => string; dispatch: Dispatch; retry?: () => void;
}) {
  const popover = useRef<HTMLElement>(null);
  const [isOpen, setOpen] = useState(false);
  const hiddenChoices = isOpen ? hidden.map(other => ({id: other.id, active: other.active, title: titleFor(other.active)}))
    .sort((a, b) => a.title.localeCompare(b.title)) : [];
  function open(choice: TileChoice) {
    popover.current?.hidePopover();
    dispatch({type: 'open', pane: pane.id, tile: makeTile(choice)});
    refocusTab();
  }
  return <section ref={popover} id={id} className="tile-popover" popover="auto" role="dialog" aria-label="Add tile"
    onBeforeToggle={resetMenuScroll} onToggle={event => setOpen(event.newState === 'open')}>
    {isOpen && <MenuContents filter={filter}>
      {retry && <MenuItem label="Retry loading user tiles" onClick={() => {
        popover.current?.hidePopover();
        retry();
        refocusTab();
      }} />}
      {!canAdd && <Text className="tile-menu-caption">Tile limit reached. Close a tile or replace it in Arrange layout.</Text>}
      <TileMenuChoices choices={[...(canAdd ? available : []), ...reveal].sort((a, b) => a.label.localeCompare(b.label))}
        render={choice => <MenuItem key={choice.key} label={choice.label} icon={choice.icon} tile={choice.value}
          switchTo={choice.switchTo} onClick={() => open(choice)} />} />
      {hidden.length > 0 && <Text className="tile-menu-caption">Hidden panes</Text>}
      {hiddenChoices.map(other => <MenuItem key={other.id} tile={other.active} label={`Restore ${other.title} pane`} onClick={() => {
        popover.current?.hidePopover();
        dispatch({type: 'restore', pane: other.id});
        refocusTab();
      }} />)}
    </MenuContents>}
  </section>;
}

type SplitZone = 'left' | 'right' | 'top' | 'bottom';
type Arrangement = SplitZone | 'add' | 'move' | 'replace' | 'swap' | 'restore';
type SplitRequest = {pane: string; side: SplitZone; nonce: number};

const splitCommandSides: Partial<Record<LayoutShortcutId, SplitZone>> = {
  'tile.split.left': 'left',
  'tile.split.right': 'right',
  'tile.split.up': 'top',
  'tile.split.down': 'bottom',
};

const focusCommandDirections: Partial<Record<LayoutShortcutId, PaneDirection>> = {
  'tile.focus.left': 'left',
  'tile.focus.right': 'right',
  'tile.focus.up': 'up',
  'tile.focus.down': 'down',
};

function showPanePopover(element: HTMLElement) {
  const invoker = element.closest('[data-pane]')?.querySelector<HTMLElement>(`.tile-bar [popovertarget="${element.id}"]`);
  const show = element.showPopover as (options?: {source?: HTMLElement}) => void;
  try {
    show.call(element, invoker ? {source: invoker} : undefined);
  } catch {
  }
}

function ArrangeMenu({id, pane, panes, filter, hideOpen, available, reveal, hidden, locked, canAdd, canSplit, canClose, windowLabel, maximizeLabel,
  dispatch, closeDetached, onClose, onWindow, onRequestReset, openTemplates, titleFor, choiceFor, author, editDefinition, splitRequest, takeSplitRequest}: {
  id: string; pane: Pane; panes: readonly Pane[]; filter: ReactNode; hideOpen: boolean; available: readonly TileChoice[]; reveal: readonly TileChoice[]; hidden: readonly Pane[];
  locked: boolean; canAdd: boolean; canSplit: boolean; canClose: boolean; windowLabel: string; maximizeLabel?: string; dispatch: Dispatch;
  closeDetached: (tile: Tile) => void; onClose: (tile: Tile) => void; onWindow: () => void; onRequestReset: () => void;
  openTemplates: () => void;
  titleFor: (tile: Tile) => string; choiceFor: (tile: Tile) => TileChoice; author: AuthorControls; editDefinition?: string;
  splitRequest?: SplitRequest;
  takeSplitRequest: (nonce: number) => boolean;
}) {
  const [mode, setMode] = useState<Arrangement | null>(null);
  const popover = useRef<HTMLElement>(null);
  const [isOpen, setOpen] = useState(false);
  useLayoutEffect(() => {
    if (!splitRequest || !takeSplitRequest(splitRequest.nonce) || locked || !canSplit) return;
    setMode(splitRequest.side);
    const element = popover.current;
    if (!element || element.matches(':popover-open')) return;
    showPanePopover(element);
  }, [canSplit, locked, splitRequest, takeSplitRequest]);

  function apply(action: LayoutAction) {
    popover.current?.hidePopover();
    dispatch(action);
    refocusTab();
  }

  const activeIndex = pane.tabs.indexOf(pane.active);
  const others = panes.filter(other => other.id !== pane.id);
  const splitting = mode === 'left' || mode === 'right' || mode === 'top' || mode === 'bottom';
  const selecting = splitting || mode === 'add' || mode === 'replace';
  const choices = mode === 'add' ? (canAdd ? [...available, ...reveal] : reveal)
    : mode === 'move' ? others.flatMap(other => other.tabs.map(choiceFor))
    : mode === 'replace' ? available
    : splitting ? [
      ...(canAdd ? available : []),
      ...(hideOpen ? [] : [...hidden, ...others, ...(pane.tabs.length > 1 ? [pane] : [])]).flatMap(other =>
        other.tabs.filter(tile => !canAdd || !isBuiltinInstance(tile)).map(choiceFor)),
    ] : [];
  function openAuthor(initial?: TileAuthorStart) {
    popover.current?.hidePopover();
    author.open(initial);
  }
  return <section ref={popover} id={id} className="tile-popover" popover="auto" role="dialog" aria-label="Arrange layout"
    onBeforeToggle={resetMenuScroll} onToggle={event => {
      setOpen(event.newState === 'open');
      if (event.newState === 'closed') setMode(null);
    }}>
    {isOpen && <MenuContents key={mode} filter={selecting && filter}>
      {locked ? <MenuItem label="Unlock layout" onClick={() => apply({type: 'lock'})} /> : mode === null ? <>
        <section className="tile-arrange-small">
          <MenuItem label="Add or reveal tile" disabled={!hideOpen && !(canAdd && available.length || reveal.length)} onClick={() => setMode('add')} />
          {pane.active !== 'blank' && <MenuItem label={windowLabel} onClick={() => {
            popover.current?.hidePopover();
            onWindow();
          }} />}
          {maximizeLabel && <MenuItem label={maximizeLabel} onClick={() => apply({type: 'maximize', pane: pane.id})} />}
          <MenuItem label={`Close ${titleFor(pane.active)}`} disabled={!canClose} onClick={() => {
            popover.current?.hidePopover();
            onClose(pane.active);
          }} />
        </section>
        <MenuItem label="Split horizontally" disabled={!canSplit} onClick={() => setMode('right')} />
        <MenuItem label="Split vertically" disabled={!canSplit} onClick={() => setMode('bottom')} />
        <MenuItem label="Move tile here" disabled={!others.length} onClick={() => setMode('move')} />
        {activeIndex > 0 && <MenuItem label="Move active tab earlier" onClick={() =>
          apply({type: 'move', pane: pane.id, tile: pane.active, zone: 'center', before: pane.tabs[activeIndex - 1]})} />}
        {activeIndex + 1 < pane.tabs.length && <MenuItem label="Move active tab later" onClick={() =>
          apply({type: 'move', pane: pane.id, tile: pane.active, zone: 'center', before: pane.tabs[activeIndex + 2]})} />}
        <MenuItem label="Replace tile" disabled={!hideOpen && !available.length && !hidden.length} onClick={() => setMode('replace')} />
        <MenuItem label="Swap pane" disabled={!others.length} onClick={() => setMode('swap')} />
        <MenuItem label="Hide pane" disabled={!others.length} onClick={() => apply({type: 'hide', pane: pane.id})} />
        {hidden.length > 0 && <MenuItem label="Restore hidden pane" onClick={() => setMode('restore')} />}
        <MenuItem label="Lock layout" onClick={() => apply({type: 'lock'})} />
        <MenuItem label="Layout templates" onClick={() => {
          popover.current?.hidePopover();
          openTemplates();
        }} />
        <MenuItem label="Reset layout" onClick={() => {
          popover.current?.hidePopover();
          onRequestReset();
        }} />
      </> : <>
        <MenuItem label="Back" icon="chevronLeft" onClick={() => setMode(null)} />
        <Text className="tile-menu-caption">{mode === 'restore' || mode === 'swap' ? 'Choose a pane' : 'Choose a tile'}</Text>
        {mode === 'restore' ? hidden.map(other => <MenuItem key={other.id} tile={other.active} label={`Restore ${titleFor(other.active)} pane`}
          onClick={() => apply({type: 'restore', pane: other.id})} />)
          : mode === 'swap' ? others.map(other => <MenuItem key={other.id} tile={other.active} label={`${titleFor(other.active)} pane`}
            onClick={() => apply({type: 'swap', pane: pane.id, target: other.id})} />)
          : <TileMenuChoices choices={choices} grouped={selecting} render={choice => {
            const label = typeof choice.value === 'string' && !isBuiltinInstance(choice.value) && mode !== 'add'
              ? `${mode === 'replace' ? 'Restore' : 'Move'} ${choice.label}` : choice.label;
            return <MenuItem key={choice.key} label={label} icon={choice.icon} tile={choice.value} switchTo={choice.switchTo} onClick={() => {
              const tile = makeTile(choice);
              if (mode === 'replace') {
                closeDetached(pane.active);
                apply({type: 'replace', pane: pane.id, tile});
              } else if (mode === 'add') {
                apply({type: 'open', pane: pane.id, tile});
              } else {
                apply({type: 'move', tile, pane: pane.id, zone: mode === 'move' ? 'center' : mode});
              }
            }} />;
          }} />}
      </>}
      {mode === null && <>
        {editDefinition !== undefined && <MenuItem label="Edit tile" onClick={() => openAuthor({mode: 'edit', id: editDefinition})} />}
        <AuthorMenuItems status={author.status} onOpen={openAuthor} onRetry={() => {
          popover.current?.hidePopover();
          author.retry();
          refocusTab();
        }} />
      </>}
    </MenuContents>}
  </section>;
}

function TileSlot({tile, mount, tabbed}: {tile: Tile; mount: HTMLElement; tabbed: boolean}) {
  const attach = useCallback((element: HTMLElement | null) => {
    if (!element) return;
    appendMount(element, mount);
    return () => { if (mount.parentNode === element) mount.remove(); };
  }, [mount]);
  return <section className="tile-viewport" ref={attach} id={panelId(tile)}
    role={tabbed ? 'tabpanel' : undefined} aria-labelledby={tabbed ? tabId(tile) : undefined} />;
}

function DetachedPlaceholder({tile, title, locked, tabbed, onShow, onReturn}: {
  tile: Tile; title: string; locked: boolean; tabbed: boolean; onShow: () => void; onReturn: () => void;
}) {
  return <VStack className="tile-placeholder" align="center" justify="center" gap={3} padding={3}
    id={panelId(tile)} role={tabbed ? 'tabpanel' : 'region'} aria-label={tabbed ? undefined : title}
    aria-labelledby={tabbed ? tabId(tile) : undefined}>
    <Icon icon="externalLink" size="md" aria-hidden="true" />
    <Text>{title} is in its own window</Text>
    <HStack wrap="wrap" justify="center" gap={2}>
      <Button label="Show window" size="sm" onClick={onShow} />
      {!locked && <Button label="Reattach here" size="sm" variant="primary" onClick={onReturn} />}
    </HStack>
  </VStack>;
}

function MinimumDialog({tile, title, host, saved, dispatch, close}: {
  tile: Tile; title: string; host?: HTMLElement; saved?: TileMinimum; dispatch: Dispatch; close: () => void;
}) {
  const [width, setWidth] = useState(saved?.width ? String(saved.width) : '');
  const [height, setHeight] = useState(saved?.height ? String(saved.height) : '');
  const valid = [width, height].every(text => /^\d*$/.test(text) && validMinimum(Number(text)));
  function apply() {
    if (!valid) return;
    dispatch({type: 'minimum', tile, size: {width: Number(width), height: Number(height)}});
    close();
  }
  return <Dialog isOpen host={host} aria-label="Minimum tile size" width="22rem" onOpenChange={open => { if (!open) close(); }}>
    <VStack gap={3}>
      <DialogHeader title={title + ' · Minimum size'} />
      <TextInput size="sm" controlClassName="tile-size-field" label="Minimum width (px)" htmlName="tileMinWidth" hasAutoFocus inputMode="numeric" placeholder="Auto" value={width} onChange={setWidth} onEnter={apply} />
      <TextInput size="sm" controlClassName="tile-size-field" label="Minimum height (px)" htmlName="tileMinHeight" inputMode="numeric" placeholder="Auto" value={height} onChange={setHeight} onEnter={apply} />
      {!valid && <Text role="alert">Use whole numbers from 0 to 65535.</Text>}
      <HStack gap={1} wrap="wrap" hAlign="end">
        <Button size="sm" label="Reset" variant="ghost" onClick={() => { setWidth(''); setHeight(''); }} />
        <Button size="sm" label="Cancel" variant="ghost" onClick={close} />
        <Button size="sm" label="Apply" variant="primary" isDisabled={!valid} onClick={apply} />
      </HStack>
    </VStack>
  </Dialog>;
}

function SplitView({split, minimums, locked, dispatch, children}: {
  minimums: LayoutState['minimums'];
  split: Split; locked: boolean; dispatch: Dispatch; children: [ReactNode, ReactNode];
}) {
  const drag = useRef<{
    pointer: number; handle: HTMLElement; tracks: CSSStyleDeclaration;
    origin: number; start: number; size: number; next?: number; frame?: number;
  }>(null);
  const row = split.axis === 'row';
  const divider = useRef<HTMLElement>(null);
  const [measured, setMeasured] = useState({size: 0, gap: 0});
  useLayoutEffect(() => {
    if (!minimums) return;
    const handle = divider.current!;
    const update = () => {
      const {size, gap} = dimensions(handle);
      setMeasured(prev => prev.size === size && prev.gap === gap ? prev : {size, gap});
    };
    const stopContainer = observeResize(handle.parentElement!, update);
    const stopHandle = observeResize(handle, update);
    return () => { stopContainer(); stopHandle(); };
  }, [row, minimums]);
  const firstMin = minimums ? minimumExtent(split.first, split.axis, minimums, measured.gap) : paneMinPixels;
  const secondMin = minimums ? minimumExtent(split.second, split.axis, minimums, measured.gap) : paneMinPixels;
  const ratio = minimums && measured.size ? clamp(split.ratio, measured.size) : split.ratio;
  const trackSizes = {'--tile-first': `${ratio}fr`, '--tile-second': `${1 - ratio}fr`} as CSSProperties;

  useLayoutEffect(() => () => finish(), [locked, row, ratio]);

  function dimensions(handle: HTMLElement) {
    const {width, height} = handle.parentElement!.getBoundingClientRect();
    const handleRect = handle.getBoundingClientRect();
    const firstRect = handle.previousElementSibling!.getBoundingClientRect();
    const size = Math.max(1, row ? width - handleRect.width : height - handleRect.height);
    const start = (row ? firstRect.width : firstRect.height) / size;
    return {size, start, gap: row ? handleRect.width : handleRect.height};
  }

  function clamp(next: number, size: number) {
    const floor = Math.max(MIN_RATIO, Math.min(.5, paneMinPixels / size));
    const total = firstMin + secondMin;
    const desired = total > size ? firstMin / total : Math.max(firstMin / size, Math.min(1 - secondMin / size, next));
    return Math.max(floor, Math.min(1 - floor, desired));
  }

  useLayoutEffect(() => {
    if (locked) return;
    const handle = divider.current!;
    const container = handle.parentElement!;
    function clear() {
      if (!handle.hasAttribute('data-near')) return;
      handle.removeAttribute('data-near');
      handle.style.removeProperty('--tile-grip-position');
    }
    function track(event: globalThis.PointerEvent) {
      const active = drag.current;
      if (active && active.pointer !== event.pointerId) return;
      if (!active && (event.buttons || event.pointerType === 'touch')) return clear();
      const rect = handle.getBoundingClientRect();
      const distance = row
        ? Math.max(rect.left - event.clientX, event.clientX - rect.right)
        : Math.max(rect.top - event.clientY, event.clientY - rect.bottom);
      if (!active && distance > gripProximity) return clear();
      const offset = row ? event.clientY - rect.top : event.clientX - rect.left;
      const length = row ? rect.height : rect.width;
      if (!length) return clear();
      handle.toggleAttribute('data-near', true);
      handle.style.setProperty('--tile-grip-position', `${100 * offset / length}%`);
    }
    container.addEventListener('pointermove', track, true);
    container.addEventListener('pointerleave', clear);
    container.addEventListener('pointercancel', clear);
    return () => {
      container.removeEventListener('pointermove', track, true);
      container.removeEventListener('pointerleave', clear);
      container.removeEventListener('pointercancel', clear);
      clear();
    };
  }, [locked, row]);

  function start(event: PointerEvent<HTMLElement>) {
    if (event.button !== 0 || drag.current) return;
    const handle = event.currentTarget;
    handle.setPointerCapture(event.pointerId);
    drag.current = {
      pointer: event.pointerId, handle, tracks: handle.parentElement!.style,
      origin: row ? event.clientX : event.clientY, ...dimensions(handle),
    };
  }
  function move(event: PointerEvent<HTMLElement>) {
    const active = drag.current;
    if (!active || active.pointer !== event.pointerId) return;
    const delta = (row ? event.clientX : event.clientY) - active.origin;
    if (!delta && active.next === undefined) return;
    active.next = clamp(active.start + delta / active.size, active.size);
    active.frame ??= requestAnimationFrame(() => {
      active.frame = undefined;
      const next = active.next!;
      active.tracks.setProperty('--tile-first-preview', `${next}fr`);
      active.tracks.setProperty('--tile-second-preview', `${1 - next}fr`);
      active.handle.setAttribute('aria-valuenow', String(Math.round(100 * next)));
      active.handle.dataset.resizing = 'true';
    });
  }
  function finish(event?: PointerEvent<HTMLElement>) {
    const active = drag.current;
    if (!active || (event && active.pointer !== event.pointerId)) return;
    drag.current = null;
    if (active.frame !== undefined) cancelAnimationFrame(active.frame);
    active.tracks.removeProperty('--tile-first-preview');
    active.tracks.removeProperty('--tile-second-preview');
    active.handle.setAttribute('aria-valuenow', String(Math.round(100 * ratio)));
    delete active.handle.dataset.resizing;
    if (event?.type === 'pointerup') {
      const delta = (row ? event.clientX : event.clientY) - active.origin;
      if (delta) dispatch({type: 'resize', split: split.id, ratio: clamp(active.start + delta / active.size, active.size)});
    } else if (active.handle.hasPointerCapture(active.pointer)) {
      active.handle.releasePointerCapture(active.pointer);
    }
  }
  function resizeKey(event: KeyboardEvent<HTMLElement>) {
    if (drag.current || event.ctrlKey || event.metaKey || event.altKey) return;
    const sign = event.key === (row ? 'ArrowLeft' : 'ArrowUp') ? -1
      : event.key === (row ? 'ArrowRight' : 'ArrowDown') ? 1 : 0;
    if (!sign && event.key !== 'Home' && event.key !== 'End') return;
    event.preventDefault();
    const {size, start: current} = dimensions(event.currentTarget);
    const next = sign ? current + sign * (event.shiftKey ? .1 : .05) : event.key === 'Home' ? MIN_RATIO : MAX_RATIO;
    dispatch({type: 'resize', split: split.id, ratio: clamp(next, size)});
  }

  return <section className="tile-split" data-split={split.id} data-axis={split.axis} style={trackSizes}>
    {children[0]}
    <section ref={divider} className="tile-separator" role="separator" aria-orientation={row ? 'vertical' : 'horizontal'}
      aria-label={row ? 'Resize side-by-side panes' : 'Resize stacked panes'} aria-disabled={locked || undefined}
      tabIndex={locked ? undefined : 0} aria-valuemin={MIN_RATIO * 100} aria-valuemax={MAX_RATIO * 100}
      aria-valuenow={Math.round(100 * ratio)}
      onPointerDown={locked ? undefined : start} onPointerMove={locked ? undefined : move}
      onPointerUp={finish} onPointerCancel={finish} onLostPointerCapture={finish}
      onKeyDown={locked ? undefined : resizeKey} />
    {children[1]}
  </section>;
}

function getDropTarget(pane: Pane, bounds: DOMRect, event: DragEvent, drag: Dragged): DropTarget | undefined {
  if (!drag.tile) return drag.pane === pane.id ? undefined : {pane: pane.id, zone: 'center'};
  const target = event.target as HTMLElement;
  if (target.closest('.tile-bar')) {
    const button = target.closest<HTMLElement>('[data-tab]');
    const over = button?.dataset.tab as Tile | undefined;
    if (over) {
      const bounds = button!.getBoundingClientRect();
      const before = event.clientX < bounds.left + bounds.width / 2 ? over : pane.tabs[pane.tabs.indexOf(over) + 1];
      return {pane: pane.id, zone: 'center', before};
    }
    return {pane: pane.id, zone: 'center'};
  }
  if (pane.id === drag.pane && pane.tabs.length === 1) return {pane: pane.id, zone: 'center'};
  const x = (event.clientX - bounds.left) / bounds.width;
  const y = (event.clientY - bounds.top) / bounds.height;
  const distance = Math.min(x, 1 - x, y, 1 - y);
  const zone = distance >= .25 ? 'center' : distance === x ? 'left' : distance === 1 - x ? 'right' : distance === y ? 'top' : 'bottom';
  return {pane: pane.id, zone};
}

export interface TileWorkbenchCommands {
  activeTileHost(): HTMLElement | null;
  openCommandPalette(owner: Document): void;
  instanceFor(kind: BuiltinTile): BuiltinInstance;
  tileHost(tile: BuiltinInstance): HTMLElement | null;
  openTile(tile: Tile, pane?: string): void;
  revealTile(tile: Tile, beside: Tile): boolean;
  closeTile(tile: Tile): void;
  focusTile(tile: Tile): boolean;
  closeActiveTile(): void;
  maximizeActivePane(): void;
  resetLayout(): void;
  runLayoutCommand(command: LayoutShortcutId): void;
  applyLayout(next: LayoutState): void;
  readonly visible: ReadonlySet<Tile>;
  readonly snapshot: LayoutSnapshot | undefined;
}

export type TileView = {instance: BuiltinInstance; host: HTMLElement; shown: boolean; detached: boolean};
type SharedSlotView = TileView & {visible: ReadonlySet<Tile>};
export type TileRenderers = {
  readonly [T in Exclude<CoreTile, 'blank'>]: (view: T extends 'chat' | 'session' ? SharedSlotView : TileView) => ReactNode;
} & {
  extensionTile(tile: string): ReactNode;
};

type WorkbenchProps = {
  tiles: TileRenderers;
  renderUserTile: (instance: UserTileInstance, definition: UserTileDef) => ReactNode;
  definitions: readonly UserTileDef[];
  unavailable: readonly UnavailableUserTile[];
  author: AuthorControls;
  compact: boolean;
  initialSessionReady: boolean;
  revealSidebarRequest?: number;
  dialogOpen?: boolean;
  workspaceDialogOpen: boolean;
  sessionsPicker?: RefObject<HTMLDialogElement | null>;
  runWorkspaceCommand: (command: WorkspaceShortcutId, host?: HTMLElement | null) => void;
  openTemplates: (host?: HTMLElement | null) => void;
  workspaceActions?: readonly PickerAction[];
  commandsRef?: RefObject<TileWorkbenchCommands | null>;
};

function sameVisibleOrder(previous: ReadonlySet<Tile>, next: ReadonlySet<Tile>) {
  if (previous === next) return true;
  if (previous.size !== next.size) return false;
  const order = previous.values();
  for (const tile of next) if (order.next().value !== tile) return false;
  return true;
}

const BuiltinTileContent = memo(function BuiltinTileContent({instance, host, tile, shown, visible, detached, tiles}: {
  instance: BuiltinInstance; host: HTMLElement;
  tile: Exclude<BuiltinTile, 'blank'>; shown: boolean; visible: ReadonlySet<Tile>; detached: boolean; tiles: TileRenderers;
}) {
  const lastVisible = useRef<ReactNode>(null);
  const {lifecycle} = tileMetadata(tile);
  const content = shown || lifecycle === 'own' || lifecycle === 'slots'
    ? isCoreTile(tile) ? tiles[tile]({instance, host, shown, visible, detached}) : tiles.extensionTile(tile)
    : lastVisible.current;
  useLayoutEffect(() => {
    if (shown) lastVisible.current = content;
  }, [shown, content]);
  return lifecycle === 'own' || lifecycle === 'retain' ? content : <Activity mode={shown ? 'visible' : 'hidden'}>{content}</Activity>;
}, (previous, next) => {
  if (previous.instance !== next.instance || previous.host !== next.host || previous.tile !== next.tile) return false;
  if (!previous.shown && !next.shown) return true;
  const renderer = isCoreTile(next.tile) ? next.tile : 'extensionTile';
  return previous.shown === next.shown && previous.detached === next.detached &&
    previous.tiles[renderer] === next.tiles[renderer] &&
    ((renderer !== 'chat' && renderer !== 'session') || sameVisibleOrder(previous.visible, next.visible));
});

export function TileWorkbench({tiles, renderUserTile, definitions, unavailable, author, compact, initialSessionReady,
  revealSidebarRequest, dialogOpen, workspaceDialogOpen, sessionsPicker, runWorkspaceCommand, workspaceActions,
  openTemplates, commandsRef}: WorkbenchProps) {
  const {UnavailableTile} = useSlots();
  const revision = useSyncExternalStore(extensionRegistry.subscribe, extensionRegistry.snapshot);
  const registeredTiles = useMemo(builtinTiles, [revision]);
  const {snapshot, dispatch, replaceLayout} = useLayout();
  const layout = snapshot?.layout;
  const workbench = useRef<HTMLElement>(null);
  const startupFocus = useRef<LayoutState | 'settled'>(undefined);
  const [picker, setPicker] = useState<PickerRequest>();
  const [hideOpen, setHideOpen] = useState(readHideOpen);
  const tileFilter = <Switch label="Hide open" size="sm" width="max-content" value={hideOpen} onChange={value => {
    setHideOpen(value);
    try { window.localStorage.setItem(hideOpenKey, String(value)); }
    catch {}
  }} />;
  const pickerDialog = useRef<HTMLDialogElement>(null);
  const restoreDetached = useCallback((tile: Tile) => {
    setPicker(current => current?.source === tile ? undefined : current);
    dispatch({type: 'open', tile});
  }, [dispatch]);
  const {windows, open, redock, focus: showWindow, closeAll} = useDetachedTiles(restoreDetached);
  const [mounts] = useState(() => new Map<Tile, HTMLElement>());
  function mountFor(tile: Tile) {
    const node = mounts.get(tile);
    if (node) return node;
    const mount = document.createElement('section');
    mount.className = 'tile-mount';
    mount.tabIndex = -1;
    bindZoomKeys(mount, direction => zoomTile(mount, direction));
    mounts.set(tile, mount);
    return mount;
  }
  const [visited, setVisited] = useState<ReadonlySet<BuiltinInstance>>(() => new Set());
  const drag = useRef<Dragged | null>(null);
  const [drop, setDrop] = useState<DropTarget>();
  const [detachError, setDetachError] = useState<Tile>();
  const [splitRequest, setSplitRequest] = useState<SplitRequest>();
  const lastSplitNonce = useRef(0);
  const [sizing, setSizing] = useState<Tile>();
  const [resetFrom, setResetFrom] = useState<string>();
  const cancelResetButton = useRef<HTMLButtonElement>(null);
  const lastRevealSidebar = useRef(0);

  useEffect(() => {
    if (resetFrom) cancelResetButton.current?.focus();
  }, [resetFrom]);

  const root = layout?.root;
  const allPanes = useMemo(() => root ? panesIn(root) : [], [root]);
  const hidden = layout?.hidden ?? noPanes;
  const {docked, placed, instanceIds, usedDefinitionIds} = useMemo(() => {
    const docked = allPanes.flatMap(pane => pane.tabs);
    const placed = new Set([...docked, ...windows.keys()]);
    for (const pane of hidden) for (const tile of pane.tabs) placed.add(tile);
    const instanceIds = new Map<UserTileInstance, string>();
    const usedDefinitionIds = new Set<string>();
    for (const tile of placed) {
      if (isBuiltinInstance(tile)) continue;
      const {definitionId} = parseUserTileInstance(tile)!;
      instanceIds.set(tile, definitionId);
      usedDefinitionIds.add(definitionId);
    }
    return {docked, placed, instanceIds, usedDefinitionIds};
  }, [allPanes, hidden, windows]);
  const definitionsById = useMemo(() => new Map(definitions.map(definition => [definition.id, definition])), [definitions]);
  const unavailableById = useMemo(() => new Map(unavailable.map(tile => [tile.id, tile])), [unavailable]);
  const titleFor = useCallback((tile: Tile) => {
    if (isBuiltinInstance(tile)) {
      const kind = builtinKind(tile)!;
      const number = tile === kind ? '' : ' ' + tile.slice(kind.length + 1);
      return tileMetadata(kind).title + number;
    }
    const id = instanceIds.get(tile)!;
    return definitionsById.get(id)?.title ?? unavailableById.get(id)?.title ?? id;
  }, [definitionsById, instanceIds, unavailableById]);
  const choiceFor = useCallback((tile: Tile): TileChoice => {
    return {key: tile, label: titleFor(tile), icon: isBuiltinInstance(tile) ? tileMetadata(builtinKind(tile)!).icon : 'script', value: tile};
  }, [titleFor]);
  const maximized = allPanes.find(pane => pane.id === layout?.maximized);
  const visible = useMemo(() => visibleTiles(allPanes, maximized, compact, windows.keys()),
    [allPanes, compact, maximized, windows]);

  useLayoutEffect(() => {
    const lists = workbench.current?.querySelectorAll<HTMLElement>('.tile-tabs');
    if (!lists) return;
    const cleanups = Array.from(lists, list => observeResize(list, () => {
      const group = list.querySelector<HTMLElement>('.tile-tab[aria-selected="true"]')?.parentElement;
      if (!group || list.scrollWidth <= list.clientWidth) return;
      const {left, right} = group.getBoundingClientRect();
      const bounds = list.getBoundingClientRect();
      if (left < bounds.left || right > bounds.right) list.scrollLeft += left - bounds.left - Math.max(0, (bounds.width - group.offsetWidth) / 2);
    }));
    return () => cleanups.forEach(stop => stop());
  }, [allPanes, compact, maximized]);

  const focus = layout?.focus;
  const locked = layout?.locked ?? false;
  useEffect(() => {
    if (sizing && (locked || compact || !allPanes.some(pane => pane.active === sizing))) setSizing(undefined);
  }, [allPanes, compact, locked, sizing]);
  useLayoutEffect(() => {
    const element = workbench.current!;
    function focusPane(event: Event) {
      startupFocus.current = 'settled';
      const pane = (event.target as Element).closest<HTMLElement>('[data-pane]')?.dataset.pane;
      if (pane && pane !== focus) dispatch({type: 'focus', pane});
    }
    element.addEventListener('pointerdown', focusPane, true);
    element.addEventListener('focusin', focusPane, true);
    return () => {
      element.removeEventListener('pointerdown', focusPane, true);
      element.removeEventListener('focusin', focusPane, true);
    };
  }, [dispatch, focus]);

  useLayoutEffect(() => {
    if (!layout || startupFocus.current === 'settled') return;
    startupFocus.current ??= layout;
    if (startupFocus.current !== layout || dialogOpen || document.activeElement !== document.body) {
      startupFocus.current = 'settled';
      return;
    }
    const tile = compact ? 'chat' : (maximized ?? allPanes.find(pane => pane.id === layout.focus)!).active;
    const editor = builtinKind(tile) === 'chat'
      ? document.getElementById(panelId(tile))?.querySelector<HTMLTextAreaElement>(messageSelector)
      : undefined;
    if (editor && !initialSessionReady) return;

    startupFocus.current = 'settled';
    if (isMobileBrowser(compact, client().host)) return;
    if (editor) editor.focus({preventScroll: true});
    else if (!compact) document.getElementById(tabId(tile))?.focus();
  }, [allPanes, compact, dialogOpen, initialSessionReady, layout, maximized]);

  useLayoutEffect(() => {
    if (locked || compact) return;
    const element = workbench.current!;
    function updateDrop(event: DragEvent) {
      const item = drag.current;
      if (!item) return;
      const slot = (event.target as Element).closest<HTMLElement>('[data-pane]');
      if (!slot) return;
      const pane = allPanes.find(candidate => candidate.id === slot.dataset.pane);
      if (!pane) return;
      const target = getDropTarget(pane, slot.getBoundingClientRect(), event, item);
      if (!target) {
        setDrop(undefined);
        return;
      }
      event.preventDefault();
      event.dataTransfer!.dropEffect = 'move';
      if (event.type === 'drop') {
        if (item.tile) dispatch({type: 'move', tile: item.tile, ...target});
        else dispatch({type: 'swap', pane: item.pane, target: pane.id});
        drag.current = null;
        setDrop(undefined);
        refocusTab();
      } else setDrop(old => old?.pane === target.pane && old.zone === target.zone && old.before === target.before ? old : target);
    }
    function leavePane(event: DragEvent) {
      if (!drag.current) return;
      const pane = (event.target as Element).closest<HTMLElement>('[data-pane]');
      const next = event.relatedTarget;
      if (pane && (!(next instanceof Node) || !pane.contains(next))) {
        setDrop(old => old?.pane === pane.dataset.pane ? undefined : old);
      }
    }
    element.addEventListener('dragover', updateDrop, true);
    element.addEventListener('drop', updateDrop, true);
    element.addEventListener('dragleave', leavePane, true);
    return () => {
      element.removeEventListener('dragover', updateDrop, true);
      element.removeEventListener('drop', updateDrop, true);
      element.removeEventListener('dragleave', leavePane, true);
    };
  }, [allPanes, compact, dispatch, locked]);

  useLayoutEffect(() => {
    for (const tile of mounts.keys()) if (!isBuiltinTile(tile) && !placed.has(tile) && !windows.has(tile)) mounts.delete(tile);
  }, [mounts, placed, windows]);

  useLayoutEffect(() => {
    const next = new Set(visited);
    for (const tile of visited) if (!isBuiltinTile(tile) && !placed.has(tile) && !visible.has(tile)) next.delete(tile);
    for (const tile of visible) if (isBuiltinInstance(tile)) next.add(tile);
    if (next.size !== visited.size || [...next].some(tile => !visited.has(tile))) setVisited(next);
  }, [placed, visible, visited]);

  useLayoutEffect(() => {
    for (const [tile, record] of windows) record.root.ownerDocument.title = `${titleFor(tile)} — Oh My GUI`;
  }, [titleFor, windows]);

  const canClose = layout ? allPanes.length > 1 || allPanes[0].tabs.length > 1 : false;
  const canAdd = placed.size < MAX_LAYOUT_TILES;
  const available = useMemo(() => {
    const list: TileChoice[] = [];
    for (const kind of registeredTiles) {
      if (kind === 'blank' || !isCoreTile(kind) && !extensionRegistry.isEnabled(extensionRegistry.tile(kind)!.owner)) continue;
      const tile = nextBuiltinInstance(kind, placed);
      if (!tile) continue;
      list.push({...choiceFor(tile), label: tileMetadata(kind).title});
    }
    if (author.status === 'ready') {
      for (const definition of definitions) {
        if (definition.multiple || !usedDefinitionIds.has(definition.id)) {
          list.push({key: `definition:${definition.id}`, label: definition.title, icon: 'script', value: definition});
        }
      }
    }
    return list;
  }, [author.status, choiceFor, definitions, placed, registeredTiles, usedDefinitionIds]);
  const canSplitPane = useCallback((pane: Pane) =>
    (canAdd && available.length > 0) || hidden.length > 0 || allPanes.length > 1 || pane.tabs.length > 1,
  [allPanes.length, available.length, canAdd, hidden.length]);
  const requestSplit = useCallback((pane: Pane, side: SplitZone) => {
    if (locked || !canSplitPane(pane)) return;
    setSplitRequest(current => ({pane: pane.id, side, nonce: (current?.nonce ?? 0) + 1}));
  }, [canSplitPane, locked]);
  const takeSplitRequest = useCallback((nonce: number) => {
    if (nonce === lastSplitNonce.current) return false;
    lastSplitNonce.current = nonce;
    return true;
  }, []);

  const toggleLock = useCallback(() => {
    dispatch({type: 'lock'});
  }, [dispatch]);

  useLayoutEffect(() => {
    if (!revealSidebarRequest || revealSidebarRequest === lastRevealSidebar.current) return;
    lastRevealSidebar.current = revealSidebarRequest;
    if (windows.has('sidebar')) showWindow('sidebar');
    else dispatch({type: 'open', tile: 'sidebar'});
  }, [revealSidebarRequest, dispatch, showWindow, windows]);

  const activeTileHost = useCallback(() => {
    for (const [tile, {root}] of windows) {
      if (root.ownerDocument.hasFocus()) return mounts.get(tile) ?? null;
    }
    const current = compact ? 'chat' : allPanes.find(pane => pane.id === focus)?.active;
    return current ? mounts.get(current) ?? null : null;
  }, [allPanes, compact, focus, mounts, windows]);

  const runWorkspaceAction = useCallback((command: WorkspaceShortcutId, source?: Tile) => {
    if (source && command === 'sidebar.search' && !windows.has('sidebar')) window.focus();
    runWorkspaceCommand(command, source ? mounts.get(source) : activeTileHost());
  }, [activeTileHost, mounts, runWorkspaceCommand, windows]);

  const handleLayoutCommand = useCallback((command: LayoutShortcutId) => {
    if (resetFrom) return;
    if (command === 'layout.lock.toggle') {
      toggleLock();
      return;
    }
    if (command === 'panel.agents') {
      if (windows.has('agents')) showWindow('agents');
      else if (layout && !compact) {
        dispatch({type: 'open', tile: 'agents'});
        requestAnimationFrame(() => document.getElementById(tabId('agents'))?.focus());
      }
      return;
    }
    if (!layout || compact) return;
    if (command === 'sidebar.toggle') {
      if (windows.has('sidebar')) {
        showWindow('sidebar');
        return;
      }
      const sidebarPane = allPanes.find(pane => pane.tabs.includes('sidebar'));
      const sidebarShownInline = Boolean(
        sidebarPane && sidebarPane.active === 'sidebar' && (!maximized || maximized.id === sidebarPane.id),
      );
      if (sidebarShownInline) {
        if (!locked && allPanes.length > 1) {
          dispatch({type: 'hide', pane: sidebarPane!.id});
          refocusTab();
        }
      } else {
        dispatch({type: 'open', tile: 'sidebar'});
      }
      return;
    }
    const splitSide = splitCommandSides[command];
    if (splitSide) {
      const focusedPane = allPanes.find(pane => pane.id === layout.focus);
      if (focusedPane) requestSplit(focusedPane, splitSide);
      return;
    }
    const focusDirection = focusCommandDirections[command];
    if (focusDirection) {
      const targetPane = adjacentPaneInDirection(maximized ?? layout.root, layout.focus, focusDirection);
      if (targetPane) {
        dispatch({type: 'focus', pane: targetPane});
        refocusTab();
      }
    }
  }, [allPanes, compact, dispatch, layout, locked, maximized, requestSplit, resetFrom, showWindow, toggleLock, windows]);

  useEffect(() => {
    function register(owner: Window, location: PickerLocation) {
      function onKeyDown(event: globalThis.KeyboardEvent) {
        const target = event.target as Element | null;
        const pane = target?.closest?.('.tile-toolbar')?.closest<HTMLElement>('.tile-pane');
        const tile = location.source && target?.closest?.('.detached-tile-header')
          ? location.source : pane?.dataset.activeTile as Tile | undefined;
        const mount = tile && mounts.get(tile);
        if (mount && mount.ownerDocument === owner.document && mount.isConnected) {
          const direction = zoomDirection(event);
          if (direction) {
            event.preventDefault();
            zoomTile(mount, direction);
            return;
          }
        }
        const match = matchShortcut(event, {
          platform: owner.navigator.platform, dialogOpen: !location.source && workspaceDialogOpen, workspacePage: (event.target as Element | null)?.closest?.('dialog[data-workspace-page]'),
          commandPalette: picker?.kind === 'commands' ? pickerDialog.current : undefined, sessionPicker: sessionsPicker?.current,
        });
        if (!match || match.scope === 'conversation') return;
        if (match.scope === 'workspace') {
          if (location.source && dialogOpen) return;
          event.preventDefault();
          runWorkspaceAction(match.id, location.source);
          return;
        }
        if ((!location.source && dialogOpen) || resetFrom) return;
        if (workspaceDialogOpen && (match.id === 'palette.toggle' || match.id === 'panel.catalog')) return;
        event.preventDefault();
        const origin = location.source ?? (compact ? 'chat' : allPanes.find(pane => pane.id === focus)?.active);
        if (!origin) return;
        if (match.id === 'palette.toggle') {
          if (picker?.kind === 'commands' && picker.origin === origin) {
            setPicker(undefined);
          } else {
            setPicker({...location, origin, kind: 'commands'});
          }
        } else if (match.id === 'panel.catalog') {
          setPicker({...location, origin, kind: 'catalog'});
        } else {
          handleLayoutCommand(match.id);
        }
      }
      owner.addEventListener('keydown', onKeyDown);
      return () => owner.removeEventListener('keydown', onKeyDown);
    }

    const cleanups = [register(window, {})];
    for (const [source, {popup, root}] of windows) cleanups.push(register(popup, {source, root}));
    return () => { for (const cleanup of cleanups) cleanup(); };
  }, [allPanes, compact, focus, dialogOpen, handleLayoutCommand, mounts, picker, resetFrom, runWorkspaceAction, sessionsPicker, windows, workspaceDialogOpen]);

  useLayoutEffect(() => {
    if (!commandsRef) return;
    commandsRef.current = {
      activeTileHost,
      openCommandPalette(owner) {
        if (dialogOpen || resetFrom) return;
        if (owner === document) {
          const origin = compact ? 'chat' : allPanes.find(pane => pane.id === focus)?.active;
          if (origin) setPicker({kind: 'commands', origin});
          return;
        }
        for (const [source, {root}] of windows) {
          if (root.ownerDocument === owner) {
            setPicker({kind: 'commands', source, root, origin: source});
            return;
          }
        }
      },
      instanceFor(kind) {
        const match = (tile: Tile): tile is BuiltinInstance => builtinKind(tile) === kind;
        return [...visible].find(match) ?? [...placed].find(match) ?? kind;
      },
      tileHost: tile => mounts.get(tile) ?? null,
      openTile(tile, pane) {
        if (windows.has(tile)) showWindow(tile);
        else dispatch({type: 'open', tile, pane});
      },
      revealTile(tile, beside) {
        if (windows.has(tile)) {
          showWindow(tile);
          return true;
        }
        if (!layout || compact) return false;
        const action = revealTileAction(layout, tile, beside);
        if (!allPanes.some(pane => pane.tabs.includes(tile)) && reducer(layout, action) === layout) return false;
        dispatch(action);
        return true;
      },
      closeTile(tile) {
        if (locked || !canClose) return;
        if (windows.has(tile)) redock(tile);
        dispatch({type: 'close', tile});
        refocusTab();
      },
      focusTile(tile) {
        if (windows.has(tile)) {
          showWindow(tile);
          return true;
        }
        const pane = allPanes.find(candidate => candidate.tabs.includes(tile));
        if (!pane) return false;
        dispatch({type: 'select', pane: pane.id, tile});
        return true;
      },
      closeActiveTile() {
        if (!layout || locked || !canClose) return;
        const pane = allPanes.find(candidate => candidate.id === layout.focus);
        if (!pane) return;
        if (windows.has(pane.active)) redock(pane.active);
        dispatch({type: 'close', tile: pane.active});
        refocusTab();
      },
      maximizeActivePane() {
        if (!layout || locked) return;
        if (allPanes.length > 1 || layout.maximized) {
          dispatch({type: 'maximize', pane: layout.focus});
          refocusTab();
        }
      },
      resetLayout() {
        if (locked) return;
        closeAll();
        setDetachError(undefined);
        dispatch({type: 'reset'});
      },
      runLayoutCommand: handleLayoutCommand,
      applyLayout(next) {
        closeAll();
        setDetachError(undefined);
        replaceLayout(next);
      },
      snapshot, visible,
    };
    return () => { commandsRef.current = null; };
  }, [activeTileHost, allPanes, canClose, closeAll, commandsRef, compact, focus, dialogOpen, dispatch, handleLayoutCommand, layout, locked, placed, redock, replaceLayout, resetFrom, showWindow, snapshot, visible, windows]);

  if (!layout) return <section className="tile-workbench" ref={workbench} aria-label="Tile workspace" aria-busy="true" />;

  function cancelReset(arrangeId: string) {
    const closingFocus = document.activeElement;
    setResetFrom(undefined);
    requestAnimationFrame(() => {
      const active = document.activeElement;
      if (active !== document.body && active !== closingFocus) return;
      workbench.current?.querySelector<HTMLButtonElement>(`button[popovertarget="${CSS.escape(arrangeId)}"]`)?.focus();
    });
  }
  function confirmReset() {
    setResetFrom(undefined);
    closeAll();
    setDetachError(undefined);
    dispatch({type: 'reset'});
    requestAnimationFrame(() => document.getElementById(tabId('chat'))?.focus());
  }
  function closeDetached(tile: Tile) {
    if (windows.has(tile)) redock(tile);
  }
  function closeTile(tile: Tile) {
    closeDetached(tile);
    dispatch({type: 'close', tile});
    if ((tile === 'files' || tile === 'terminal') && placed.has('chat')
      && !docked.some(other => other !== tile && builtinKind(other) === tile)
      && allPanes.some(pane => pane.active === tile)) {
      dispatch({type: 'open', tile: 'chat'});
      requestAnimationFrame(() => workbench.current?.querySelector<HTMLTextAreaElement>(messageSelector)?.focus());
      return;
    }
    refocusTab();
  }
  function finishDrag() {
    drag.current = null;
    setDrop(undefined);
  }
  function startDrag(event: ReactDragEvent<HTMLButtonElement>, pane: string, tile: Tile | null) {
    drag.current = {pane, tile};
    event.dataTransfer.effectAllowed = 'move';
    event.dataTransfer.setData('application/x-omgui-tile', tile ?? pane);
  }
  function selectWithKey(event: KeyboardEvent<HTMLButtonElement>, pane: Pane, index: number) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === 'Delete' && canClose && !locked) {
      event.preventDefault();
      closeTile(pane.tabs[index]);
      return;
    }
    const count = pane.tabs.length;
    const next = event.key === 'ArrowLeft' ? (index + count - 1) % count
      : event.key === 'ArrowRight' ? (index + 1) % count
      : event.key === 'Home' ? 0 : event.key === 'End' ? count - 1 : undefined;
    if (next === undefined) return;
    event.preventDefault();
    const tile = pane.tabs[next];
    dispatch({type: 'select', pane: pane.id, tile});
    document.getElementById(tabId(tile))?.focus();
  }
  function body(tile: Tile) {
    return windows.has(tile)
      ? <DetachedPlaceholder tile={tile} title={titleFor(tile)} locked={locked} tabbed={!compact}
        onShow={() => showWindow(tile)} onReturn={() => redock(tile)} />
      : <TileSlot tile={tile} mount={mountFor(tile)} tabbed={!compact} />;
  }
  function userBody(tile: UserTileInstance) {
    const id = instanceIds.get(tile)!;
    const definition = definitionsById.get(id);
    if (author.status === 'ready' && definition) return renderUserTile(tile, definition);
    const last = !canClose && allPanes[0].active === tile;
    return <UnavailableTile id={id} missing={unavailableById.get(id)} status={author.status} last={last} retry={author.retry}
      manage={() => author.open(undefined, mounts.get(tile))} remove={locked ? undefined : () => {
        if (last) {
          closeDetached(tile);
          dispatch({type: 'replace', pane: allPanes[0].id, tile: 'chat'});
          refocusTab();
        } else closeTile(tile);
      }} />;
  }
  function switchTo(tile: Tile) {
    if (windows.has(tile)) showWindow(tile);
    else {
      dispatch({type: 'open', tile});
      window.focus();
      refocusTab();
    }
  }

  function addChoices(origin: Tile, hide: boolean): TileChoice[] {
    return tileChoices(available, placed, origin, hide).map(({choice, target}) => {
      if (!target) return choice;
      return {...choice, switchTo: {title: titleFor(target), run: () => switchTo(target)}};
    });
  }

  function renderGrid(tree: Tree): ReactNode {
    if (tree.type === 'split') return <SplitView key={tree.id} split={tree} minimums={layout?.minimums} dispatch={dispatch} locked={locked}>
      {renderGrid(tree.first)}{renderGrid(tree.second)}
    </SplitView>;
    const pane = tree;
    const addId = `workbench-add-${pane.id}`;
    const arrangeId = `workbench-arrange-${pane.id}`;
    const canSplit = canSplitPane(pane);
    const isDetached = windows.has(pane.active);
    const windowLabel = isDetached ? 'Reattach here' : 'Open in a window';
    const maximizeLabel = allPanes.length > 1 || maximized ? (maximized ? 'Restore pane' : 'Maximize pane') : undefined;
    const additions = addChoices(pane.active, hideOpen);
    const reveal = hideOpen ? [] : docked.filter(tile => tile !== pane.active && (!canAdd ||
      !isBuiltinInstance(tile) && !definitionsById.get(instanceIds.get(tile)!)?.multiple)).map(tile => {
      const choice = choiceFor(tile);
      if (!isBuiltinInstance(tile)) choice.label = `Reveal ${choice.label}`;
      return choice;
    });
    const editDefinition = !isBuiltinInstance(pane.active) && author.status === 'ready'
      ? definitionsById.get(instanceIds.get(pane.active)!)?.id : undefined;
    function toggleWindow() {
      if (isDetached) redock(pane.active);
      else setDetachError(open(pane.active, titleFor(pane.active)) ? undefined : pane.active);
    }
    const paneAuthor: AuthorControls = {...author, open: initial => author.open(initial, mounts.get(pane.active))};
    const paneDrop = drop?.pane === pane.id ? drop : undefined;
    return <section key={pane.id} className="tile-pane" data-pane={pane.id} data-active-tile={pane.active}
      data-focused={pane.id === focus} data-drop={paneDrop?.before ? undefined : paneDrop?.zone}>
      <header className="tile-toolbar">
        <section className="tile-bar">
          <IconButton label="Arrange layout" icon={locked ? 'lock' : 'drag'} popover={arrangeId}
            draggable={!locked && !maximized && allPanes.length > 1} onDragStart={event => startDrag(event, pane.id, null)} onDragEnd={finishDrag} />
          <section className="tile-tabs" role="tablist" aria-label={`${titleFor(pane.active)} pane tiles`} onWheel={event => {
            if (Math.abs(event.deltaY) > Math.abs(event.deltaX) && event.currentTarget.scrollWidth > event.currentTarget.clientWidth) {
              event.currentTarget.scrollLeft += event.deltaY * (event.deltaMode === 1 ? 16 : 1);
            }
          }}>
            {pane.tabs.map((tile, index) => <section className="tile-tab-group" key={tile} role="presentation" data-tab={tile}
              data-insert-before={paneDrop?.before === tile || undefined}>
              <button type="button" className="tile-tab" id={tabId(tile)} role="tab" aria-selected={pane.active === tile}
                data-tile={tile} aria-controls={panelId(tile)} tabIndex={pane.active === tile ? 0 : -1}
                draggable={!locked} onDragStart={event => startDrag(event, pane.id, tile)} onDragEnd={finishDrag}
                onClick={() => dispatch({type: 'select', pane: pane.id, tile})} onKeyDown={event => selectWithKey(event, pane, index)}>
                <Glyph name={isBuiltinInstance(tile) ? tileMetadata(builtinKind(tile)!).icon : 'script'} />
                <span className="tile-tab-title" title={titleFor(tile)}>{titleFor(tile)}</span>
              </button>
              {!locked && <IconButton label={`Close ${titleFor(tile)}`} icon="close" disabled={!canClose} onClick={() => closeTile(tile)} />}
            </section>)}
          </section>
          {!locked && <section className="tile-actions" aria-label="Pane controls">
            <IconButton label="Add tile" icon="plus" popover={addId} />
            {pane.active !== 'blank' && <IconButton label={windowLabel} icon="externalLink" onClick={toggleWindow} />}
            {maximizeLabel && <IconButton label={maximizeLabel} icon={maximized ? 'restore' : 'maximize'} onClick={() => {
              dispatch({type: 'maximize', pane: pane.id});
              refocusTab();
            }} />}
          </section>}
        </section>
        <ArrangeMenu id={arrangeId} pane={pane} panes={allPanes} filter={tileFilter} hideOpen={hideOpen} available={additions} reveal={reveal} hidden={hidden}
          locked={locked} canAdd={canAdd} canSplit={canSplit} canClose={canClose} dispatch={dispatch} windowLabel={windowLabel} maximizeLabel={maximizeLabel}
          titleFor={titleFor} choiceFor={choiceFor} author={paneAuthor} editDefinition={editDefinition}
          openTemplates={() => openTemplates(mounts.get(pane.active))}
          splitRequest={splitRequest?.pane === pane.id ? splitRequest : undefined} takeSplitRequest={takeSplitRequest}
          closeDetached={closeDetached} onClose={closeTile} onWindow={toggleWindow} onRequestReset={() => setResetFrom(arrangeId)} />
        {!locked && <AddMenu id={addId} pane={pane} filter={tileFilter} available={additions} reveal={reveal} hidden={hideOpen ? noPanes : hidden} canAdd={canAdd}
          titleFor={titleFor} dispatch={dispatch} retry={author.status === 'error' ? author.retry : undefined} />}
      </header>
      {detachError === pane.active && <Text role="status" className="tile-error">Could not open {titleFor(pane.active)} in a window.</Text>}
      {body(pane.active)}
      {pane.tabs.filter(tile => tile !== pane.active).map(tile =>
        <section key={tile} hidden id={panelId(tile)} role="tabpanel" aria-labelledby={tabId(tile)} />)}
    </section>;
  }

  function pickerActions(request: PickerRequest, state: LayoutState): PickerAction[] {
    const {root, source} = request;
    const focusedPane = allPanes.find(pane => pane.id === state.focus)!;
    const sourcePane = allPanes.find(pane => pane.tabs.includes(request.origin)) ?? hidden.find(pane => pane.tabs.includes(request.origin));
    const pane = sourcePane || focusedPane;
    const host = mounts.get(request.origin);
    const actions: PickerAction[] = [];

    if (request.kind === 'commands') {
      const platform = root?.ownerDocument.defaultView?.navigator.platform ?? navigator.platform;
      for (const entry of KEYMAP) {
        const {id, label, scope} = entry;
        if (scope === 'conversation' || id === 'palette.toggle') continue;
        if (id === 'project.create' && client().host !== 'desktop') continue;
        if (scope === 'workspace') {
          actions.push({id, label, description: formatShortcut(entry.keys, platform), run: () => runWorkspaceAction(id, source)});
          continue;
        }
        const direction = focusCommandDirections[id];
        const isAvailable = id === 'panel.catalog' || id === 'layout.lock.toggle'
          || id === 'panel.agents' && (windows.has('agents') || !compact && (docked.includes('agents') || !locked && (placed.has('agents') || canAdd)))
          || !compact && (id === 'sidebar.toggle' || !!splitCommandSides[id] && !locked && canSplitPane(focusedPane)
            || direction && adjacentPaneInDirection(maximized ?? state.root, focusedPane.id, direction));
        if (!isAvailable) continue;
        const shortcut = formatShortcut(entry.keys, platform);
        actions.push({id, label, description: id === 'panel.agents' ? describeTile('agents', shortcut) : shortcut, run: () => {
          if (id === 'panel.catalog') setPicker({...request, kind: 'catalog'});
          else {
            if (source && (splitCommandSides[id] || focusCommandDirections[id])) window.focus();
            handleLayoutCommand(id);
          }
        }});
      }
      for (const action of workspaceActions ?? []) actions.push({...action, run: () => action.run(host)});
      if (!locked && !compact) {
        if (canClose) {
          const tile = source ?? pane.active;
          actions.push({id: 'tile.close', label: `Close ${titleFor(tile)}`, run: () => {
            window.focus();
            closeTile(tile);
          }});
        }
        if (allPanes.includes(pane) && (allPanes.length > 1 || maximized)) {
          actions.push({id: 'tile.maximize', label: maximized === pane ? 'Restore pane' : 'Maximize pane', run: () => {
            window.focus();
            dispatch({type: 'maximize', pane: pane.id});
            refocusTab();
          }});
        }
        actions.push({id: 'layout.templates', label: 'Layout templates', description: 'New profile', run: () => openTemplates(host)});
        actions.push({id: 'layout.reset', label: 'Reset layout', run: () => {
          window.focus();
          setResetFrom(`workbench-arrange-${focusedPane.id}`);
        }});
      }
    }

    const commands = request.kind === 'commands';
    function addPlacedTile(tile: Tile, isHidden: boolean) {
      if (!commands && (hideOpen || tile === 'blank')) return;
      if (!locked && !compact && canAdd && (isBuiltinInstance(tile) ||
        definitionsById.get(instanceIds.get(tile)!)?.multiple)) return;
      const detached = windows.has(tile);
      if (!detached && (compact && tile !== 'chat' || isHidden && locked)) return;
      const title = titleFor(tile);
      actions.push({id: tile, category: tileCategory(tile), tileTitle: title, label: commands ? `Open ${title} tile` : title,
        description: describeTile(tile, detached ? 'Detached' : isHidden ? 'Hidden' : 'In layout'), run: () => {
        switchTo(tile);
      }});
    }
    for (const owner of allPanes) for (const tile of owner.tabs) addPlacedTile(tile, false);
    for (const owner of hidden) for (const tile of owner.tabs) addPlacedTile(tile, true);
    if (!locked && !compact && canAdd) for (const choice of addChoices(request.origin, !commands && hideOpen)) {
      actions.push({id: choice.key, category: tileCategory(choice.value), tileTitle: choice.label, switchTo: choice.switchTo, label: commands ? `Open ${choice.label} tile` : choice.label,
        description: describeTile(choice.value, 'Add tile'), run: () => {
        if (!allPanes.includes(pane)) dispatch({type: 'restore', pane: pane.id});
        dispatch({type: 'open', pane: pane.id, tile: makeTile(choice)});
        window.focus();
        refocusTab();
      }});
    }
    if (author.status === 'error') actions.push({id: 'catalog.retry', label: 'Retry loading user tiles', run: author.retry});
    if (commands) actions.push(
      {id: 'catalog.create', label: 'Create tile', run: () => author.open({mode: 'create'}, host)},
      {id: 'catalog.manage', label: 'Manage tiles', run: () => author.open(undefined, host)},
    );
    return actions;
  }

  const activePicker = picker && (!picker.source || windows.get(picker.source)?.root === picker.root) ? picker : undefined;
  const pickerTitle = activePicker?.kind === 'commands' ? 'Command palette' : 'Tile catalog';

  const sizingPane = sizing && !locked && !compact && allPanes.find(pane => pane.active === sizing);
  return <section className="tile-workbench" ref={workbench} aria-label="Tile workspace" data-compact={compact} data-locked={locked}
    onContextMenu={event => {
      if (locked || compact || event.defaultPrevented || !(event.target instanceof Element)) return;
      const target = event.target;
      const tab = target.closest<HTMLElement>('.tile-tab-group');
      if (!tab && (target.closest('dialog, [popover], input, textarea, [contenteditable], button, a, pre, canvas, video, [role="textbox"]') ||
        !window.getSelection()?.isCollapsed)) return;
      const id = target.closest<HTMLElement>('.tile-pane')?.dataset.pane;
      const pane = allPanes.find(item => item.id === id);
      if (!pane) return;
      const tile = pane.tabs.find(item => item === tab?.dataset.tab) ?? pane.active;
      event.preventDefault();
      dispatch({type: 'select', pane: pane.id, tile});
      setSizing(tile);
    }}>
    {compact ? body('chat') : renderGrid(maximized ?? layout.root)}
    {sizingPane && sizing && <MinimumDialog key={sizing} tile={sizing} title={titleFor(sizing)} saved={layout.minimums?.[sizing]}
      host={windows.has(sizing) ? undefined : mounts.get(sizing)} dispatch={dispatch} close={() => setSizing(undefined)} />}
    {resetFrom && <Dialog aria-label="Reset layout?" isOpen purpose="info" width="min(90vw, 27rem)"
      onOpenChange={open => { if (!open) cancelReset(resetFrom); }}>
      <VStack gap={3}>
        <DialogHeader title="Reset layout?" />
        <Text as="p">Restore the default pane, tab, and divider arrangement? Any detached tile windows will close.</Text>
        <HStack gap={2} hAlign="end">
          <Button ref={cancelResetButton} label="Cancel" variant="ghost" onClick={() => cancelReset(resetFrom)} />
          <Button label="Reset layout" variant="destructive" onClick={confirmReset} />
        </HStack>
      </VStack>
    </Dialog>}
    {Array.from(windows, ([tile, record]) => {
      const title = titleFor(tile);
      return <DetachedTile key={tile} tile={tile} window={title === record.title ? record : {...record, title}} mount={mountFor(tile)}
        onReturn={() => redock(tile)} locked={locked} />;
    })}
    {activePicker && <Dialog key={activePicker.origin} host={mounts.get(activePicker.origin)} ref={pickerDialog}
      isOpen aria-label={pickerTitle} width="33rem" maxHeight="34rem" padding={0}
      onOpenChange={open => { if (!open) setPicker(undefined); }}>
      <CommandPicker key={activePicker.kind} title={pickerTitle} actions={pickerActions(activePicker, layout)}
        filter={activePicker.kind === 'catalog' && tileFilter}
        onDismiss={() => setPicker(undefined)} />
    </Dialog>}
    {Array.from(new Set([...visited, ...[...visible].filter(isBuiltinInstance)]), tile =>
      visible.has(tile) || placed.has(tile) || isBuiltinTile(tile) ? createPortal(
      tile === 'blank' ? <VStack className="tile-placeholder" align="center" justify="center" gap={2}>
        {locked ? <Text>Unlock the layout to add a tile.</Text>
          : <Button label="Choose a tile" onClick={() => setPicker({kind: 'catalog', origin: 'blank'})} />}
      </VStack> : <TileDialogHost.Provider value={mountFor(tile)}>
        <BuiltinTileContent instance={tile} host={mountFor(tile)} tile={builtinKind(tile) as Exclude<BuiltinTile, 'blank'>} shown={visible.has(tile)} visible={visible} detached={windows.has(tile)} tiles={tiles} />
      </TileDialogHost.Provider>,
      mountFor(tile), tile) : null)}
    {Array.from(visible, tile => isBuiltinInstance(tile) ? null : createPortal(userBody(tile), mountFor(tile), tile))}
  </section>;
}
