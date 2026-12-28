import {fitsUtf8, record, plainText, int, flag as bool} from '../../../app/shared/validation';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

export const PLUGIN_HARNESSES = ['codex', 'claude', 'omp', 'antigravity', 'opencode'] as const;
export type PluginHarness = (typeof PLUGIN_HARNESSES)[number];
const PLUGIN_ACTIONS = ['addMarketplace', 'install', 'update', 'remove', 'enable', 'disable'] as const;
export type PluginActionKind = (typeof PLUGIN_ACTIONS)[number];
export type ServerAction = 'start' | 'stop' | 'restart' | 'remove';
export type Availability = 'ready' | 'notConfigured' | 'unavailable';

export interface ProviderStatus {kind: string; label: string; availability: Availability; detail: string}
export interface ToolRow {name: string; description: string; enabled: boolean; details: ProviderStatus[]}
export interface ToolGroup {key: 'harness' | 'app'; title: string; tools: ToolRow[]; note: string | null}
export interface ServerRow {
  name: string;
  transport: string;
  status: 'running' | 'starting' | 'stopped' | 'error';
  error: string | null;
  hosted: boolean;
  surface: boolean;
  note: string | null;
  tools: ToolRow[];
}
export interface RemoteHostRow {
  alias: string;
  host: string;
  user: string | null;
  port: number | null;
  proxyJump: string | null;
  allowedPaths: string[];
  readOnly: boolean;
  commands: boolean;
  autoApprove: boolean;
}
export interface PeerRow {key: string; name: string; builtin: boolean; tools: [string, string][]}
export interface HostPrompt {id: number; title: string; body: string; options: string[]}
export type HostPromptAnswer = 'Trust' | 'Reject';
export interface ToolsSnapshot {
  project: string;
  projects: string[];
  groups: ToolGroup[];
  servers: ServerRow[];
  serversError: string | null;
  hosts: RemoteHostRow[];
  peers: PeerRow[];
  peersError: string | null;
}
export interface ToolId {server: string; tool: string}
export interface FormResult {errors?: Record<string, string>; notice?: string | null}
export interface ServerForm {name: string; http: boolean; command: string; url: string}
export interface HostForm {alias: string; hostname: string; user: string; port: string}
export interface HostLimits {readOnly: boolean; commands: boolean; autoApprove: boolean; allowedPaths: string[]}
export type HostLimitsResult = {status: 'canceled'} | {status: 'saved'; notice: string | null};
export interface ImportRow {index: number; app: string; file: string; name: string; exists: boolean}
export interface ImportScan {scan: number; entries: ImportRow[]; errors: string[]}
export interface ImportResult {index: number; outcome: 'imported' | 'duplicate' | 'unsupported'; detail: string}
export interface AuditRow {id: number; atMs: number; sessionId: string; action: string; target: string; outcome: string; detail: string}

export interface Capability {kind: PluginActionKind; label: string; mode: 'native' | 'handoff' | 'unavailable'; text: string | null}
export interface PluginDetails {
  components: {kind: string; label: string; name: string}[] | null;
  componentsError: string | null;
  facts: [string, string][];
  warnings: string[];
}
export interface PluginRow {
  id: string;
  name: string;
  catalog: string | null;
  version: string | null;
  scope: string | null;
  description: string | null;
  publisher: string | null;
  homepage: string | null;
  source: string | null;
  installed: 'no' | 'enabled' | 'disabled' | 'installed' | 'configured';
  details: PluginDetails | null;
  capabilities: Capability[];
}
export interface PluginListing {harness: PluginHarness; label: string; cwd: string; rows: PluginRow[]; notices: string[]; capabilities: Capability[]}
export interface PluginAction {harness: PluginHarness; kind: PluginActionKind; target: string; scope: string | null; previous?: string}
export interface PluginPreview {
  id: number;
  harness: PluginHarness;
  label: string;
  kind: PluginActionKind;
  title: string;
  operation: 'command' | 'config';
  command: string;
  cwd: string;
  effects: string[];
  warnings: string[];
  reload: string | null;
}
export interface PluginOutcome {harness: PluginHarness; ok: boolean; summary: string; code: number | null; stderr: string; reload: string | null}

