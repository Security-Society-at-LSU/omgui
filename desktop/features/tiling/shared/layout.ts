import {
  type LayoutState, type Tree, type Pane, type Tile, type Split, type HiddenPane, resolveTileId, isTile,
  type Placement, MAX_LAYOUT_TILES, builtinKind,
} from './api';
import {isValidProfileSlug} from '../../profiles/shared/api';

export type StoredLayout = LayoutState & {profile?: {slug: string; dirty: boolean}};

export const MIN_RATIO = 0.05;
export const MAX_RATIO = 0.95;
export {MAX_LAYOUT_TILES};

export function defaultLayout(): LayoutState {
  return {
    root: {
      type: 'split', id: 'workspace', axis: 'row', ratio: 272 / 1280,
      first: {type: 'pane', id: 'sidebar', tabs: ['sidebar'], active: 'sidebar'},
      second: {type: 'pane', id: 'chat', tabs: ['chat'], active: 'chat'},
    },
    focus: 'chat',
    locked: false,
    maximized: null,
  };
}

export function findNode(node: Tree, id: string): Tree | undefined {
  if (node.id === id) return node;
  if (node.type === 'split') return findNode(node.first, id) ?? findNode(node.second, id);
}

export function adjacentPane(node: Tree, last: boolean): Pane {
  while (node.type === 'split') node = last ? node.second : node.first;
  return node;
}

type RecordValue = Record<string, unknown>;
type ReadContext = {
  repair: boolean;
  composer: 'defer' | 'seen' | 'restore';
  ids: Set<string>;
  tiles: Set<Tile>;
  rawPaneIds: Set<string>;
  rawTabCount: number;
  focus: string;
};
type PaneResult<T extends Pane> =
  | {malformed: true}
  | {malformed: false; tree: T | null; hasFocus: boolean};
type TreeResult =
  | {malformed: true}
  | {malformed: false; tree: Tree | null; hasFocus: boolean};

const MAX_RAW_TILE_ID_LENGTH = 256;

function hasKeys(value: unknown, required: string[], ...optional: string[]): value is RecordValue {
  if (value === null || typeof value !== 'object') return false;
  const proto = Object.getPrototypeOf(value);
  return (proto === Object.prototype || proto === null) &&
    required.every(key => Object.hasOwn(value, key)) &&
    Object.keys(value).every(key => optional.includes(key) || required.includes(key));
}

function isId(id: unknown): id is string {
  return typeof id === 'string' && id.length > 0 && id.length <= 64 && !/[^A-Za-z0-9_-]/.test(id);
}

function claimId(id: unknown, ids: Set<string>): id is string {
  if (!isId(id) || ids.has(id)) return false;
  ids.add(id);
  return true;
}

function isAxis(axis: unknown): axis is Split['axis'] {
  return axis === 'row' || axis === 'column';
}

function isRatio(ratio: unknown): ratio is number {
  return typeof ratio === 'number' && ratio >= MIN_RATIO && ratio <= MAX_RATIO;
}

export function isLegacyComposer(tile: string) {
  return tile === 'composer' || tile.startsWith('composer#') && builtinKind('chat' + tile.slice('composer'.length)) === 'chat';
}

function readPane(value: unknown, ctx: ReadContext, hidden: boolean): PaneResult<HiddenPane> {
  if (!hasKeys(value, ['type', 'id', 'tabs', 'active'], ...(hidden ? ['placement'] : []))) return {malformed: true};
  const {type, id, tabs, active, placement} = value;
  if (type !== 'pane' || !claimId(id, ctx.ids) || !Array.isArray(tabs) || !tabs.length) return {malformed: true};
  if (ctx.repair) {
    if (ctx.ids.size > MAX_LAYOUT_TILES * 4 || tabs.length > MAX_LAYOUT_TILES * 2 ||
      ctx.rawTabCount + tabs.length > MAX_LAYOUT_TILES * 2) return {malformed: true};
    ctx.rawTabCount += tabs.length;
  } else if (tabs.length > MAX_LAYOUT_TILES - ctx.tiles.size) {
    return {malformed: true};
  }
  if (typeof active !== 'string' || active.length === 0 || active.length > MAX_RAW_TILE_ID_LENGTH) {
    return {malformed: true};
  }
  ctx.rawPaneIds.add(id);

  const validated: Tile[] = [];
  for (const rawTab of tabs) {
    if (ctx.repair) {
      if (typeof rawTab !== 'string' || rawTab.length === 0 || rawTab.length > MAX_RAW_TILE_ID_LENGTH) {
        return {malformed: true};
      }
      const composer = isLegacyComposer(rawTab);
      if (composer && ctx.composer !== 'restore') {
        ctx.composer = 'seen';
        continue;
      }
      const tile = composer ? 'chat' : resolveTileId(rawTab);
      if (tile === null || ctx.tiles.has(tile)) continue;
      if (ctx.tiles.size >= MAX_LAYOUT_TILES) return {malformed: true};
      ctx.tiles.add(tile);
      validated.push(tile);
    } else {
      if (!isTile(rawTab) || ctx.tiles.has(rawTab)) return {malformed: true};
      ctx.tiles.add(rawTab);
      validated.push(rawTab);
    }
  }

  let validPlacement: Placement | undefined;
  if (Object.hasOwn(value, 'placement')) {
    if (!hasKeys(placement, ['split', 'beside', 'axis', 'ratio', 'after'])) return {malformed: true};
    const {split, beside, axis, ratio, after} = placement;
    if (!claimId(split, ctx.ids) || !isId(beside) || beside === id || beside === split ||
      !isAxis(axis) || !isRatio(ratio) || typeof after !== 'boolean') return {malformed: true};
    validPlacement = {split, beside, axis, ratio, after};
  }

  const hasFocus = id === ctx.focus;
  if (!validated.length) return {malformed: false, tree: null, hasFocus};

  let selected: Tile | undefined;
  if (ctx.repair) {
    const resolvedActive = isLegacyComposer(active) ? 'chat' : resolveTileId(active);
    selected = resolvedActive !== null && validated.includes(resolvedActive) ? resolvedActive : validated[0];
  } else {
    selected = validated.find(tab => tab === active);
    if (!selected) return {malformed: true};
  }

  const pane: HiddenPane = validPlacement
    ? {type, id, tabs: validated, active: selected, placement: validPlacement}
    : {type, id, tabs: validated, active: selected};
  return {malformed: false, tree: pane, hasFocus};
}

