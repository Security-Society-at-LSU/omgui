import {extensionRegistry} from '../../extensions/shared/api';
import type {IconName} from '@astryxdesign/core/Icon';
import {builtinKind, coreCatalog, isCoreTile, type BuiltinTile} from '../shared/api';

export type TileIcon = IconName | 'chat' | 'notes' | 'folder' | 'script';

type TileLifecycle = 'own' | 'slots' | 'retain' | 'pause';

export const tileCategories = ['View', 'Manage', 'Configuration'] as const;
export type TileCategory = typeof tileCategories[number];

export function tileCategory(value: unknown): TileCategory {
  const kind = builtinKind(value);
  return kind && isCoreTile(kind) ? coreCatalog[kind].category : 'View';
}

export function tileMetadata(id: BuiltinTile): {title: string; scope: string; icon: TileIcon; lifecycle: TileLifecycle} {
  if (isCoreTile(id)) return coreCatalog[id];
  const {tile: {title, icon, lifecycle}} = extensionRegistry.tile(id)!;
  return {
    title, scope: 'Extension',
    icon: icon === 'folder' || icon === 'chat' || icon === 'script' || icon === 'notes' || icon === 'viewColumns' ? icon : 'script',
    lifecycle: lifecycle === 'own' || lifecycle === 'retain' || lifecycle === 'slots' ? lifecycle : 'pause',
  };
}

export function tileScope(value: unknown): string | undefined {
  const kind = builtinKind(value);
  return kind && tileMetadata(kind).scope;
}

export function describeTile(value: unknown, action: string): string {
  const scope = tileScope(value);
  return scope ? `${scope}: ${action}` : action;
}