export interface SandboxSettings {
  dockerImage: string;
  dockerNetwork: boolean;
  firecrackerKernel: string;
  firecrackerRootfs: string;
  vmDisk: string;
  vmKernel: string;
  sshHosts: string[];
}
type SandboxRunState = 'running' | 'finished' | 'failed';
export interface SandboxRun {
  run: number;
  parent: string;
  worker: string;
  kind: string;
  label: string;
  task: string;
  isolated: boolean;
  workspace: string;
  state: SandboxRunState;
  error: string | null;
  files: number;
  added: number;
  removed: number;
  pending: boolean;
  applied: boolean;
}
interface SandboxFile {path: string; added: number; removed: number; binary: boolean}
export interface SandboxRunDetail {
  run: number;
  parent: string;
  worker: string;
  kind: string;
  label: string;
  task: string;
  isolated: boolean;
  workspace: string;
  state: SandboxRunState;
  error: string | null;
  finalMessage: string | null;
  files: SandboxFile[];
  filesTotal: number;
  patch: string | null;
  patchTruncated: boolean;
  pending: boolean;
  applied: boolean;
}
export interface SandboxSnapshot {
  settings: SandboxSettings;
  revision: string;
  defaultImage: string;
  isolationBackend: 'ovnfs' | 'git worktree';
  statuses: ProviderStatus[];
  runs: SandboxRun[];
}

export type ToolsApi = ApiFor<typeof toolsRequests>;

export const toolGestures = {
  tools: [
    'toolsAddServer', 'toolsImportSubmit', 'toolsServerAction', 'toolsPluginRun',
    'toolsOpenAgyMarketplace', 'toolsAnswerHostPrompt', 'toolsSaveLimits', 'sandboxSave', 'sandboxRunApply',
  ],
  sandbox: ['sandboxSave', 'sandboxRunApply'],
} as const;

export const TOOLS_REFRESH_MS = 3_000;

const CONTROL = /[\u0000-\u001f\u007f-\u009f]/u;
const LONE_SURROGATE = /[\uD800-\uDFFF]/u;

const MAX_HOST_PATHS = 64;

export function hostPathError(paths: readonly string[], path: string): string | undefined {
  if (paths.length >= MAX_HOST_PATHS) return `At most ${MAX_HOST_PATHS} paths are allowed.`;
  if (!fitsUtf8(path, 1024)) return 'Allowed paths cannot exceed 1024 bytes.';
  if (!path.startsWith('/') || /\/\.\.(?:\/|$)/.test(path)) return 'Use an absolute path without “..” segments.';
  if (path.trim() !== path || CONTROL.test(path) || LONE_SURROGATE.test(path)) return 'Invalid allowed path';
  if (paths.includes(path)) return 'path is already allowed';
}

export function hostPromptAnswer(value: unknown): HostPromptAnswer {
  if (value !== 'Trust' && value !== 'Reject') throw new TypeError('Invalid host question answer');
  return value;
}

const tools = 'Changing tools requires a user gesture.';

function formRecord(input: unknown, keys: readonly string[], label: string): Record<string, unknown> {
  const value = record(input, label);
  const actual = Object.keys(value);
  if (actual.length !== keys.length || !keys.every(key => Object.hasOwn(value, key))) throw new TypeError(`Invalid ${label}`);
  return value;
}

function string(value: unknown, label: string, max: number, empty = false): string {
  if (!empty && value === '') throw new TypeError(`Invalid ${label}`);
  return plainText(value, max, label);
}

function parseToolsProject(value: unknown): string {
  if (typeof value !== 'string' || value.length > 1024 || value.includes('\0') || LONE_SURROGATE.test(value)) throw new TypeError('Invalid project');
  return value;
}

function harness(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value !== 'string' || !/^[A-Za-z0-9_-]{1,64}$/.test(value)) throw new TypeError('Invalid harness');
  return value;
}

function parsePluginHarness(value: unknown): PluginHarness {
  if (!PLUGIN_HARNESSES.includes(value as PluginHarness)) throw new TypeError('Invalid plugin harness');
  return value as PluginHarness;
}

function serverName(value: unknown): string {
  if (typeof value !== 'string' || !/^[A-Za-z0-9._-]{1,255}$/.test(value)) throw new TypeError('Invalid server name');
  return value;
}

function alias(value: unknown): string {
  const text = string(value, 'host alias', 255);
  if (/\s/u.test(text) || text.startsWith('-')) throw new TypeError('Invalid host alias');
  return text;
}