function readTree(value: unknown, ctx: ReadContext, depth: number): TreeResult {
  if (depth >= MAX_LAYOUT_TILES) return {malformed: true};
  if (value !== null && typeof value === 'object' && Object.hasOwn(value, 'type') && (value as RecordValue).type === 'pane') {
    return readPane(value, ctx, false);
  }
  if (!hasKeys(value, ['type', 'id', 'axis', 'ratio', 'first', 'second']) || value.type !== 'split') return {malformed: true};
  const {id, axis, ratio} = value;
  if (!claimId(id, ctx.ids) || !isAxis(axis) || !isRatio(ratio)) return {malformed: true};
  if (ctx.repair && ctx.ids.size > MAX_LAYOUT_TILES * 4) return {malformed: true};
  const first = readTree(value.first, ctx, depth + 1);
  if (first.malformed) return first;
  const second = readTree(value.second, ctx, depth + 1);
  if (second.malformed) return second;
  const hasFocus = first.hasFocus || second.hasFocus;
  if (!first.tree && !second.tree) return {malformed: false, tree: null, hasFocus};
  if (!first.tree) {
    if (first.hasFocus) ctx.focus = adjacentPane(second.tree!, false).id;
    return {malformed: false, tree: second.tree, hasFocus};
  }
  if (!second.tree) {
    if (second.hasFocus) ctx.focus = adjacentPane(first.tree, true).id;
    return {malformed: false, tree: first.tree, hasFocus};
  }
  return {malformed: false, tree: {type: 'split', id, axis, ratio, first: first.tree, second: second.tree}, hasFocus};
}

export function validMinimum(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 && value <= 65535;
}

export function readLayout(raw: unknown, repair: boolean, restoreComposer = false): StoredLayout | null {
  if (!hasKeys(raw, ['root', 'focus', 'locked', 'maximized'], 'hidden', 'minimums', 'profile')) return null;
  const {focus, locked, maximized} = raw;
  if (!isId(focus) || typeof locked !== 'boolean' || (maximized !== null && !isId(maximized))) return null;
  const ctx: ReadContext = {
    repair,
    composer: restoreComposer ? 'restore' : 'defer',
    ids: new Set(),
    tiles: new Set(),
    rawPaneIds: new Set(),
    rawTabCount: 0,
    focus,
  };
  const rootResult = readTree(raw.root, ctx, 0);
  if (rootResult.malformed || !rootResult.hasFocus) return null;
  if (maximized !== null && !ctx.rawPaneIds.has(maximized)) return null;
  if (ctx.composer === 'seen' && ![...ctx.tiles].some(tile => builtinKind(tile) === 'chat')) {
    return readLayout(raw, true, true);
  }
  const root = rootResult.tree;
  if (!root) return null;
  const resolvedMaximized = maximized !== null && findNode(root, maximized)?.type === 'pane' ? maximized : null;
  const state: StoredLayout = {root, focus: ctx.focus, locked, maximized: resolvedMaximized};
  if (Object.hasOwn(raw, 'profile')) {
    const {profile} = raw;
    if (!hasKeys(profile, ['slug', 'dirty']) || !isValidProfileSlug(profile.slug) || typeof profile.dirty !== 'boolean') return null;
    state.profile = {slug: profile.slug, dirty: profile.dirty};
  }
  if (Object.hasOwn(raw, 'hidden')) {
    if (!Array.isArray(raw.hidden) || raw.hidden.length > MAX_LAYOUT_TILES - (repair ? 0 : ctx.tiles.size)) return null;
    state.hidden = [];
    for (const item of raw.hidden) {
      const paneResult = readPane(item, ctx, true);
      if (paneResult.malformed) return null;
      if (paneResult.tree) state.hidden.push(paneResult.tree);
    }
  }
  if (Object.hasOwn(raw, 'minimums')) {
    const items = raw.minimums;
    if (!items || typeof items !== 'object' || Array.isArray(items) || Object.keys(items).length > MAX_LAYOUT_TILES) return null;
    for (const [tile, size] of Object.entries(items)) {
      if (!isTile(tile) || !ctx.tiles.has(tile) || !hasKeys(size, ['width', 'height']) ||
        !validMinimum(size.width) || !validMinimum(size.height)) {
        if (repair) continue;
        return null;
      }
      (state.minimums ??= {})[tile] = {width: size.width, height: size.height};
    }
  }
  return state;
}

export function decodeLayout(raw: unknown): StoredLayout {
  return readLayout(raw, true) ?? defaultLayout();
}
