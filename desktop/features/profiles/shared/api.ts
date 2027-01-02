import {fitsUtf8, plainRecord, record, exactRecord as hasExactKeys, utf8Length, utf8Text} from '../../../app/shared/validation';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

export type ProfilePlace = 'topbar' | 'composer' | 'tile';
export type ProfileOrigin = 'local' | 'imported';
export type ProfileButton = ReturnType<typeof parseButton>;

export interface ProfileBar {
  id: string;
  place: ProfilePlace;
  buttons: string[];
}

export type ProfileLayoutTile =
  | {split: 'row' | 'column'; ratio: number; a: ProfileLayoutTile; b: ProfileLayoutTile}
  | {tabs: string[]; active: number};

export type ProfileHiddenStack = ProfileLayout['hidden'][number];
export type ProfileWindowTab = ProfileLayout['windows'][number];
export type ProfileLayout = ReturnType<typeof parseProfileLayout>;
export type ProfileSummary = ProfilesSnapshot['profiles'][number];

export interface ProfileRevisions {
  layout: string;
  controls: string;
}

export interface ActiveProfile {
  slug: string;
  name: string;
  origin: ProfileOrigin;
  layout: ProfileLayout;
  bars: ProfileBar[];
  buttons: ProfileButton[];
  revisions: ProfileRevisions;
}

export type ProfilesSnapshot = ReturnType<typeof parseProfilesSnapshot>;

export interface CreateProfileInput {
  name: string;
  sourceSlug: string;
  chatFirstPreview: boolean;
  layout?: ProfileLayout;
  controls?: ProfileControls;
  appearance?: ProfileAppearanceDraft;
}

interface ProfileAppearanceDraft {
  target: {profileSlug: string; revision: string; systemDark: boolean};
  commands: readonly object[];
}

export type ProfileCreateResult = ReturnType<typeof parseProfileCreateResult>;

export interface ProfileSaveInput {
  slug: string;
  layout?: {revision: string; value: ProfileLayout};
  controls?: {revision: string; buttons: ProfileButton[]; bars: ProfileBar[]};
  appearance?: ProfileAppearanceDraft;
}

export type ProfileExportResult = ReturnType<typeof parseProfileExportResult>;
export type ProfileImportResult = ReturnType<typeof parseProfileImportResult>;

export type ButtonAction =
  | {kind: 'command' | 'prompt' | 'insert' | 'shell' | 'open' | 'close' | 'focus' | 'theme' | 'profile' | 'notify' | 'copy'; value: string}
  | {kind: 'set'; key: string; value: string};

export const buttonActionKinds = [
  'command', 'prompt', 'insert', 'shell', 'open', 'close', 'focus', 'theme', 'profile', 'notify', 'copy', 'set',
] as const satisfies readonly ButtonAction['kind'][];

export const buttonConditions = ['session', 'no-session', 'project', 'no-project', 'busy', 'idle'] as const;
export type GuardedAction = ButtonAction & {when?: typeof buttonConditions[number]};

export function importedPolicyViolation(action: ButtonAction): string | null {
  let command: string;
  switch (action.kind) {
    case 'command': command = action.value; break;
    case 'open': command = `tab.${action.value}`; break;
    case 'theme': command = `theme.${action.value}`; break;
    case 'profile': command = `profile.${action.value}`; break;
    default: return null;
  }
  return command === 'tab.diff' ? null : `Command \`${command}\` is not allowed for imported profiles.`;
}

export type ProfileButtonContext = ReturnType<typeof parseProfileButtonContext>;

export interface PreparedButton {
  id: string;
  origin: ProfileOrigin;
  actions: ButtonAction[];
  shellCwd: string | null;
}

export type ProfilesApi = ApiFor<typeof profilesRequests>;

const RESERVED_SLUGS = new Set([
  'con', 'prn', 'aux', 'nul',
  'com1', 'com2', 'com3', 'com4', 'com5', 'com6', 'com7', 'com8', 'com9',
  'lpt1', 'lpt2', 'lpt3', 'lpt4', 'lpt5', 'lpt6', 'lpt7', 'lpt8', 'lpt9',
]);

export const MAX_CONTROL_ID = 128;

export function isValidControlId(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= MAX_CONTROL_ID &&
    !/[^a-z0-9-]/.test(value);
}