function index(value: unknown, label: string): number {
  return int(value, 0, 0xffff_ffff, label);
}

function parseToolIds(value: unknown): ToolId[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > 1024) throw new TypeError('Choose between 1 and 1024 tools');
  return value.map(item => {
    const entry = formRecord(item, ['server', 'tool'], 'tool');
    return {server: string(entry.server, 'server name', 255, true), tool: string(entry.tool, 'tool name', 255)};
  });
}

function parseServerForm(value: unknown): ServerForm {
  const form = formRecord(value, ['name', 'http', 'command', 'url'], 'server form');
  return {
    name: string(form.name, 'server name', 255, true),
    http: bool(form.http, 'server kind'),
    command: string(form.command, 'server command', 16 * 1024, true),
    url: string(form.url, 'server URL', 4096, true),
  };
}

function parseHostForm(value: unknown): HostForm {
  const form = formRecord(value, ['alias', 'hostname', 'user', 'port'], 'host form');
  return {
    alias: string(form.alias, 'host alias', 255, true),
    hostname: string(form.hostname, 'hostname', 255, true),
    user: string(form.user, 'user', 255, true),
    port: string(form.port, 'port', 16, true),
  };
}

function parseHostLimits(value: unknown): HostLimits {
  const limits = formRecord(value, ['readOnly', 'commands', 'autoApprove', 'allowedPaths'], 'host limits');
  const {allowedPaths} = limits;
  if (!Array.isArray(allowedPaths) || allowedPaths.length > MAX_HOST_PATHS) throw new TypeError('Invalid allowed paths');
  const paths: string[] = [];
  for (const path of allowedPaths) {
    if (typeof path !== 'string') throw new TypeError('Invalid allowed path');
    const error = hostPathError(paths, path);
    if (error) throw new TypeError(error);
    paths.push(path);
  }
  return {
    readOnly: bool(limits.readOnly, 'read only'),
    commands: bool(limits.commands, 'commands'),
    autoApprove: bool(limits.autoApprove, 'auto approve'),
    allowedPaths: paths,
  };
}

function parsePluginAction(value: unknown): PluginAction {
  const action = record(value, 'plugin action');
  const harness = parsePluginHarness(action.harness);
  const updatePin = harness === 'opencode' && action.kind === 'update';
  formRecord(action, updatePin ? ['harness', 'kind', 'target', 'scope', 'previous'] : ['harness', 'kind', 'target', 'scope'], 'plugin action');
  if (!PLUGIN_ACTIONS.includes(action.kind as PluginActionKind)) throw new TypeError('Invalid plugin action');
  return {
    harness,
    kind: action.kind as PluginActionKind,
    target: string(action.target, 'plugin target', 1024),
    scope: action.scope === null ? null : string(action.scope, 'plugin scope', 64),
    ...(updatePin ? {previous: string(action.previous, 'previous OpenCode plugin', 1024)} : {}),
  };
}

function parseSandboxSettings(value: unknown): SandboxSettings {
  const settings = formRecord(value, ['dockerImage', 'dockerNetwork', 'firecrackerKernel', 'firecrackerRootfs', 'vmDisk', 'vmKernel', 'sshHosts'], 'sandbox settings');
  const {sshHosts} = settings;
  if (!Array.isArray(sshHosts) || sshHosts.length > 64) throw new TypeError('Too many SSH hosts');
  function guestPath(value: unknown, label: string): string {
    const path = string(value, label, 4096, true);
    if (/\p{Cf}/u.test(path)) throw new TypeError(`Invalid ${label}`);
    return path;
  }
  return {
    dockerImage: string(settings.dockerImage, 'image', 255, true),
    dockerNetwork: bool(settings.dockerNetwork, 'network'),
    firecrackerKernel: guestPath(settings.firecrackerKernel, 'Firecracker kernel path'),
    firecrackerRootfs: guestPath(settings.firecrackerRootfs, 'Firecracker root filesystem path'),
    vmDisk: guestPath(settings.vmDisk, 'QEMU disk path'),
    vmKernel: guestPath(settings.vmKernel, 'QEMU kernel path'),
    sshHosts: sshHosts.map(alias),
  };
}

function serverAction(value: unknown): ServerAction {
  if (value !== 'start' && value !== 'stop' && value !== 'restart' && value !== 'remove') throw new TypeError('Invalid server action');
  return value;
}

