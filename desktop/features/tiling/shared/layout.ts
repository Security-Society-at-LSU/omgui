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
  reserved: Set<string>;
  tiles: Set<Tile>;
  rawPaneIds: Set<string>;
  rawTabCount: number;
  focus: string;
  dropped: boolean;
  exceeded: boolean;
};
type PaneResult<T extends Pane> =
  | {malformed: true}
  | {malformed: false; tree: T | null; hasFocus: boolean};
type TreeResult =
  | {malformed: true}
  | {malformed: false; tree: Tree | null; hasFocus: boolean};

const MAX_RAW_TILE_ID_LENGTH = 256;
const MAX_LAYOUT_IDS = MAX_LAYOUT_TILES * 4;
const PANE_KEYS = ['type', 'id', 'tabs', 'active'];
const SPLIT_KEYS = ['type', 'id', 'axis', 'ratio', 'first', 'second'];
const PLACEMENT_KEYS = ['split', 'beside', 'axis', 'ratio', 'after'];

function isRecord(value: unknown): value is RecordValue {
  if (value === null || typeof value !== 'object') return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function hasKeys(value: unknown, required: string[], ...optional: string[]): value is RecordValue {
  return isRecord(value) && required.every(key => Object.hasOwn(value, key)) &&
    Object.keys(value).every(key => optional.includes(key) || required.includes(key));
}

function fits(value: unknown, ctx: ReadContext, keys: string[], ...optional: string[]): value is RecordValue {
  if (!ctx.repair) return hasKeys(value, keys, ...optional);
  if (!isRecord(value) || !Object.hasOwn(value, keys[0])) return false;
  if (Object.keys(value).some(key => !optional.includes(key) && !keys.includes(key))) ctx.dropped = true;
  return true;
}

function missing(value: RecordValue, ctx: ReadContext, keys: string[]) {
  if (keys.some(key => !Object.hasOwn(value, key))) ctx.dropped = true;
}

function exceeded(ctx: ReadContext): {malformed: true} {
  ctx.exceeded = true;
  return {malformed: true};
}

function salvage<T extends TreeResult>(result: T, ctx: ReadContext): T | {malformed: false; tree: null; hasFocus: false} {
  if (!result.malformed || !ctx.repair || ctx.exceeded) return result;
  ctx.dropped = true;
  return {malformed: false, tree: null, hasFocus: false};
}

function isId(id: unknown): id is string {
  return typeof id === 'string' && id.length > 0 && id.length <= 64 && !/[^A-Za-z0-9_-]/.test(id);
}

function claimId(id: unknown, ids: Set<string>): id is string {
  if (!isId(id) || ids.has(id)) return false;
  ids.add(id);
  return true;
}

function reserveIds(value: unknown, reserved: Set<string>, depth: number) {
  if (depth >= MAX_LAYOUT_TILES || reserved.size > MAX_LAYOUT_IDS || !isRecord(value)) return;
  if (isId(value.id)) reserved.add(value.id);
  if (isRecord(value.placement) && isId(value.placement.split)) reserved.add(value.placement.split);
  reserveIds(value.first, reserved, depth + 1);
  reserveIds(value.second, reserved, depth + 1);
}

function claimOrReplaceId(id: unknown, ctx: ReadContext, prefix: string): string | null {
  if (claimId(id, ctx.ids)) return id;
  if (!ctx.repair) return null;
  ctx.dropped = true;
  for (let n = 1; ; n++) {
    const fresh = `${prefix}-repaired-${n}`;
    if (!ctx.reserved.has(fresh) && claimId(fresh, ctx.ids)) return fresh;
  }
}

function isAxis(axis: unknown): axis is Split['axis'] {
  return axis === 'row' || axis === 'column';
}

function isRatio(ratio: unknown): ratio is number {
  return typeof ratio === 'number' && ratio >= MIN_RATIO && ratio <= MAX_RATIO;
}

function repairRatio(ratio: unknown): number {
  return typeof ratio === 'number' && Number.isFinite(ratio) ? Math.min(MAX_RATIO, Math.max(MIN_RATIO, ratio)) : 0.5;
}

export function isLegacyComposer(tile: string) {
  return tile === 'composer' || tile.startsWith('composer#') && builtinKind('chat' + tile.slice('composer'.length)) === 'chat';
}

function isRawTile(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= MAX_RAW_TILE_ID_LENGTH;
}

function readPlacement(placement: unknown, id: string, ctx: ReadContext): Placement | null {
  if (!fits(placement, ctx, PLACEMENT_KEYS)) return null;
  const {split, beside, axis, ratio, after} = placement;
  if (!isId(split) || ctx.ids.has(split) || !isId(beside) || beside === id || beside === split ||
    !isAxis(axis) || !isRatio(ratio) || typeof after !== 'boolean') return null;
  if (ctx.repair && ctx.ids.size >= MAX_LAYOUT_IDS) return null;
  ctx.ids.add(split);
  return {split, beside, axis, ratio, after};
}

function readPane(value: unknown, ctx: ReadContext, hidden: boolean): PaneResult<HiddenPane> {
  if (!fits(value, ctx, PANE_KEYS, ...(hidden ? ['placement'] : []))) return {malformed: true};
  const {type, tabs, active} = value;
  if (type !== 'pane' || !Array.isArray(tabs) || !tabs.length) return {malformed: true};
  if (ctx.repair) {
    if (ctx.ids.size >= MAX_LAYOUT_IDS || tabs.length > MAX_LAYOUT_TILES * 2 ||
      ctx.rawTabCount + tabs.length > MAX_LAYOUT_TILES * 2) return exceeded(ctx);
    ctx.rawTabCount += tabs.length;
  } else if (tabs.length > MAX_LAYOUT_TILES - ctx.tiles.size) {
    return {malformed: true};
  }
  const id = claimOrReplaceId(value.id, ctx, 'pane');
  if (id === null) return {malformed: true};
  if (!isRawTile(active)) {
    if (!ctx.repair) return {malformed: true};
    ctx.dropped = true;
  }
  ctx.rawPaneIds.add(id);

  const validated: Tile[] = [];
  for (const rawTab of tabs) {
    if (ctx.repair) {
      if (!isRawTile(rawTab)) {
        ctx.dropped = true;
        continue;
      }
      const composer = isLegacyComposer(rawTab);
      if (composer && ctx.composer !== 'restore') {
        ctx.composer = 'seen';
        continue;
      }
      const tile = composer ? 'chat' : resolveTileId(rawTab);
      if (tile === null) {
        ctx.dropped = true;
        continue;
      }
      if (ctx.tiles.has(tile)) continue;
      if (ctx.tiles.size >= MAX_LAYOUT_TILES) return exceeded(ctx);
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
    const placement = readPlacement(value.placement, id, ctx);
    if (placement) validPlacement = placement;
    else if (ctx.repair) ctx.dropped = true;
    else return {malformed: true};
  }

  const hasFocus = id === ctx.focus;
  if (!validated.length) return {malformed: false, tree: null, hasFocus};

  let selected: Tile | undefined;
  if (ctx.repair) {
    const resolvedActive = !isRawTile(active) ? null : isLegacyComposer(active) ? 'chat' : resolveTileId(active);
    if (resolvedActive !== null && validated.includes(resolvedActive)) {
      selected = resolvedActive;
    } else {
      selected = validated[0];
      const migrated = isRawTile(active) && (isLegacyComposer(active) || resolvedActive !== null && ctx.tiles.has(resolvedActive));
      if (!migrated) ctx.dropped = true;
    }
  } else {
    selected = validated.find(tab => tab === active);
    if (!selected) return {malformed: true};
  }

  const pane: HiddenPane = validPlacement
    ? {type, id, tabs: validated, active: selected, placement: validPlacement}
    : {type, id, tabs: validated, active: selected};
  return {malformed: false, tree: pane, hasFocus};
}

function readSplit(value: unknown, ctx: ReadContext, depth: number): TreeResult {
  if (!fits(value, ctx, SPLIT_KEYS) || value.type !== 'split') return {malformed: true};
  if (ctx.repair && ctx.ids.size >= MAX_LAYOUT_IDS) return exceeded(ctx);
  if (ctx.repair) missing(value, ctx, SPLIT_KEYS);
  let {axis, ratio} = value;
  if (!isAxis(axis) || !isRatio(ratio)) {
    if (!ctx.repair) return {malformed: true};
    ctx.dropped = true;
    if (!isAxis(axis)) axis = 'row';
    if (!isRatio(ratio)) ratio = repairRatio(ratio);
  }
  const id = claimOrReplaceId(value.id, ctx, 'split');
  if (id === null) return {malformed: true};
  const first = salvage(readTree(value.first, ctx, depth + 1), ctx);
  if (first.malformed) return first;
  const second = salvage(readTree(value.second, ctx, depth + 1), ctx);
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
  return {malformed: false, tree: {type: 'split', id, axis: axis as Split['axis'], ratio: ratio as number, first: first.tree, second: second.tree}, hasFocus};
}

function readTree(value: unknown, ctx: ReadContext, depth: number): TreeResult {
  if (depth >= MAX_LAYOUT_TILES) return exceeded(ctx);
  if (value !== null && typeof value === 'object' && Object.hasOwn(value, 'type') && (value as RecordValue).type === 'pane') {
    return readPane(value, ctx, false);
  }
  return readSplit(value, ctx, depth);
}

export function validMinimum(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 && value <= 65535;
}

export type RepairedLayout = {layout: StoredLayout; repaired: boolean};

export function readLayout(raw: unknown, repair: boolean): StoredLayout | null {
  return read(raw, repair, false)?.layout ?? null;
}

export function repairLayout(raw: unknown): RepairedLayout | null {
  return read(raw, true, false);
}

function read(raw: unknown, repair: boolean, restoreComposer: boolean): RepairedLayout | null {
  const ctx: ReadContext = {
    repair,
    composer: restoreComposer ? 'restore' : 'defer',
    ids: new Set(),
    reserved: new Set(),
    tiles: new Set(),
    rawPaneIds: new Set(),
    rawTabCount: 0,
    focus: '',
    dropped: false,
    exceeded: false,
  };
  if (!fits(raw, ctx, ['root', 'focus', 'locked', 'maximized'], 'hidden', 'minimums', 'profile')) return null;
  if (repair) {
    missing(raw, ctx, ['focus', 'locked', 'maximized']);
    reserveIds(raw.root, ctx.reserved, 0);
    if (Array.isArray(raw.hidden)) for (const item of raw.hidden.slice(0, MAX_LAYOUT_TILES)) reserveIds(item, ctx.reserved, 0);
  }
  let {focus, locked, maximized = null} = raw;
  if (!isId(focus) || typeof locked !== 'boolean' || (maximized !== null && !isId(maximized))) {
    if (!repair) return null;
    ctx.dropped = true;
    if (!isId(focus)) focus = '';
    if (typeof locked !== 'boolean') locked = false;
    if (maximized !== null && !isId(maximized)) maximized = null;
  }
  ctx.focus = focus as string;
  const rootResult = salvage(readTree(raw.root, ctx, 0), ctx);
  if (rootResult.malformed) return null;
  const root = rootResult.tree;
  const hidden: HiddenPane[] = [];
  if (Object.hasOwn(raw, 'hidden')) {
    if (Array.isArray(raw.hidden) && raw.hidden.length > MAX_LAYOUT_TILES - (repair ? 0 : ctx.tiles.size)) return null;
    if (!Array.isArray(raw.hidden)) {
      if (!repair) return null;
      ctx.dropped = true;
    } else {
      for (const item of raw.hidden) {
        const paneResult = salvage(readPane(item, ctx, true), ctx);
        if (paneResult.malformed) return null;
        if (paneResult.tree) hidden.push(paneResult.tree);
      }
    }
  }
  if (ctx.composer === 'seen' && ![...ctx.tiles].some(tile => builtinKind(tile) === 'chat')) {
    return read(raw, true, true);
  }
  if (!root) return null;
  if (!rootResult.hasFocus) {
    if (!repair) return null;
    ctx.dropped = true;
    ctx.focus = adjacentPane(root, false).id;
  }
  if (maximized !== null && !ctx.rawPaneIds.has(maximized as string)) {
    if (!repair) return null;
    ctx.dropped = true;
    maximized = null;
  }
  const resolvedMaximized = maximized !== null && findNode(root, maximized as string)?.type === 'pane' ? maximized as string : null;
  const state: StoredLayout = {root, focus: ctx.focus, locked: locked as boolean, maximized: resolvedMaximized};
  if (Object.hasOwn(raw, 'profile')) {
    const {profile} = raw;
    if (fits(profile, ctx, ['slug', 'dirty']) && isValidProfileSlug(profile.slug) && typeof profile.dirty === 'boolean') {
      state.profile = {slug: profile.slug, dirty: profile.dirty};
    } else if (repair) {
      ctx.dropped = true;
    } else {
      return null;
    }
  }
  if (Array.isArray(raw.hidden)) state.hidden = hidden;
  if (Object.hasOwn(raw, 'minimums')) {
    const items = raw.minimums;
    if (!items || typeof items !== 'object' || Array.isArray(items) || Object.keys(items).length > MAX_LAYOUT_TILES) {
      if (!repair) return null;
      ctx.dropped = true;
    } else {
      for (const [tile, size] of Object.entries(items)) {
        if (!isTile(tile) || !ctx.tiles.has(tile) || !hasKeys(size, ['width', 'height']) ||
          !validMinimum(size.width) || !validMinimum(size.height)) {
          if (!repair) return null;
          if (isTile(tile) || resolveTileId(tile) === null) ctx.dropped = true;
          continue;
        }
        (state.minimums ??= {})[tile] = {width: size.width, height: size.height};
      }
    }
  }
  return {layout: state, repaired: ctx.dropped};
}

export function decodeLayout(raw: unknown): StoredLayout {
  return readLayout(raw, true) ?? defaultLayout();
}
