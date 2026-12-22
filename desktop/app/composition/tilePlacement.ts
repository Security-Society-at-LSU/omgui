import {MAIN_WINDOW_TILE_KEY} from '../shared/window';
import {type Tile, isBuiltinInstance, resolveTileId} from '../../features/tiling/shared/api';
import {parseUserTileInstance} from '../../features/user-tiles/shared/api';

export function tilePlacementKey(tile: Tile): string | null {
  if (parseUserTileInstance(tile)) return tile;
  if (isBuiltinInstance(tile)) return `tile:${tile}`;
  return null;
}

export function parseStoredTileKey(value: unknown): string | null {
  if (value === MAIN_WINDOW_TILE_KEY) return MAIN_WINDOW_TILE_KEY;
  if (typeof value !== 'string') return null;
  if (value.startsWith('tile:')) {
    const tile = resolveTileId(value.slice(5));
    return isBuiltinInstance(tile) ? `tile:${tile}` : null;
  }
  return parseUserTileInstance(value) ? value : null;
}
