import {
  buttonActionKinds, buttonConditions, importedPolicyViolation, type GuardedAction,
  isValidControlId, isValidProfileSlug, type ButtonAction, type PreparedButton, type ProfileButton, type ProfileOrigin,
} from '../../profiles/shared/api';
import {isPaneShortcut, KEYMAP, parseShortcut, sameShortcut, type KeyChord, type LayoutShortcutId} from '../../../ui/keymap';
import {resolveTileId, type Tile} from '../../tiling/shared/api';
import type {NavigationCommand} from '../../sessions/renderer/api';
import type {SessionActionResult} from '../../composer/renderer/api';

const THEME_OVERRIDE_KEY_RE = /^[a-z][a-z0-9_]*(?:\.[a-z0-9_]+)+$/;
const MAX_THEME_OVERRIDE_VALUE_BYTES = 4096;

type Effect = (host: RendererActionHost) => void | Promise<void | SessionActionResult>;
type Step = {run: Effect; shell: boolean} | {reason: string};
const emptyStep: Step = {run: () => {}, shell: false};

type PreparedButtonAnalysis =
  | {runnable: false; reason: string}
  | {runnable: true; actions: Effect[]; needsConfirmation: boolean};

export interface RendererActionHost {
  openTile(tile: Tile): void;
  openWorkspace(field: 'profiles' | 'appearance' | 'buttons'): void;
  openDiff(): void;
  closeTile(tile: Tile): void;
  focusTile(tile: Tile): void;
  closeActiveTile(): void;
  maximizeActivePane(): void;
  resetLayout(): void;
  runLayoutCommand(command: LayoutShortcutId): void;
  navigate(command: NavigationCommand): void;
  focusSidebarSearch(): void;
  toggleSessionPin(): Promise<SessionActionResult>;
  showKeymap(): void;
  openPage(page: 'Configs' | 'Harnesses' | 'Updates' | 'Usage' | 'Projects'): void;
  insertDraft(text: string): void;
  sendPrompt(text: string): Promise<SessionActionResult>;
  selectTheme(id: string): Promise<void>;
  setThemeOverride(key: string, value: string): Promise<void>;
  switchProfile(slug: string): Promise<void>;
  notify(text: string): void;
  copyText(text: string): Promise<void>;
  interruptSession(): Promise<SessionActionResult>;
  focusComposer(): void;
  runShell(index: number): Promise<string | null>;
}

const commandDestinations: Readonly<Record<string, string>> = {
  sessions: 'Session → History',
  composer: 'the composer controls',
  harness: 'the composer controls',
  surfaces: 'the Surfaces tile',
  peers: 'the Peers tile',
  projects: 'Projects in the sidebar',
  tools: 'Configs → Tools & MCP',
  agents: 'the Agents tile',
  workflows: 'OMP editor → Workflows',
  sandbox: 'Settings',
  decisions: 'Session → Decisions',
};

const unsupportedCommands = new Set([
  'palette.toggle', 'panel.catalog', 'layout.arrange.toggle', 'tile.add', 'focus.next', 'focus.previous',
  'activity.pins.open', 'project.tabs.toggle', 'appearance.export',
]);
const unsupportedPrefixes = ['tile.arrange.', 'appearance.text.', 'help.', 'chat.pin.', 'chat.load.'];

function unmappableCommandReason(id: string): string {
  const command = `Command \`${id}\``;
  if (unsupportedCommands.has(id) || unsupportedPrefixes.some(prefix => id.startsWith(prefix))) {
    return `${command} uses an unsupported palette, dock or arrange action.`;
  }
  if (id.startsWith('session.goto.') || id.startsWith('panel.tab.')) {
    return `${command} jumps by position in the layout; buttons cannot target positions.`;
  }
  const group = id.substring(0, id.indexOf('.'));
  const destination = id === 'models.model' || id === 'models.sign-in' ? 'Settings → Accounts'
    : Object.hasOwn(commandDestinations, group) ? commandDestinations[group] : undefined;
  return destination ? `${command} is unavailable; use ${destination} instead.` : `${command} has no Electron equivalent.`;
}

const PROFILE_BAR_TAB = /^bar\.[a-z0-9-]+$/;

