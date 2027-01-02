import {adjacentPane, defaultLayout, findNode, validMinimum, MAX_LAYOUT_TILES, MAX_RATIO, MIN_RATIO} from '../shared/layout';
import {builtinKind, isBuiltinInstance, isBuiltinTile, type HiddenPane, type LayoutState, type Pane, type Split, type Tile, type TileMinimum, type Tree} from '../shared/api';
import {parseUserTileInstance, type UserTileInstance} from '../../user-tiles/shared/api';
import {sameArrangement} from './arrangement';
import {electronLayoutToProfileLayout} from './profileLayout';

export type LayoutAction =
  | {type: 'focus' | 'maximize' | 'hide' | 'restore'; pane: string}
  | {type: 'select' | 'replace'; pane: string; tile: Tile}
  | {type: 'open'; pane?: string; tile: Tile}
  | {type: 'close'; tile: Tile}
  | {type: 'swap'; pane: string; target: string}
  | {type: 'move'; tile: Tile; pane: string; zone: 'center' | 'left' | 'right' | 'top' | 'bottom'; before?: Tile}
  | {type: 'minimum'; tile: Tile; size: TileMinimum}
  | {type: 'resize'; split: string; ratio: number}
  | {type: 'lock'}
  | {type: 'reset'};

export type LayoutSnapshot = {layout: LayoutState; dirty: boolean; profileSlug?: string};

export function visibleTiles(panes: readonly Pane[], maximized: Pane | undefined, compact: boolean, detached: Iterable<Tile>) {
  const active = new Set(detached);
  if (compact && panes.length) active.add('chat');
  else if (maximized) active.add(maximized.active);
  else for (const pane of panes) active.add(pane.active);
  return active;
}

type Attachment = 'pane' | 'window' | 'hidden';
const noInstances: ReadonlyMap<Tile, unknown> = new Map();

export function tileLifecycle({
  panes, hidden = [], maximized, compact = false, windows = noInstances, mounted = noInstances,
}: {
  panes: readonly Pane[];
  hidden?: readonly Pane[];
  maximized?: Pane;
  compact?: boolean;
  windows?: ReadonlyMap<Tile, unknown>;
  mounted?: ReadonlyMap<Tile, unknown>;
}) {
  const docked = panes.flatMap(pane => pane.tabs);
  const placed = new Set([...docked, ...windows.keys(), ...hidden.flatMap(pane => pane.tabs)]);
  const instanceIds = new Map<UserTileInstance, string>();
  for (const tile of placed) {
    if (!isBuiltinInstance(tile)) instanceIds.set(tile, parseUserTileInstance(tile)!.definitionId);
  }

  const attachments = new Map<Tile, Attachment>();
  let hostsChanged = false;
  for (const tile of mounted.keys()) {
    if (isBuiltinTile(tile) || placed.has(tile)) attachments.set(tile, 'hidden');
    else hostsChanged = true;
  }
  const visible = visibleTiles(panes, maximized, compact, windows.keys());
  for (const tile of visible) {
    if (!mounted.has(tile)) hostsChanged = true;
    attachments.set(tile, windows.has(tile) ? 'window' : 'pane');
  }

  const portals: Tile[] = [...attachments.keys()].filter(isBuiltinInstance);
  for (const tile of visible) if (!isBuiltinInstance(tile)) portals.push(tile);
  return {
    docked, placed, instanceIds, attachments, visible, portals, hostsChanged,
    canAdd: placed.size < MAX_LAYOUT_TILES,
    canClose: docked.length > 1,
  };
}

export function tileChoices<T extends {value: Tile | {id: string}}>(
  available: readonly T[], placed: ReadonlySet<Tile>, origin: Tile, hideOpen: boolean,
) {
  const copies = new Map<string, Tile[]>();
  function key(value: T['value']) {
    if (typeof value !== 'string') return 'user:' + value.id;
    return builtinKind(value) ?? 'user:' + parseUserTileInstance(value)!.definitionId;
  }
  for (const tile of placed) {
    const id = key(tile);
    const group = copies.get(id);
    if (group) group.push(tile);
    else copies.set(id, [tile]);
  }
  const result: {choice: T; target?: Tile}[] = [];
  for (const choice of available) {
    const matches = copies.get(key(choice.value));
    if (!matches) result.push({choice});
    else if (!hideOpen) {
      result.push({choice, target: matches[(matches.indexOf(origin) + 1) % matches.length]});
    }
  }
  return result;
}