export function isValidProfileSlug(value: unknown): value is string {
  return isValidControlId(value) && !RESERVED_SLUGS.has(value);
}

export const PINNED_COMPOSER_BAR = 'pinned';

export const BAR_PLACE_LABELS: Record<ProfilePlace, string> = {
  topbar: 'Top bar',
  composer: 'Composer',
  tile: 'Workspace manager',
};

export function deriveControlId(label: string): string {
  return label
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean)
    .join('-');
}

export interface ProfileControls {
  buttons: ProfileButton[];
  bars: ProfileBar[];
}

export function removeButton(controls: ProfileControls, id: string): ProfileControls {
  return {
    buttons: controls.buttons.filter(button => button.id !== id),
    bars: controls.bars.map(bar => ({...bar, buttons: bar.buttons.filter(slot => slot !== id)})),
  };
}

const NEW_BAR_IDS: Record<ProfilePlace, string> = {topbar: 'topbar', composer: PINNED_COMPOSER_BAR, tile: 'workspace'};

function uniqueId(base: string, taken: (id: string) => boolean): string {
  let id = base;
  for (let n = 2; taken(id); n++) id = `${base.slice(0, MAX_CONTROL_ID - 4)}-${n}`;
  return id;
}

export function uniqueButtonId(controls: ProfileControls, label: string, own?: string): string {
  const base = deriveControlId(label).slice(0, MAX_CONTROL_ID).replace(/-+$/, '') || 'button';
  return uniqueId(base, id => id !== own && controls.buttons.some(button => button.id === id));
}

function barsInPlace(bars: readonly ProfileBar[], place: ProfilePlace): ProfileBar[] {
  const placed = bars.filter(bar => bar.place === place);
  if (place === 'composer') placed.sort((a, b) => Number(b.id === PINNED_COMPOSER_BAR) - Number(a.id === PINNED_COMPOSER_BAR));
  return placed;
}

export function idsInPlace(bars: readonly ProfileBar[], place: ProfilePlace): string[] {
  return [...new Set(barsInPlace(bars, place).flatMap(bar => bar.buttons))];
}

export function setPlacement(controls: ProfileControls, id: string, place: ProfilePlace, shown: boolean): ProfileControls {
  const placed = idsInPlace(controls.bars, place).includes(id);
  if (placed === shown) return controls;
  if (!shown) {
    return {...controls, bars: controls.bars.map(bar => bar.place === place && bar.buttons.includes(id)
      ? {...bar, buttons: bar.buttons.filter(slot => slot !== id)} : bar)};
  }
  const last = barsInPlace(controls.bars, place).at(-1);
  if (last) {
    return {...controls, bars: controls.bars.map(bar => bar === last ? {...bar, buttons: [...bar.buttons, id]} : bar)};
  }
  const bar = {id: uniqueId(NEW_BAR_IDS[place], candidate => controls.bars.some(other => other.id === candidate)), place, buttons: [id]};
  return {...controls, bars: [...controls.bars, bar]};
}

export function moveInPlace(controls: ProfileControls, id: string, place: ProfilePlace, to: number): ProfileControls {
  const ids = idsInPlace(controls.bars, place);
  const from = ids.indexOf(id);
  const index = Math.min(ids.length - 1, Math.max(0, to));
  if (from < 0 || index === from) return controls;
  ids.splice(index, 0, ...ids.splice(from, 1));
  const seen = new Set<string>();
  const slots = new Map<string, string[]>();
  let next = 0;
  for (const bar of barsInPlace(controls.bars, place)) {
    const size = bar.buttons.filter(slot => !seen.has(slot) && seen.add(slot)).length;
    slots.set(bar.id, ids.slice(next, next += size));
  }
  return {...controls, bars: controls.bars.map(bar => bar.place === place ? {...bar, buttons: slots.get(bar.id)!} : bar)};
}

export const profileGestures = {
  profiles: [
    'profilesExport', 'profilesImport', 'profilesOpenFolder', 'profilesDelete', 'profilesPrepareButton',
  ],
  chat: ['profilesPrepareButton'],
} as const;