function mapTile(rawTile: string, method: 'openTile' | 'closeTile' | 'focusTile'): Effect | string {
  const isBar = PROFILE_BAR_TAB.test(rawTile);
  if (method !== 'closeTile') {
    if (isBar) return host => host.openWorkspace('buttons');
    if (rawTile === 'appearance' || rawTile === 'profiles' || rawTile === 'buttons') return host => host.openWorkspace(rawTile);
    if (rawTile === 'diff') return host => host.openDiff();
    if (rawTile === 'screen.projects') return host => host.openPage('Projects');
    if (rawTile === 'usage') return host => host.openPage('Usage');
    if (rawTile === 'harnesses') return host => host.openPage('Harnesses');
    if (rawTile === 'screen.updates') return host => host.openPage('Updates');
  }
  const tile = isBar ? 'profiles' : resolveTileId(rawTile);
  return tile ? host => host[method](tile) : `Tile \`${rawTile}\` does not exist in Electron.`;
}

function mapTheme(id: string): Effect | string {
  return isValidControlId(id) ? host => host.selectTheme(id) : `Invalid theme ID \`${id}\`.`;
}

function mapProfile(slug: string): Effect | string {
  return isValidProfileSlug(slug) ? host => host.switchProfile(slug) : `Invalid profile slug \`${slug}\`.`;
}

function mapCommand(id: string): Effect | string {
  switch (id) {
    case 'session.new':
    case 'session.next':
    case 'session.previous': return host => host.navigate(id);
    case 'session.interrupt': return host => host.interruptSession();
    case 'composer.focus': return host => host.focusComposer();
    case 'project.tab.next': return host => host.navigate('project.next');
    case 'project.tab.previous': return host => host.navigate('project.previous');
    case 'sidebar.search': return host => host.focusSidebarSearch();
    case 'sidebar.pin': return host => host.toggleSessionPin();
    case 'keymap.show': return host => host.showKeymap();
    case 'panel.toggle': return host => host.runLayoutCommand('sidebar.toggle');
    case 'tile.close': return host => host.closeActiveTile();
    case 'tile.maximize': return host => host.maximizeActivePane();
    case 'layout.reset': return host => host.resetLayout();
    case 'panel.agents': return host => host.openTile('agents');
    case 'appearance.open': return host => host.openWorkspace('appearance');
    case 'profiles.open': return host => host.openWorkspace('profiles');
    case 'sidebar.peers': return host => host.openTile('peers');
    case 'models.settings':
    case 'sidebar.tools': return host => host.openPage('Configs');
    case 'updater.open':
    case 'updater.check':
      return host => host.openPage('Updates');
  }
  if (id === 'layout.lock.toggle' || isPaneShortcut(id)) return host => host.runLayoutCommand(id);
  if (id.startsWith('tab.')) return mapTile(id.slice('tab.'.length), 'openTile');
  if (id.startsWith('panel.reveal.')) return mapTile(id.slice('panel.reveal.'.length), 'openTile');
  if (id.startsWith('theme.')) return mapTheme(id.slice('theme.'.length));
  if (id.startsWith('profile.')) {
    const name = id.slice('profile.'.length);
    if (['new', 'import', 'export', 'preview-chat-first'].includes(name)) {
      return `Command \`${id}\` is available in Workspace manager.`;
    }
    return mapProfile(name.replace(/^switch\./, ''));
  }
  return id ? unmappableCommandReason(id) : 'Command step is empty.';
}

function mapAction(action: ButtonAction, index: number): Effect | string {
  const {kind, value} = action;
  switch (kind) {
    case 'set':
      if (!THEME_OVERRIDE_KEY_RE.test(action.key) || action.key.length > 160 || !value ||
          value.length > MAX_THEME_OVERRIDE_VALUE_BYTES || value.includes('\0')) {
        return `Invalid theme override \`${action.key}\`.`;
      }
      return host => host.setThemeOverride(action.key, value);
    case 'shell':
      return async host => {
        const output = await host.runShell(index);
        if (output) host.notify(output);
      };
    case 'prompt': return host => host.sendPrompt(value);
    case 'insert': return host => host.insertDraft(value);
    case 'notify': return host => host.notify(value);
    case 'copy': return host => host.copyText(value);
    case 'open': return mapTile(value, 'openTile');
    case 'close': return mapTile(value, 'closeTile');
    case 'focus': return mapTile(value, 'focusTile');
    case 'theme': return mapTheme(value);
    case 'profile': return mapProfile(value);
    case 'command': return mapCommand(value.trim());
  }
}