function sameStructure(a: Tree, b: Tree): boolean {
  if (a === b) return true;
  if (a.id !== b.id) return false;
  if (a.type === 'pane') return b.type === 'pane' && a.tabs === b.tabs;
  return b.type === 'split' && a.axis === b.axis && a.ratio === b.ratio &&
    sameStructure(a.first, b.first) && sameStructure(a.second, b.second);
}

export function updateLayout(current: LayoutSnapshot, action: LayoutAction): LayoutSnapshot {
  const previous = current.layout;
  const layout = reducer(previous, action);
  if (layout === previous) return current;
  const changed = previous.hidden !== layout.hidden || !sameStructure(previous.root, layout.root);
  const dirty = current.dirty || changed &&
    !sameArrangement(electronLayoutToProfileLayout(previous), electronLayoutToProfileLayout(layout));
  return {...current, layout, dirty};
}

function findTile(node: Tree, tile: Tile): Pane | undefined {
  if (node.type === 'pane') return node.tabs.includes(tile) ? node : undefined;
  return findTile(node.first, tile) ?? findTile(node.second, tile);
}

function updateTree(node: Tree, edit: (node: Tree) => Tree): Tree {
  const replacement = edit(node);
  if (replacement !== node || node.type === 'pane') return replacement;
  const first = updateTree(node.first, edit);
  const second = updateTree(node.second, edit);
  return first === node.first && second === node.second ? node : {...node, first, second};
}

function replaceNode(node: Tree, id: string, replacement: Tree): Tree {
  return updateTree(node, item => item.id === id ? replacement : item);
}

function nextId(state: LayoutState, prefix: 'pane' | 'split'): string {
  for (let n = 1; ; n++) {
    const id = `${prefix}-${n}`;
    if (!findNode(state.root, id) && !state.hidden?.some(pane =>
      pane.id === id || pane.placement?.split === id || pane.placement?.beside === id
    )) return id;
  }
}

function focusPane(state: LayoutState, pane: string): LayoutState {
  const maximized = state.maximized === pane ? pane : null;
  return state.focus === pane && state.maximized === maximized ? state : {...state, focus: pane, maximized};
}

function selectTab(state: LayoutState, pane: Pane, active: Tile, tabs = pane.tabs): LayoutState {
  if (pane.active !== active || pane.tabs !== tabs) {
    state = {...state, root: replaceNode(state.root, pane.id, {...pane, tabs, active})};
  }
  return focusPane(state, pane.id);
}

type PaneDirection = 'left' | 'right' | 'up' | 'down';

const GEOMETRY_EPSILON = 1e-9;

function outranks(candidate: number[], current: number[]): boolean {
  for (let i = 0; i < candidate.length; i++) {
    if (candidate[i] < current[i] - GEOMETRY_EPSILON) return true;
    if (Math.abs(candidate[i] - current[i]) > GEOMETRY_EPSILON) return false;
  }
  return false;
}

function span(start: number, size: number) {
  const end = start + size;
  return {start, end, size, center: (start + end) / 2};
}

type Bounds = Record<Split['axis'], ReturnType<typeof span>>;

function paneBounds(tree: Tree) {
  const panes = new Map<string, Bounds>();
  function visit(node: Tree, bounds: Bounds) {
    if (node.type === 'pane') {
      panes.set(node.id, bounds);
      return;
    }
    const {axis, ratio} = node;
    const {start, size} = bounds[axis];
    const first = size * ratio;
    visit(node.first, {...bounds, [axis]: span(start, first)});
    visit(node.second, {...bounds, [axis]: span(start + first, size - first)});
  }
  visit(tree, {row: span(0, 1), column: span(0, 1)});
  return panes;
}

export function adjacentPaneInDirection(tree: Tree, paneId: string, direction: PaneDirection): string | null {
  const panes = paneBounds(tree);
  const source = panes.get(paneId);
  if (!source) return null;

  const axis = direction === 'left' || direction === 'right' ? 'row' : 'column';
  const cross = axis === 'row' ? 'column' : 'row';
  const forward = direction === 'right' || direction === 'down';
  const {start, end, center} = source[cross];
  let best: {id: string; rank: number[]} | undefined;
  for (const [id, candidate] of panes) {
    if (id === paneId) continue;
    const gap = forward ? candidate[axis].start - source[axis].end : source[axis].start - candidate[axis].end;
    if (gap < -GEOMETRY_EPSILON) continue;
    const side = candidate[cross];
    const overlap = Math.min(end, side.end) - Math.max(start, side.start);
    if (overlap <= GEOMETRY_EPSILON) continue;
    const rank = [gap, -overlap, Math.abs(side.center - center), candidate.column.start, candidate.row.start];
    if (!best || outranks(rank, best.rank)) best = {id, rank};
  }
  return best?.id ?? null;
}

