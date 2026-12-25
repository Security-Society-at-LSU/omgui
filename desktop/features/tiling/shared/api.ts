import {extensionRegistry, type ExtensionTileId} from '../../extensions/shared/api';
import {surfaceTiles} from '../../surfaces/shared/api';
import {type UserTileInstance, parseUserTileInstance} from '../../user-tiles/shared/api';

export const DETACHED_DOCUMENT_RESOURCE_TYPES = ['stylesheet', 'font', 'image'] as const;

export const CORE_TILES = [
  'sidebar', 'chat', 'files', 'terminal', 'process-manager', ...Object.keys(surfaceTiles) as (keyof typeof surfaceTiles)[],
  'agents', 'session', 'btw', 'tools',
  'sandbox', 'screen.models',
  'profiles', 'peers', 'blank',
] as const;
export type CoreTile = (typeof CORE_TILES)[number];
export type BuiltinTile = CoreTile | ExtensionTileId;

export function builtinTiles(): readonly BuiltinTile[] {
  return [...CORE_TILES, ...extensionRegistry.tileIds()];
}

export const LEGACY_TILE_IDS: Readonly<Record<string, string>> = {
  appearance: 'profiles',
  buttons: 'profiles',
  composer: 'chat',
  diff: 'files',
  'remote-shell': 'terminal',
  'screen.peers': 'peers',
  'screen.sessions': 'session',
  'screen.projects': 'sidebar',
  'screen.decisions': 'session',
  decisions: 'session',
  notes: 'session',
  jobs: 'session',
  'session-activity': 'session',
  'screen.agents': 'screen.models',
  'screen.workflows': 'screen.models',
};
export type BuiltinInstance = BuiltinTile | `${Exclude<BuiltinTile, 'blank'>}#${number}`;
export type Tile = BuiltinInstance | UserTileInstance;
export type Pane = {type: 'pane'; id: string; tabs: Tile[]; active: Tile};
export type Split = {type: 'split'; id: string; axis: 'row' | 'column'; ratio: number; first: Tree; second: Tree};
export type Tree = Pane | Split;
export type Placement = {split: string; beside: string; axis: Split['axis']; ratio: number; after: boolean};
export type HiddenPane = Pane & {placement?: Placement};
export type TileMinimum = {width: number; height: number};
export type LayoutState = {minimums?: Partial<Record<Tile, TileMinimum>>; root: Tree; focus: string; locked: boolean; maximized: string | null; hidden?: HiddenPane[]};
const coreTiles = new Set<string>(CORE_TILES);

export function isCoreTile<T extends string>(tile: T): tile is Extract<CoreTile, T> {
  return coreTiles.has(tile);
}

export function isBuiltinTile(tile: unknown): tile is BuiltinTile {
  return typeof tile === 'string' && (isCoreTile(tile) || extensionRegistry.tile(tile) !== undefined);
}

export const MAX_LAYOUT_TILES = 64;

export function builtinKind(tile: unknown): BuiltinTile | undefined {
  if (isBuiltinTile(tile)) return tile;
  if (typeof tile !== 'string') return;
  const separator = tile.indexOf('#');
  if (separator < 1) return;
  const kind = tile.slice(0, separator);
  const suffix = tile.slice(separator + 1);
  const index = Number(suffix);
  if (isBuiltinTile(kind) && kind !== 'blank' && Number.isInteger(index) &&
      index >= 2 && index <= MAX_LAYOUT_TILES && String(index) === suffix) return kind;
}

export function isBuiltinInstance(tile: unknown): tile is BuiltinInstance {
  return builtinKind(tile) !== undefined;
}

export function nextBuiltinInstance(kind: Exclude<BuiltinTile, 'blank'>, placed: ReadonlySet<Tile>): BuiltinInstance | undefined {
  if (!placed.has(kind)) return kind;
  for (let i = 2; i <= MAX_LAYOUT_TILES; i++) {
    const candidate = `${kind}#${i}` as const;
    if (!placed.has(candidate)) return candidate;
  }
}

export function isTile(tile: unknown): tile is Tile {
  return isBuiltinInstance(tile) || parseUserTileInstance(tile) !== null;
}

export function resolveTileId(raw: string): Tile | null {
  const mapped = Object.hasOwn(LEGACY_TILE_IDS, raw) ? LEGACY_TILE_IDS[raw] : extensionRegistry.legacyTile(raw) ?? raw;
  return isTile(mapped) ? mapped : null;
}

export type LayoutRecovery = {kind: 'repaired' | 'unreadable'; backup: string | null};
export type LoadedLayout = {layout: unknown; recovery: LayoutRecovery | null};

export interface LayoutApi {
  loadLayout(): Promise<LoadedLayout>;
  saveLayout(state: unknown): Promise<void>;
  authorizeTileWindow(tile: Tile): string | null;
}