export function isShellStep(action: ButtonAction): boolean {
  return action.kind === 'shell' && !!action.value.trim();
}
const MAX_NAME_BYTES = 256;
const MAX_TOOLTIP_BYTES = 512;
const MAX_LAYOUT_DEPTH = 64;
const MAX_LAYOUT_TILES = 64;
const MAX_ACTIONS = 64;
const MAX_ACTION_BYTES = 64 * 1024;
const MAX_PLAN_PATH_BYTES = 4096;
const MAX_CONTEXT_TEXT_BYTES = 512;
const MAX_CONTEXT_SESSION_BYTES = 256;
const PLAN_ID_RE = /^[A-Za-z0-9._:-]{1,128}$/;

function parseProfileSlug(value: unknown): string {
  if (!isValidProfileSlug(value)) throw new TypeError('Invalid profile slug');
  return value;
}

function parsePlanId(value: unknown): string {
  if (typeof value !== 'string' || !PLAN_ID_RE.test(value)) throw new TypeError('Invalid button run ID');
  return value;
}

function parseControlId(value: unknown, kind: string): string {
  if (!isValidControlId(value)) throw new TypeError(`Invalid ${kind} ID`);
  return value;
}

function parseSingleLineText(value: unknown, maxBytes: number, label: string): string {
  if (typeof value !== 'string' || /[\p{Cc}\uD800-\uDFFF]/u.test(value) || !fitsUtf8(value, maxBytes)) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

function parseProfileName(value: unknown): string {
  const text = parseSingleLineText(value, MAX_NAME_BYTES, 'profile name').trim();
  if (!text) throw new TypeError('Profile name must not be empty');
  return text;
}

function parseStoredText(value: unknown, maxBytes: number, label: string): string {
  if (typeof value !== 'string' || !fitsUtf8(value, maxBytes)) throw new TypeError(`Invalid ${label}`);
  return value;
}

function parseStoredName(value: unknown): string {
  return parseStoredText(value, MAX_NAME_BYTES * 4, 'profile name');
}

function parseOptionalSingleLine(value: unknown, maxBytes: number, label: string): string | null {
  if (value === null) return null;
  const trimmed = parseSingleLineText(value, maxBytes, label).trim();
  return trimmed || null;
}

function parsePlace(value: unknown): ProfilePlace {
  if (value === 'topbar' || value === 'composer' || value === 'tile') return value;
  throw new TypeError('Invalid bar placement');
}

function parseAxis(value: unknown): 'row' | 'column' {
  if (value === 'row' || value === 'column') return value;
  throw new TypeError('Invalid layout axis');
}

function parseRatio(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0 || value >= 1) {
    throw new TypeError('Invalid layout ratio');
  }
  return Math.min(0.95, Math.max(0.05, value));
}

function parseTabList(value: unknown): string[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > MAX_LAYOUT_TILES) {
    throw new TypeError('Invalid layout tabs');
  }
  return value.map(item => {
    const tab = parseSingleLineText(item, MAX_NAME_BYTES, 'layout tab').trim();
    if (!tab) throw new TypeError('Invalid layout tab');
    return tab;
  });
}

function parseLayoutTile(value: unknown, depth: number, counter: {count: number}): ProfileLayoutTile {
  if (depth >= MAX_LAYOUT_DEPTH) throw new TypeError('Layout is too deeply nested');
  const obj = record(value, 'layout node');
  if (Object.hasOwn(obj, 'split')) {
    const {split, ratio, a, b} = hasExactKeys(obj, ['split', 'ratio', 'a', 'b'], 'Invalid layout split');
    return {
      split: parseAxis(split),
      ratio: parseRatio(ratio),
      a: parseLayoutTile(a, depth + 1, counter),
      b: parseLayoutTile(b, depth + 1, counter),
    };
  }
  const {tabs, active} = hasExactKeys(obj, ['tabs', 'active'], 'Invalid layout pane');
  const parsedTabs = parseTabList(tabs);
  counter.count += parsedTabs.length;
  if (counter.count > MAX_LAYOUT_TILES) throw new TypeError('Layout has too many tiles');
  if (typeof active !== 'number' || !Number.isInteger(active) || active < 0 || active >= parsedTabs.length) {
    throw new TypeError('Invalid layout active tab index');
  }
  return {tabs: parsedTabs, active};
}