function removePane(state: LayoutState, pane: Pane, hide = false): LayoutState {
  const next = {...state};
  next.root = updateTree(state.root, node => {
    if (node.type === 'pane' || (node.first !== pane && node.second !== pane)) return node;
    const after = node.second === pane;
    const sibling = after ? node.first : node.second;
    if (state.focus === pane.id) next.focus = adjacentPane(sibling, after).id;
    if (state.maximized === pane.id) next.maximized = null;
    if (hide) {
      const placement = {split: node.id, beside: sibling.id, axis: node.axis, ratio: node.ratio, after};
      next.hidden = [...(state.hidden ?? []), {...pane, placement}];
    }
    return sibling;
  });
  return next.root === state.root ? state : next;
}

function withoutTab<T extends Pane>(pane: T, tile: Tile): T | null {
  if (pane.tabs.length === 1) return null;
  const index = pane.tabs.indexOf(tile);
  const tabs = pane.tabs.slice();
  tabs.splice(index, 1);
  const active = pane.active === tile ? tabs[Math.min(index, tabs.length - 1)] : pane.active;
  return {...pane, tabs, active};
}

function removeTab(state: LayoutState, pane: Pane | undefined, tile: Tile): LayoutState {
  if (!pane) return removeHiddenTab(state, tile);
  const remaining = withoutTab(pane, tile);
  if (remaining) return {...state, root: replaceNode(state.root, pane.id, remaining)};
  return removePane(state, pane);
}

function hiddenPane(state: LayoutState, tile: Tile) {
  return state.hidden?.find(pane => pane.tabs.includes(tile));
}

function removeHiddenTab(state: LayoutState, tile: Tile): LayoutState {
  const pane = hiddenPane(state, tile);
  if (!pane) return state;
  const remaining = withoutTab(pane, tile);
  return {...state, hidden: state.hidden?.flatMap(item => item === pane ? remaining ?? [] : item)};
}

function addToSplit(root: Tree, beside: string, pane: Pane, split: string, axis: Split['axis'], ratio: number, after: boolean): Tree {
  return updateTree(root, item => item.id !== beside ? item : {
    type: 'split', id: split, axis, ratio, first: after ? item : pane, second: after ? pane : item,
  });
}

function restorePane(state: LayoutState, pane: HiddenPane, active = pane.active): LayoutState {
  const {placement, ...stack} = pane;
  const beside = placement && findNode(state.root, placement.beside) ? placement.beside : state.focus;
  const root = addToSplit(
    state.root, beside, {...stack, active},
    placement?.split ?? nextId(state, 'split'), placement?.axis ?? 'row', placement?.ratio ?? 0.5, placement?.after ?? true,
  );
  return {...state, root, focus: pane.id, maximized: null, hidden: state.hidden?.filter(item => item !== pane)};
}

function countTabs(node: Tree): number {
  return node.type === 'pane' ? node.tabs.length : countTabs(node.first) + countTabs(node.second);
}

function hasRoom(state: LayoutState): boolean {
  return countTabs(state.root) + (state.hidden?.reduce((count, pane) => count + pane.tabs.length, 0) ?? 0) < MAX_LAYOUT_TILES;
}

function moveTile(state: LayoutState, target: Pane, action: Extract<LayoutAction, {type: 'move'}>): LayoutState {
  const {tile, zone, before} = action;
  const source = findTile(state.root, tile);
  if (!source && !hiddenPane(state, tile) && !hasRoom(state)) return state;
  if (zone === 'center') {
    const from = source === target ? target.tabs.indexOf(tile) : -1;
    const marker = before === undefined ? -1 : target.tabs.indexOf(before);
    let index = marker < 0 ? target.tabs.length : marker;
    if (from >= 0 && from < index) index--;
    if (from === index) return selectTab(state, target, tile);
    const tabs = target.active === 'blank' && target.tabs.length === 1 ? [] : target.tabs.slice();
    if (from >= 0) tabs.splice(from, 1);
    else state = removeTab(state, source, tile);
    tabs.splice(index, 0, tile);
    return selectTab(state, target, tile, tabs);
  }
  if (source === target && source.tabs.length === 1) return state;
  const pane: Pane = {type: 'pane', id: nextId(state, 'pane'), tabs: [tile], active: tile};
  const split = nextId(state, 'split');
  state = removeTab(state, source, tile);
  const axis = zone === 'left' || zone === 'right' ? 'row' : 'column';
  const after = zone === 'right' || zone === 'bottom';
  return focusPane({...state, root: addToSplit(state.root, target.id, pane, split, axis, 0.5, after)}, pane.id);
}

