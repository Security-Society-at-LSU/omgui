import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

export function splitSelectors(value: string) {
  return value.split(/[\n,]/).map(item => item.trim()).filter(Boolean);
}

type DocumentKind = 'rules' | 'agents' | 'skills' | 'instructions';
export type DocumentTab = Exclude<DocumentKind, 'instructions'> | 'projectInstructions';
export interface DocumentKey {kind: DocumentKind; scope: 'global' | 'project'; name: string}
export interface DocumentRow {key: DocumentKey; path: string; exists: boolean}
export interface PreferencesDocument {text: string; revision: string | null}
export interface RuleEdit {key: DocumentKey; revision: string | null; text: string | null}
export interface PreferencesProject {token: string; label: string}
export interface Selectors {candidates: string[]; fallbacks: string[]}
type ModelRole = ({role: string} & Selectors) | {role: string; error: string};
export interface RoleInventory {target: string; revision: string; roles: ModelRole[]}
export interface ModelRoleEdit {target: string; role: string; before: Selectors; after: Selectors}

export type BusySendMode = 'queue' | 'steer';

export type ComposerGlowSettings = {
  enabled: boolean;
  working: boolean;
  voice: boolean;
  waiting: boolean;
  palette: 'lime' | 'sunset' | 'white' | 'custom';
  colors: [string, string, string];
  source: 'microphone' | 'speech' | 'both';
};

export interface InteropLimits {depth: string; children: string; live: string}

export interface PreferencesSettings {
  defaultHarness: string;
  colorScheme: 'light' | 'dark' | null;
  reduceMotion: boolean | null;
  chatLineLength: number | null;
  chatTextSize: number;
  composerGlow: ComposerGlowSettings;
  busyMessageMode: BusySendMode;
  reportUsage: boolean;
  interopEnabled: boolean;
  interopLimits: InteropLimits;
  harnesses: {
    id: string; label: string; appRules: boolean | null;
    interopInject: boolean | null; interopTarget: boolean | null; interopRestriction: string | null;
    interopCallerRestriction: string | null;
    interopTargetReason: string | null;
    interopAllowUnverified: boolean | null;
    interopLevels: {level: string; status: 'verified' | 'unverified' | 'unsupported'; caveat?: string | null; reason?: string | null}[];
    interopCallerMode: boolean | null;
  }[];
}
export interface ConfiguredTools {
  servers: {name: string; enabled: boolean}[];
  remoteHosts: string[];
}
export type SettingEdit =
  | {kind: 'defaultHarness'; value: string}
  | {kind: 'colorScheme'; value: PreferencesSettings['colorScheme']}
  | {kind: 'reduceMotion'; value: boolean | null}
  | {kind: 'chatLineLength'; value: number | null}
  | {kind: 'chatTextSize'; value: number}
  | {kind: 'composerGlow'; value: ComposerGlowSettings}
  | {kind: 'busyMessageMode'; value: BusySendMode}
  | {kind: 'reportUsage'; value: boolean}
  | {kind: 'interopEnabled'; value: boolean}
  | {kind: 'interopHarness'; harness: string; injection: boolean; value: boolean}
  | {kind: 'interopUnverified'; harness: string; value: boolean}
  | {kind: 'interopCallerMode'; harness: string; value: boolean}
  | {kind: 'interopLimits'; value: InteropLimits}
  | {kind: 'appRules'; harness: string; value: boolean};
export type PreferencesApi = ApiFor<typeof preferencesRequests>;

export interface WindowSettingsApi {
  backgroundMode(): Promise<boolean>;
  setBackgroundMode(enabled: boolean): Promise<void>;
  quitApp(): Promise<void>;
  readonly fastRefresh?: {enabled: boolean; toggle(): Promise<void>};
}

export type ModelRolesProps = {settingsStamp?: string; inEditor?: boolean; onOpenEditor?: () => void};

export const MAX_RULE_BYTES = 256 * 1024;
export const CHAT_LINE_LENGTH_MIN = 20;
export const CHAT_LINE_LENGTH_MAX = 480;
export const CHAT_TEXT_SIZE_MIN = 80;
export const CHAT_TEXT_SIZE_MAX = 200;
export const CHAT_TEXT_SIZE_STEP = 10;
export const CHAT_TEXT_SIZE_DEFAULT = 100;