export function parseProfileLayout(value: unknown) {
  const {main, hidden, windows} = hasExactKeys(value, ['main', 'hidden', 'windows'], 'Invalid profile layout');
  const counter = {count: 0};
  const parsedMain = parseLayoutTile(main, 0, counter);
  if (!Array.isArray(hidden) || hidden.length > MAX_LAYOUT_TILES) throw new TypeError('Invalid hidden layout');
  const parsedHidden = hidden.map(item => {
    const entry = hasExactKeys(item, ['tabs', 'active', 'beside', 'besideEnd', 'axis', 'after', 'ratio'], 'Invalid hidden stack');
    const tabs = parseTabList(entry.tabs);
    counter.count += tabs.length;
    if (counter.count > MAX_LAYOUT_TILES) throw new TypeError('Layout has too many tiles');
    if (typeof entry.active !== 'number' || !Number.isInteger(entry.active) || entry.active < 0 || entry.active >= tabs.length) {
      throw new TypeError('Invalid hidden stack active tab');
    }
    const beside = parseSingleLineText(entry.beside, MAX_NAME_BYTES, 'hidden anchor').trim();
    if (!beside) throw new TypeError('Invalid hidden anchor');
    const besideEnd = entry.besideEnd === null
      ? null
      : parseSingleLineText(entry.besideEnd, MAX_NAME_BYTES, 'hidden anchor end').trim() || null;
    if (typeof entry.after !== 'boolean') throw new TypeError('Invalid hidden stack placement');
    return {
      tabs,
      active: entry.active,
      beside,
      besideEnd,
      axis: parseAxis(entry.axis),
      after: entry.after,
      ratio: parseRatio(entry.ratio),
    };
  });
  if (!Array.isArray(windows) || windows.length > MAX_LAYOUT_TILES) throw new TypeError('Invalid detached windows');
  const parsedWindows = windows.map(item => {
    const entry = hasExactKeys(item, ['tab', 'width', 'height'], 'Invalid detached window');
    const tab = parseSingleLineText(entry.tab, MAX_NAME_BYTES, 'window tab').trim();
    if (!tab || typeof entry.width !== 'number' || !Number.isFinite(entry.width) || entry.width <= 0 ||
        typeof entry.height !== 'number' || !Number.isFinite(entry.height) || entry.height <= 0) {
      throw new TypeError('Invalid detached window');
    }
    return {tab, width: entry.width, height: entry.height};
  });
  return {main: parsedMain, hidden: parsedHidden, windows: parsedWindows};
}

function parseButton(value: unknown, stored: boolean) {
  const raw = hasExactKeys(
    value,
    ['id', 'label', 'icon', 'tooltip', 'keys', 'iconOnly', 'actions', 'legacy'],
    'Invalid profile button',
  );
  const id = parseControlId(raw.id, 'button');
  const label = stored
    ? parseStoredText(raw.label, MAX_NAME_BYTES * 4, 'button label').trim() || id
    : parseProfileName(raw.label);
  const icon = parseOptionalSingleLine(raw.icon, MAX_CONTROL_ID, 'button icon');
  const tooltip = parseOptionalSingleLine(raw.tooltip, MAX_TOOLTIP_BYTES, 'button tooltip');
  const keys = parseOptionalSingleLine(raw.keys, MAX_CONTROL_ID, 'button shortcut');
  if (typeof raw.iconOnly !== 'boolean') throw new TypeError('Invalid button iconOnly flag');
  if (!Array.isArray(raw.actions) || raw.actions.length > MAX_ACTIONS) throw new TypeError('Invalid button actions');
  const legacy = raw.legacy === null ? null : parseStoredText(raw.legacy, MAX_ACTION_BYTES, 'legacy source');
  if (legacy !== null ? !stored || raw.actions.length !== 0 : !raw.actions.length) {
    throw new TypeError('Buttons must contain actions only. Legacy buttons cannot be saved.');
  }
  const actions = raw.actions.map(item => parseButtonAction(item, true));
  const bytes = actions.reduce((sum, action) => sum + utf8Length(action.value) +
    (action.kind === 'set' ? utf8Length(action.key) : 0), 0);
  if (bytes > 256 * 1024) throw new TypeError('Button actions exceed 256 KiB');
  return {id, label, icon, tooltip, keys, iconOnly: raw.iconOnly, actions, legacy};
}