function indices(value: unknown): number[] {
  if (!Array.isArray(value) || value.length === 0 || value.length > 1024) throw new TypeError('Invalid import selection');
  return value.map(item => index(item, 'import selection'));
}

export const toolsRequests = defineRequests({
  toolsSnapshot: request<ToolsSnapshot, [project: string, harness: string | null]>(2, ([project, id]) => [parseToolsProject(project), harness(id)]),
  toolsSetEnabled: request<void, [project: string, tools: ToolId[], enabled: boolean]>(3, ([project, tools, enabled]) =>
    [parseToolsProject(project), parseToolIds(tools), bool(enabled, 'enabled')]),
  toolsServerAction: request<void, [name: string, action: ServerAction]>(2, ([name, action]) => [serverName(name), serverAction(action)]),
  toolsAddServer: request<FormResult | null, [form: ServerForm]>(1, ([form]) => [parseServerForm(form)]),
  toolsImportScan: request<ImportScan, [project: string]>(1, ([project]) => [parseToolsProject(project)]),
  toolsImportSubmit: request<ImportResult[], [scan: number, indices: number[]]>(2, ([scan, picked]) => [index(scan, 'scan'), indices(picked)]),
  toolsAddHost: request<FormResult, [form: HostForm]>(1, ([form]) => [parseHostForm(form)]),
  toolsImportSshHosts: request<string | null>(0, () => []),
  toolsRemoveHost: request<void, [alias: string]>(1, ([name]) => [alias(name)]),
  toolsSaveLimits: request<HostLimitsResult, [alias: string, limits: HostLimits]>(2, ([name, limits]) => [alias(name), parseHostLimits(limits)]),
  toolsAudit: request<AuditRow[], [alias: string]>(1, ([name]) => [alias(name)]),
  toolsHostPrompts: request<HostPrompt[]>(0, () => []),
  toolsAnswerHostPrompt: request<void, [id: number, value: HostPromptAnswer]>(2, ([id, value]) =>
    [int(id, 1, Number.MAX_SAFE_INTEGER, 'host question'), hostPromptAnswer(value)]),
  toolsPlugins: request<PluginListing, [harness: PluginHarness, project: string, available: boolean]>(3, ([id, project, available]) =>
    [parsePluginHarness(id), parseToolsProject(project), bool(available, 'catalog choice')]),
  toolsPluginDetails: request<PluginDetails, [harness: PluginHarness, project: string, plugin: string, scope: string | null]>(4,
    ([id, project, plugin, scope]) =>
    [parsePluginHarness(id), parseToolsProject(project), string(plugin, 'plugin', 1024), scope === null ? null : string(scope, 'plugin scope', 64)]),
  toolsPluginPreview: request<PluginPreview, [project: string, action: PluginAction]>(2,
    ([project, action]) => [parseToolsProject(project), parsePluginAction(action)]),
  toolsPluginCancel: request<void, [id: number]>(1, ([id]) => [index(id, 'plugin action')]),
  toolsPluginRun: request<PluginOutcome | null, [id: number]>(1, ([id]) => [index(id, 'plugin action')]),
  toolsOpenAgyMarketplace: request<void>(0, () => []),
  sandboxSnapshot: request<SandboxSnapshot, [recheck: boolean]>(1, ([recheck]) => [bool(recheck, 'recheck')]),
  sandboxSave: request<boolean, [settings: SandboxSettings, revision: string]>(2, ([settings, revision]) => {
    if (typeof revision !== 'string' || revision.length !== 64 || /[^0-9a-f]/.test(revision)) throw new TypeError('Invalid sandbox revision');
    return [parseSandboxSettings(settings), revision];
  }),
  sandboxRunDetail: request<SandboxRunDetail, [run: number]>(1, ([run]) => [index(run, 'sandbox run')]),
  sandboxRunApply: request<SandboxRunDetail | null, [run: number]>(1, ([run]) => [index(run, 'sandbox run')]),
}, {
  gesture: {
    toolsAddServer: tools,
    toolsImportSubmit: tools,
    toolsServerAction: tools,
    toolsSaveLimits: tools,
    sandboxSave: tools,
    sandboxRunApply: tools,
    toolsPluginRun: tools,
    toolsOpenAgyMarketplace: tools,
    toolsAnswerHostPrompt: tools,
  },
});
