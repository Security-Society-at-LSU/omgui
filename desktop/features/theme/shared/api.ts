import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

interface ThemeRecipe {
  states: number[];
  faces: Record<string, string>[];
  solidBg?: string;
}

export interface ThemeTarget {
  profileSlug: string;
  revision: string;
  systemDark: boolean;
}

export interface ThemeSnapshot {
  target: ThemeTarget | null;
  schemaVersion: 1;
  revision: string;
  active: string;
  profileName: string | null;
  variant: 'light' | 'dark';
  choices: {id: string; name: string; extends?: string | null}[];
  values: Record<string, string>;
  recipes: Record<string, ThemeRecipe>;
  overrides: Record<string, string>;
  sources: Record<string, string>;
  notices: string[];
  assets: {kind: 'font' | 'image' | 'icon'; name: string; url: string; weight?: string; style?: string; stretch?: string}[];
}
export type ThemeEdit =
  | {kind: 'select' | 'delete'; id: string}
  | {kind: 'override'; key: string; value: string | null}
  | {kind: 'plain'; value: boolean}
  | {kind: 'save'; id: string; name: string; includeSizing: boolean; extend: boolean}
  | {kind: 'export'; id: string; name: string};
export interface ThemeEditRequest {target: ThemeTarget; command: ThemeEdit}
export type ThemeDraftEdit = Extract<ThemeEdit, {kind: 'override' | 'plain'}> | {kind: 'select'; id: string};
export interface ThemeDraftRequest {target: ThemeTarget; commands: ThemeDraftEdit[]}
export type ThemeApi = ApiFor<typeof themeRequests>;

function parseCommand(action: unknown): ThemeEdit {
  if (!action || typeof action !== 'object' || Array.isArray(action)) throw new TypeError('Expected one theme edit');
  const e = action as Record<string, unknown>;
  const id = typeof e.id === 'string' && e.id.length <= 128 && /^[a-z0-9-]+$/.test(e.id) ? e.id : null;
  const name = typeof e.name === 'string' && e.name.trim().length > 0 && e.name.length <= 256 && !e.name.includes('\0') ? e.name : null;
  switch (e.kind) {
    case 'select': case 'delete': if (id) return {kind: e.kind, id}; break;
    case 'override':
      if (typeof e.key === 'string' && e.key.length <= 160 && /^[a-z][a-z0-9_]*(?:\.[a-z0-9_]+)+$/.test(e.key) &&
        (e.value === null || (typeof e.value === 'string' && e.value.length <= 4096 && !e.value.includes('\0')))) {
        return {kind: e.kind, key: e.key, value: e.value};
      }
      break;
    case 'plain': if (typeof e.value === 'boolean') return {kind: e.kind, value: e.value}; break;
    case 'export': if (id && name) return {kind: e.kind, id, name}; break;
    case 'save': if (id && name && typeof e.includeSizing === 'boolean' && typeof e.extend === 'boolean') {
      return {kind: e.kind, id, name, includeSizing: e.includeSizing, extend: e.extend};
    }
  }
  throw new TypeError('Invalid theme edit');
}

function parseTarget(target?: Partial<ThemeTarget>): ThemeTarget {
  if (!target || typeof target.profileSlug !== 'string' || !/^[a-z0-9-]{1,128}$/.test(target.profileSlug)
    || typeof target.revision !== 'string' || !/^[a-f0-9]{16}$/.test(target.revision)
    || typeof target.systemDark !== 'boolean') throw new TypeError('Invalid theme target');
  const {profileSlug, revision, systemDark} = target;
  return {profileSlug, revision, systemDark};
}

function parseEdit([request]: readonly unknown[]): [ThemeEditRequest] {
  const {target, command} = (request ?? {}) as Partial<ThemeEditRequest>;
  return [{target: parseTarget(target), command: parseCommand(command)}];
}

function parseDraft([request]: readonly unknown[]): [ThemeDraftRequest] {
  const {target, commands} = (request ?? {}) as Partial<ThemeDraftRequest>;
  if (!Array.isArray(commands) || commands.length > 512) throw new TypeError('Invalid theme draft');
  return [{target: parseTarget(target), commands: commands.map(value => {
    const command = parseCommand(value);
    if (command.kind === 'select' || command.kind === 'override' || command.kind === 'plain') return command as ThemeDraftEdit;
    throw new TypeError('Theme files cannot be changed from a draft');
  })}];
}

export const themeRequests = defineRequests({
  themeRead: request<ThemeSnapshot | null, [dark: boolean, revision?: string]>(null, (args) => {
    const [dark, revision] = args;
    if (args.length < 1 || args.length > 2 || typeof dark !== 'boolean' ||
      !(revision === undefined || (typeof revision === 'string' && revision.length <= 256))) throw new TypeError('Invalid theme read');
    return revision === undefined ? [dark] : [dark, revision];
  }),
  themePreview: request<ThemeSnapshot, [draft: ThemeDraftRequest]>(1, parseDraft),
  themeEdit: request<void, [edit: ThemeEditRequest]>(1, parseEdit),
});