export function editAction(action: GuardedAction, selection: string, condition: string | undefined = action.when): GuardedAction {
  const kind = buttonActionKinds.find(item => item === selection) ?? action.kind;
  const when = buttonConditions.find(item => item === condition);
  if (condition && !when) return action;
  const fields = when ? {value: action.value, when} : {value: action.value};
  return kind === 'set' ? {...fields, kind, key: action.kind === 'set' ? action.key : ''} : {...fields, kind};
}

export function mapButtonStep(action: ButtonAction, index: number, origin: ProfileOrigin): Step {
  const reason = origin === 'imported' && importedPolicyViolation(action);
  if (reason) return {reason};
  const shell = action.kind === 'shell';
  if ((shell || action.kind === 'prompt') && !action.value.trim()) return emptyStep;
  const run = mapAction(action, index);
  return typeof run === 'string' ? {reason: run} : {run, shell};
}

function checkSteps(steps: readonly ButtonAction[], origin: ProfileOrigin, actions?: Effect[]) {
  const reasons: string[] = [];
  let hasShell = false;
  steps.forEach((step, index) => {
    const result = mapButtonStep(step, index, origin);
    if ('reason' in result) {
      reasons.push(`${step.kind === 'set' ? step.key : step.value}: ${result.reason}`);
    } else {
      actions?.push(result.run);
      if (result.shell) hasShell = true;
    }
  });
  return {reasons, hasShell};
}

export function analyzePreparedButton(prepared: PreparedButton): PreparedButtonAnalysis {
  const actions: Effect[] = [];
  const {reasons, hasShell} = checkSteps(prepared.actions, prepared.origin, actions);
  if (hasShell && prepared.shellCwd === null) {
    return {runnable: false, reason: 'The button run did not provide a safe shell folder.'};
  }
  if (reasons.length) return {runnable: false, reason: reasons.join(' ')};
  return {runnable: true, actions, needsConfirmation: prepared.origin === 'imported' || hasShell};
}

export function buttonEligibility(
  button: Pick<ProfileButton, 'actions' | 'legacy'>,
  origin: ProfileOrigin = 'local',
) {
  if (button.legacy !== null) {
    return {runnable: false, summary: 'Legacy (disabled)', reasons: ['Recreate this legacy button as actions.']};
  }
  const {reasons, hasShell} = checkSteps(button.actions.filter(action => !action.when), origin);
  const count = `${button.actions.length} action${button.actions.length === 1 ? '' : 's'}`;
  const detail = reasons.length ? ', some actions cannot run here'
    : origin === 'imported' ? ', asks before running'
    : hasShell ? ', shell actions ask before running' : '';
  return {runnable: !reasons.length, summary: count + detail, reasons};
}

export async function executeMappedActions(actions: readonly Effect[], host: RendererActionHost): Promise<void> {
  for (const action of actions) {
    const pending = action(host);
    if (pending && typeof pending.then === 'function') {
      const result = await pending;
      if (typeof result === 'string') throw new Error(result);
    }
  }
}

type ButtonShortcut = {
  readonly keys: KeyChord;
  readonly value: ProfileButton;
  readonly eligibility: ReturnType<typeof buttonEligibility>;
};

export function buttonShortcuts(
  buttons: readonly ProfileButton[],
  platform = '',
  origin: ProfileOrigin = 'local',
) {
  const bindings: ButtonShortcut[] = [];
  const notices: string[] = [];
  for (const button of buttons) {
    if (!button.keys || button.legacy !== null) continue;
    const keys = parseShortcut(button.keys);
    if (!keys) {
      notices.push(`Button \`${button.id}\`: ${button.keys} is not a valid shortcut`);
      continue;
    }
    const builtin = KEYMAP.find(entry => sameShortcut(entry.keys, keys, platform));
    const earlier = bindings.find(binding => sameShortcut(binding.keys, keys, platform));
    if (builtin || earlier) {
      notices.push(`Button \`${button.id}\`: ${button.keys} is already ${builtin ? builtin.label : `Button: ${earlier!.value.label}`}`);
      continue;
    }
    const eligibility = buttonEligibility(button, origin);
    if (!eligibility.runnable) {
      notices.push(`Button \`${button.id}\`: ${eligibility.reasons[0] ?? 'it cannot run here'}`);
      continue;
    }
    bindings.push({keys, value: button, eligibility});
  }
  return {bindings, notices};
}