function parseProfileBar(value: unknown): ProfileBar {
  const b = hasExactKeys(value, ['id', 'place', 'buttons'], 'Invalid profile bar');
  if (!Array.isArray(b.buttons)) throw new TypeError('Invalid bar buttons');
  return {
    id: parseControlId(b.id, 'bar'),
    place: parsePlace(b.place),
    buttons: b.buttons.map(btn => parseControlId(btn, 'button')),
  };
}

function parseRevision(value: unknown, label: string): string {
  if (typeof value !== 'string' || !/^[0-9a-f]{64}$/.test(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

function parseProfileRevisions(value: unknown): ProfileRevisions {
  const r = hasExactKeys(value, ['layout', 'controls'], 'Invalid profile revisions');
  return {
    layout: parseRevision(r.layout, 'layout revision'),
    controls: parseRevision(r.controls, 'controls revision'),
  };
}

export function parseProfilesSnapshot(raw: unknown) {
  const obj = hasExactKeys(raw, ['activeSlug', 'profiles', 'active', 'activeError', 'notices'], 'Invalid profiles snapshot');
  const activeSlug = parseProfileSlug(obj.activeSlug);
  if (!Array.isArray(obj.profiles)) throw new TypeError('Invalid profiles list');
  const profiles = obj.profiles.map(item => {
    const row = hasExactKeys(item, ['slug', 'name', 'isActive'], 'Invalid profile row');
    if (typeof row.isActive !== 'boolean') throw new TypeError('Invalid profile active flag');
    return {
      slug: parseProfileSlug(row.slug),
      name: parseStoredName(row.name),
      isActive: row.isActive,
    };
  });
  let active: ActiveProfile | null = null;
  if (obj.active !== null) {
    const a = hasExactKeys(
      obj.active,
      ['slug', 'name', 'origin', 'layout', 'bars', 'buttons', 'revisions'],
      'Invalid active profile',
    );
    if ((a.origin !== 'local' && a.origin !== 'imported') || !Array.isArray(a.bars) || !Array.isArray(a.buttons)) {
      throw new TypeError('Invalid active profile');
    }
    active = {
      slug: parseProfileSlug(a.slug),
      name: parseStoredName(a.name),
      origin: a.origin,
      layout: parseProfileLayout(a.layout),
      bars: a.bars.map(parseProfileBar),
      buttons: a.buttons.map(button => parseButton(button, true)),
      revisions: parseProfileRevisions(a.revisions),
    };
  }
  if (obj.activeError !== null && typeof obj.activeError !== 'string') throw new TypeError('Invalid active error');
  if (!Array.isArray(obj.notices) || !obj.notices.every(n => typeof n === 'string')) throw new TypeError('Invalid profile notices');
  return {
    activeSlug,
    profiles,
    active,
    activeError: obj.activeError,
    notices: obj.notices,
  };
}

export function parseProfileCreateResult(raw: unknown) {
  const obj = hasExactKeys(raw, ['createdSlug', 'snapshot'], 'Invalid create profile result');
  return {createdSlug: parseProfileSlug(obj.createdSlug), snapshot: parseProfilesSnapshot(obj.snapshot)};
}

export function parseProfileExportResult(raw: unknown) {
  const obj = hasExactKeys(raw, ['path', 'warnings'], 'Invalid export profile result');
  if (typeof obj.path !== 'string' || !Array.isArray(obj.warnings) || !obj.warnings.every(w => typeof w === 'string')) {
    throw new TypeError('Invalid export profile result');
  }
  return {path: obj.path, warnings: obj.warnings};
}

export function parseProfileImportResult(raw: unknown) {
  const obj = hasExactKeys(raw, ['slug', 'warnings', 'snapshot'], 'Invalid import profile result');
  if (!Array.isArray(obj.warnings) || !obj.warnings.every(w => typeof w === 'string')) {
    throw new TypeError('Invalid import profile result');
  }
  return {
    slug: parseProfileSlug(obj.slug),
    warnings: obj.warnings,
    snapshot: parseProfilesSnapshot(obj.snapshot),
  };
}

export function parseProfileButtonContext(value: unknown) {
  const obj = hasExactKeys(value, ['session', 'project'], 'Invalid button context');
  const session = obj.session === null
    ? null
    : parseSingleLineText(obj.session, MAX_CONTEXT_SESSION_BYTES, 'button context session');
  const project = obj.project === null
    ? null
    : parseSingleLineText(obj.project, MAX_CONTEXT_TEXT_BYTES, 'button context project');
  return {session, project};
}

function parseButtonAction(value: unknown, guarded: boolean): GuardedAction {
  const rawKind = record(value, 'button action').kind;
  const kind = buttonActionKinds.find(candidate => candidate === rawKind);
  if (!kind) throw new TypeError('Invalid button action');
  const fields = kind === 'set' ? ['kind', 'key', 'value'] : ['kind', 'value'];
  const raw = hasExactKeys(value, fields, 'Invalid button action', guarded ? 'when' : undefined);
  const multiline = kind === 'prompt' || kind === 'insert' || kind === 'shell' || kind === 'copy' || kind === 'notify' || kind === 'set';
  const text = multiline ? utf8Text(raw.value, kind === 'shell' ? MAX_ACTION_BYTES : 16 * 1024, 'button action')
    : parseSingleLineText(raw.value, kind === 'command' ? 16 * 1024 : MAX_NAME_BYTES, 'button action');
  if (multiline && /[\x01-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/.test(text)) throw new TypeError('Invalid button action');
  if (kind === 'command' && (!text.trim() || text.trimStart().startsWith('button.'))) {
    throw new TypeError('Empty and nested button commands are not allowed');
  }
  if (kind === 'profile') parseProfileSlug(text);
  const action: GuardedAction = kind === 'set'
    ? {kind, key: parseSingleLineText(raw.key, 512, 'button action key'), value: text}
    : {kind, value: text};
  if (action.kind === 'set' && !action.key.trim()) throw new TypeError('Invalid button action key');
  if (Object.hasOwn(raw, 'when')) {
    const when = buttonConditions.find(condition => condition === raw.when);
    if (!when) throw new TypeError('Invalid button action condition');
    action.when = when;
  }
  return action;
}

export function parsePreparedButton(raw: unknown): PreparedButton {
  const obj = hasExactKeys(raw, ['id', 'origin', 'actions', 'shellCwd'], 'Invalid prepared button');
  if (obj.origin !== 'local' && obj.origin !== 'imported') throw new TypeError('Invalid prepared button');
  if (!Array.isArray(obj.actions) || obj.actions.length > MAX_ACTIONS) {
    throw new TypeError('Invalid prepared button actions');
  }
  const shellCwd = obj.shellCwd === null
    ? null
    : (() => {
      const cwd = parseSingleLineText(obj.shellCwd, MAX_PLAN_PATH_BYTES, 'button shell folder');
      if (!cwd) throw new TypeError('Invalid button shell folder');
      return cwd;
    })();
  return {
    id: parsePlanId(obj.id),
    origin: obj.origin,
    actions: obj.actions.map(item => parseButtonAction(item, false)),
    shellCwd,
  };
}

function onlyKeys(value: unknown, keys: readonly string[], message: string) {
  const obj = plainRecord(value, message);
  if (Reflect.ownKeys(obj).some(key => typeof key !== 'string' || !keys.includes(key))) throw new TypeError(message);
  return obj;
}

function parseControls(section: Record<string, unknown>): ProfileControls {
  if (!Array.isArray(section.buttons) || !Array.isArray(section.bars)) throw new TypeError('Invalid profile controls');
  return {buttons: section.buttons.map(button => parseButton(button, true)), bars: section.bars.map(parseProfileBar)};
}

function parseAppearance(value: unknown): ProfileAppearanceDraft {
  const {target, commands} = hasExactKeys(value, ['target', 'commands'], 'Invalid appearance draft');
  const {profileSlug, revision, systemDark} = hasExactKeys(target, ['profileSlug', 'revision', 'systemDark'], 'Invalid appearance draft');
  if (typeof revision !== 'string' || !/^[0-9a-f]{16}$/.test(revision) || typeof systemDark !== 'boolean' ||
    !Array.isArray(commands) || commands.length > 512) throw new TypeError('Invalid appearance draft');
  return {
    target: {profileSlug: parseProfileSlug(profileSlug), revision, systemDark},
    commands: commands.map(command => plainRecord(command, 'appearance change')),
  };
}

function parseCreateProfileInput(value: unknown): CreateProfileInput {
  const obj = onlyKeys(value, ['name', 'sourceSlug', 'chatFirstPreview', 'layout', 'controls', 'appearance'], 'Invalid create profile input');
  if (!['name', 'sourceSlug', 'chatFirstPreview'].every(key => Object.hasOwn(obj, key))) throw new TypeError('Invalid create profile input');
  if (typeof obj.chatFirstPreview !== 'boolean') throw new TypeError('Invalid chat-first preview flag');
  const result: CreateProfileInput = {
    name: parseProfileName(obj.name),
    sourceSlug: parseProfileSlug(obj.sourceSlug),
    chatFirstPreview: obj.chatFirstPreview,
  };
  if (obj.layout !== undefined) result.layout = parseProfileLayout(obj.layout);
  if (obj.controls !== undefined) {
    result.controls = parseControls(hasExactKeys(obj.controls, ['buttons', 'bars'], 'Invalid create profile input'));
  }
  if (obj.appearance !== undefined) result.appearance = parseAppearance(obj.appearance);
  return result;
}

function parseProfileSaveInput(value: unknown): ProfileSaveInput {
  const obj = onlyKeys(value, ['slug', 'layout', 'controls', 'appearance'], 'Invalid profile save input');
  const result: ProfileSaveInput = {slug: parseProfileSlug(obj.slug)};
  if (Object.hasOwn(obj, 'layout')) {
    const section = hasExactKeys(obj.layout, ['revision', 'value'], 'Invalid layout save');
    result.layout = {
      revision: parseRevision(section.revision, 'layout revision'),
      value: parseProfileLayout(section.value),
    };
  }
  if (Object.hasOwn(obj, 'controls')) {
    const section = hasExactKeys(obj.controls, ['revision', 'buttons', 'bars'], 'Invalid controls save');
    result.controls = {revision: parseRevision(section.revision, 'controls revision'), ...parseControls(section)};
  }
  if (Object.hasOwn(obj, 'appearance')) result.appearance = parseAppearance(obj.appearance);
  if (!result.layout && !result.controls && !result.appearance) throw new TypeError('Invalid profile save input');
  return result;
}

function parseActionIndex(value: unknown): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value >= MAX_ACTIONS) {
    throw new TypeError('Invalid button action index');
  }
  return value;
}

export const profilesRequests = defineRequests({
  profilesSnapshot: request<ProfilesSnapshot>(0, () => []),
  profilesSwitch: request<ProfilesSnapshot, [slug: string]>(1, ([slug]) => [parseProfileSlug(slug)]),
  profilesCreate: request<ProfileCreateResult, [input: CreateProfileInput]>(1, ([input]) => [parseCreateProfileInput(input)]),
  profilesRename: request<ProfilesSnapshot, [slug: string, name: string]>(2, ([slug, name]) => [parseProfileSlug(slug), parseProfileName(name)]),
  profilesDelete: request<ProfilesSnapshot, [slug: string]>(1, ([slug]) => [parseProfileSlug(slug)]),
  profilesSave: request<ProfilesSnapshot, [input: ProfileSaveInput]>(1, ([input]) => [parseProfileSaveInput(input)]),
  profilesExport: request<ProfileExportResult | null, [slug: string]>(1, ([slug]) => [parseProfileSlug(slug)]),
  profilesImport: request<ProfileImportResult | null>(0, () => []),
  profilesOpenFolder: request<void>(0, () => []),
  profilesPrepareButton: request<PreparedButton, [slug: string, id: string, context: ProfileButtonContext]>(3, ([slug, id, context]) => [
    parseProfileSlug(slug), parseControlId(id, 'button'), parseProfileButtonContext(context),
  ]),
  profilesConfirmButton: request<PreparedButton, [planId: string]>(1, ([planId]) => [parsePlanId(planId)]),
  profilesRunButtonShell: request<string | null, [planId: string, index: number]>(2, ([planId, index]) => [
    parsePlanId(planId), parseActionIndex(index),
  ]),
  profilesFinishButton: request<void, [planId: string]>(1, ([planId]) => [parsePlanId(planId)]),
}, {
  gesture: {
    profilesExport: 'Exporting a profile requires a user gesture.',
    profilesImport: 'Importing a profile requires a user gesture.',
    profilesOpenFolder: 'Opening the profile folder requires a user gesture.',
    profilesDelete: 'Deleting a profile requires a user gesture.',
    profilesPrepareButton: 'Running a profile button requires a user gesture.',
  },
});
