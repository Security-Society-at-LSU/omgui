import {extensionRegistry} from '../../extensions/shared/api';
import {surfaceTiles} from '../../surfaces/shared/api';
import type {IconName} from '@astryxdesign/core/Icon';
import {builtinKind, isCoreTile, type BuiltinTile, type CoreTile} from '../shared/api';

export type TileIcon = IconName | 'chat' | 'notes' | 'folder' | 'script';

export type TileLifecycle = 'own' | 'slots' | 'retain' | 'pause';

export const tileCategories = ['View', 'Manage', 'Configuration'] as const;
export type TileCategory = typeof tileCategories[number];

export function tileCategory(value: unknown): TileCategory {
  switch (builtinKind(value)) {
    case 'agents': case 'peers': case 'process-manager': return 'Manage';
    case 'profiles': case 'screen.models': case 'tools': case 'sandbox': return 'Configuration';
    default: return 'View';
  }
}

const coreCatalog = {
  sidebar: {title: 'Sidebar', scope: 'Workspace', icon: 'viewColumns', lifecycle: 'retain'},
  chat: {title: 'Chat', scope: 'Session', icon: 'chat', lifecycle: 'slots'},
  files: {title: 'Files', scope: 'Project files and diff', icon: 'folder', lifecycle: 'pause'},
  terminal: {title: 'Terminal', scope: 'Local project or remote shell', icon: 'script', lifecycle: 'own'},
  'process-manager': {title: 'Process Manager', scope: 'Workspace', icon: 'arrowsUpDown', lifecycle: 'own'},
  surfaces: {...surfaceTiles.surfaces, scope: 'Session or shared'},
  agents: {title: 'Agents', scope: 'Session', icon: 'viewColumns', lifecycle: 'own'},
  session: {title: 'Session', scope: 'Decisions, activity, jobs, notes and history', icon: 'arrowsUpDown', lifecycle: 'own'},
  btw: {title: 'Side questions', scope: 'OMP session', icon: 'chat', lifecycle: 'own'},
  tools: {title: 'Tools', scope: 'App and harnesses', icon: 'wrench', lifecycle: 'pause'},
  sandbox: {title: 'Sandbox', scope: 'App and OMP workers', icon: 'folder', lifecycle: 'pause'},
  'screen.models': {title: 'OMP editor', scope: 'Models, providers, agents and workflows', icon: 'viewColumns', lifecycle: 'pause'},
  profiles: {title: 'Workspace manager', scope: 'Profiles, appearance and buttons', icon: 'wrench', lifecycle: 'pause'},
  peers: {title: 'Peers', scope: 'Workspace', icon: 'arrowsUpDown', lifecycle: 'pause'},
  blank: {title: 'Blank', scope: 'Workspace', icon: 'viewColumns', lifecycle: 'pause'},
} satisfies Record<CoreTile, {title: string; scope: string; icon: TileIcon; lifecycle: TileLifecycle}>;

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
  return scope ? `${scope} · ${action}` : action;
}