export function minimumExtent(node: Tree, axis: Split['axis'], minimums: LayoutState['minimums'], divider: number): number {
  if (node.type === 'pane') {
    const size = minimums?.[node.active];
    return Math.max(50, (axis === 'row' ? size?.width : size?.height) ?? 0);
  }
  const first = minimumExtent(node.first, axis, minimums, divider);
  const second = minimumExtent(node.second, axis, minimums, divider);
  return axis === node.axis ? first + second + divider : Math.max(first, second);
}

function withMinimum(state: LayoutState, tile: Tile, size?: TileMinimum): LayoutState {
  const minimums = {...state.minimums};
  if (size && (size.width || size.height)) minimums[tile] = size;
  else delete minimums[tile];
  const next: LayoutState = {...state, minimums};
  if (!Object.keys(minimums).length) delete next.minimums;
  return next;
}

export function reducer(state: LayoutState, action: LayoutAction): LayoutState {
  const next = applyAction(state, action);
  if (next === state || !next.minimums || !['replace', 'close', 'open'].includes(action.type)) return next;
  let result = next;
  for (const tile of Object.keys(next.minimums) as Tile[]) {
    if (!findTile(next.root, tile) && !hiddenPane(next, tile)) result = withMinimum(result, tile);
  }
  return result;
}

function applyAction(state: LayoutState, action: LayoutAction): LayoutState {
  if (action.type === 'lock') return {...state, locked: !state.locked};
  if (action.type === 'open') {
    const existing = findTile(state.root, action.tile);
    if (existing) return selectTab(state, existing, action.tile);
  }
  if (state.locked && action.type !== 'select' && action.type !== 'focus') return state;
  if (action.type === 'reset') return defaultLayout();
  if (action.type === 'minimum') {
    const {tile, size} = action;
    if (!findTile(state.root, tile) || !validMinimum(size.width) || !validMinimum(size.height)) return state;
    return withMinimum(state, tile, size);
  }
  if (action.type === 'close') {
    return removeTab(state, findTile(state.root, action.tile), action.tile);
  }
  if (action.type === 'resize') {
    if (!Number.isFinite(action.ratio)) return state;
    const split = findNode(state.root, action.split);
    const ratio = Math.min(MAX_RATIO, Math.max(MIN_RATIO, action.ratio));
    if (split?.type !== 'split' || split.ratio === ratio) return state;
    return {...state, root: replaceNode(state.root, split.id, {...split, ratio})};
  }
  if (action.type === 'restore') {
    const pane = state.hidden?.find(item => item.id === action.pane);
    return pane ? restorePane(state, pane) : state;
  }
  const pane = findNode(state.root, action.pane ?? state.focus);
  if (pane?.type !== 'pane') return state;
  switch (action.type) {
    case 'focus': return focusPane(state, pane.id);
    case 'select': return pane.tabs.includes(action.tile) ? selectTab(state, pane, action.tile) : state;
    case 'maximize': return {...state, focus: pane.id, maximized: state.maximized === pane.id ? null : pane.id};
    case 'open': {
      const hidden = hiddenPane(state, action.tile);
      if (hidden) return restorePane(state, hidden, action.tile);
      if (!hasRoom(state)) return state;
      const tabs = pane.active === 'blank' && pane.tabs.length === 1 ? [action.tile] : [...pane.tabs, action.tile];
      return selectTab(state, pane, action.tile, tabs);
    }
    case 'move': return moveTile(state, pane, action);
    case 'hide': return removePane(state, pane, true);
    case 'swap': {
      const target = findNode(state.root, action.target);
      if (target?.type !== 'pane' || target === pane) return state;
      const root = updateTree(state.root, node => node === pane ? target : node === target ? pane : node);
      return focusPane({...state, root}, pane.id);
    }
    case 'replace': {
      if (findTile(state.root, action.tile)) return state;
      state = removeHiddenTab(state, action.tile);
      const tabs = pane.tabs.map(tile => tile === pane.active ? action.tile : tile);
      return selectTab(state, pane, action.tile, tabs);
    }
  }
  return state;
}

export function revealTileAction(state: LayoutState, tile: Tile, beside: Tile): LayoutAction {
  const open: LayoutAction = {type: 'open', tile};
  if (state.locked) return open;
  const besidePane = findTile(state.root, beside);
  if (!besidePane) return open;
  const source = findTile(state.root, tile);
  if (source) {
    if (source !== besidePane || source.tabs.length === 1) return open;
  } else if (hiddenPane(state, tile) || !hasRoom(state)) {
    return open;
  }
  return {type: 'move', tile, pane: besidePane.id, zone: 'right'};
}