const maxInteropLimit = '9223372036854775807';
export function parseInteropLimit(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const text = value.trim();
  if (!/^\+?\d+$/.test(text)) return null;
  const digits = text.replace(/^\+?0*/, '') || '0';
  return digits.length < maxInteropLimit.length ||
    digits.length === maxInteropLimit.length && digits <= maxInteropLimit ? digits : null;
}

const utf8 = new TextEncoder();

function record(value: unknown): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new TypeError('Invalid preferences argument');
  return value as Record<string, unknown>;
}

function token(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value !== 'string' || value.length !== 36 || !/^[\da-f]{8}(?:-[\da-f]{4}){3}-[\da-f]{12}$/.test(value)) {
    throw new TypeError('Invalid project selection');
  }
  return value;
}

function tab(value: unknown): Exclude<DocumentTab, 'projectInstructions'> {
  if (value !== 'rules' && value !== 'agents' && value !== 'skills') throw new TypeError('Invalid configuration tab');
  return value;
}

function documentKey(value: unknown): DocumentKey {
  const {kind: rawKind, scope, name} = record(value);
  if (scope !== 'global' && scope !== 'project') throw new TypeError('Invalid configuration scope');
  const kind = rawKind === 'instructions' ? rawKind : tab(rawKind);
  if (typeof name !== 'string' || !name || name.length > 255 || utf8.encode(name).length > 255 || name.startsWith('.') || /[. ]$/.test(name) ||
      /[\/\\:<>"|?*\p{Cc}]/u.test(name) || /^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9¹²³]) *$/i.test(name.split('.')[0])) {
    throw new TypeError('Invalid configuration document name');
  }
  if (kind === 'instructions' && !(name === 'RULES.md' || scope === 'project' && (name === 'AGENTS.md' || name === 'CLAUDE.md')) ||
      kind === 'rules' && !name.endsWith('.md') ||
      kind === 'agents' && !name.endsWith('.md') && !name.endsWith('.md.disabled')) {
    throw new TypeError('Invalid configuration document name');
  }
  return {kind, scope, name};
}

function revisionOf(value: unknown, kind: string): string | null {
  if (value === null) return null;
  if (typeof value !== 'string' || value.length !== 64 || /[^\da-f]/.test(value)) throw new TypeError(`Invalid ${kind} revision`);
  return value;
}

function parseRuleEdit(value: unknown): RuleEdit {
  const {key, revision: rawRevision, text} = record(value);
  const parsed = documentKey(key);
  if (parsed.kind !== 'instructions' && parsed.kind !== 'rules') throw new TypeError('Only rules may be edited');
  const revision = revisionOf(rawRevision, 'rule');
  if (text !== null && (typeof text !== 'string' || text.includes('\0') || text.length > MAX_RULE_BYTES || utf8.encode(text).length > MAX_RULE_BYTES)) {
    throw new TypeError('Rule text must be at most 256 KiB and contain no NUL');
  }
  if (text === null && revision === null) throw new TypeError('There is no saved rule to delete');
  return {key: parsed, revision, text};
}

function identifier(value: unknown): string {
  if (typeof value !== 'string' || !value || value.length > 64 || /[^A-Za-z0-9_-]/.test(value)) {
    throw new TypeError('Invalid role or harness identifier');
  }
  return value;
}

function selectors(value: unknown): Selectors {
  const {candidates, fallbacks} = record(value);
  function list(values: unknown): string[] {
    if (!Array.isArray(values) || values.length > 64) throw new TypeError('Too many model selectors');
    return values.map(v => {
      if (typeof v !== 'string' || !v || v.length > 256 || utf8.encode(v).length > 256 || /[\s,\p{Cc}]/u.test(v)) {
        throw new TypeError('Invalid model selector');
      }
      return v;
    });
  }
  return {candidates: list(candidates), fallbacks: list(fallbacks)};
}

function modelRoleEdit(value: unknown): ModelRoleEdit {
  const {target, role, before, after} = record(value);
  if (typeof target !== 'string' || target.length !== 64 || /[^\da-f]/.test(target)) throw new TypeError('Invalid model role target');
  return {target, role: identifier(role), before: selectors(before), after: selectors(after)};
}

function glowColor(value: unknown): value is string {
  return typeof value === 'string' && /^#[0-9a-fA-F]{6}$/.test(value);
}

function settingEdit(raw: unknown): SettingEdit {
  const edit = record(raw);
  const {kind, value, harness, injection} = edit;
  switch (kind) {
    case 'defaultHarness': return {kind, value: identifier(value)};
    case 'colorScheme':
      if (value === null || value === 'light' || value === 'dark') return {kind, value};
      break;
    case 'reduceMotion':
      if (value === null || typeof value === 'boolean') return {kind, value};
      break;
    case 'chatLineLength':
      if (value === null || typeof value === 'number' && Number.isInteger(value) &&
          value >= CHAT_LINE_LENGTH_MIN && value <= CHAT_LINE_LENGTH_MAX) return {kind, value};
      break;
    case 'chatTextSize':
      if (typeof value === 'number' && Number.isInteger(value) && value >= CHAT_TEXT_SIZE_MIN &&
          value <= CHAT_TEXT_SIZE_MAX && value % CHAT_TEXT_SIZE_STEP === 0) return {kind, value};
      break;
    case 'composerGlow': {
      const {enabled, working, voice, waiting, palette, colors, source} = record(value);
      if (typeof enabled === 'boolean' && typeof working === 'boolean' && typeof voice === 'boolean' &&
          typeof waiting === 'boolean' && (palette === 'lime' || palette === 'sunset' || palette === 'white' || palette === 'custom') &&
          (source === 'microphone' || source === 'speech' || source === 'both') && Array.isArray(colors) &&
          colors.length === 3 && glowColor(colors[0]) && glowColor(colors[1]) && glowColor(colors[2])) {
        return {kind, value: {enabled, working, voice, waiting, palette, colors: [colors[0], colors[1], colors[2]], source}};
      }
      break;
    }
    case 'busyMessageMode':
      if (value === 'queue' || value === 'steer') return {kind, value};
      break;
    case 'reportUsage':
    case 'interopEnabled':
      if (typeof value === 'boolean') return {kind, value};
      break;
    case 'interopHarness':
      if (typeof injection === 'boolean' && typeof value === 'boolean') {
        return {kind, value, harness: identifier(harness), injection};
      }
      break;
    case 'interopUnverified':
      if (typeof value === 'boolean' && Object.keys(edit).length === 3) {
        return {kind, value, harness: identifier(harness)};
      }
      break;
    case 'interopCallerMode':
      if ((harness === 'antigravity' || harness === 'claude-code' || harness === 'codex') &&
          typeof value === 'boolean' && Object.keys(edit).length === 3) {
        return {kind, harness, value};
      }
      break;
    case 'interopLimits': {
      const limits = record(value);
      const depth = parseInteropLimit(limits.depth);
      const children = parseInteropLimit(limits.children);
      const live = parseInteropLimit(limits.live);
      if (depth !== null && children !== null && live !== null) return {kind, value: {depth, children, live}};
      break;
    }
    case 'appRules':
      if (typeof value === 'boolean') return {kind, value, harness: identifier(harness)};
  }
  throw new TypeError('Invalid preference change');
}

export const preferencesRequests = defineRequests({
  preferencesChooseProject: request<PreferencesProject | null>(0, () => []),
  preferencesDocuments: request<DocumentRow[], [project: string | null, tab: DocumentTab]>(2,
    ([project, kind]) => [token(project), kind === 'projectInstructions' ? kind : tab(kind)]),
  preferencesReadDocument: request<PreferencesDocument, [project: string | null, key: DocumentKey]>(2,
    ([project, key]) => [token(project), documentKey(key)]),
  preferencesEditRule: request<PreferencesDocument | null, [project: string | null, edit: RuleEdit]>(2,
    ([project, edit]) => [token(project), parseRuleEdit(edit)]),
  preferencesModelRoles: request<RoleInventory | null, [revision: string | null]>(1, ([revision]) => [revisionOf(revision, 'model role')]),
  preferencesEditModelRole: request<void, [edit: ModelRoleEdit]>(1, ([edit]) => [modelRoleEdit(edit)]),
  preferencesTools: request<ConfiguredTools>(0, () => []),
  preferencesSettings: request<PreferencesSettings>(0, () => []),
  preferencesEditSetting: request<PreferencesSettings | null, [edit: SettingEdit]>(1, ([edit]) => [settingEdit(edit)]),
}, {
  activation: {
    preferencesChooseProject: 'Choosing a project folder requires a user gesture.',
  },
});
