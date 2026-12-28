import {pollVisible} from '../../../ui/subscriptions';
import {
  hostPathError, TOOLS_REFRESH_MS, type Availability, type Capability, type HostPrompt, type ToolsApi,
  type ToolsSnapshot, type PeerRow, type PluginAction, type PluginActionKind, type PluginDetails,
  type PluginHarness, type PluginRow, type ProviderStatus, type RemoteHostRow, type SandboxRun,
  type ServerRow, type ToolGroup, type ToolRow,
} from '../shared/api';

export type ToolsSection = 'builtin' | 'plugins' | 'servers' | 'hosts' | 'peers';
export type Tone = 'ok' | 'muted' | 'warn' | 'danger';

export interface ToolHarness {id: string; label?: string; unavailableReason?: string | null}

export function toolHarness(harnesses: readonly ToolHarness[], active: string | null, override = '') {
  const target = override || active;
  return harnesses.find(row => row.id === target);
}

export function toolGroups(snapshot: ToolGroup[], current: boolean, target?: ToolHarness) {
  if (current && target && !target.unavailableReason) return snapshot;
  const note = target?.unavailableReason ?? (target ? 'Loading tools…' : 'Choose a registered harness to inspect its built-in tools.');
  return snapshot.map(group => group.key === 'harness' ? {...group, title: 'Harness tools', tools: [], note} : group);
}

export const COLLAPSE_AT = 8;
export const PREVIEW = 6;
export const CATALOG_PAGE = 50;
const OTHER_CATALOG = 'Other';
export const NO_OMP_MARKETPLACES = 'No omp plugin marketplaces are configured.';

export function hit(query: string, ...texts: (string | null | undefined)[]): boolean {
  const needle = query.trim().toLowerCase();
  return !needle || texts.some(text => text?.toLowerCase().includes(needle));
}

export function shownGroups(groups: ToolGroup[], query: string): ToolGroup[] {
  if (!query.trim()) return groups;
  return groups
    .map(group => ({...group, tools: group.tools.filter(tool => hit(query, tool.name, tool.description))}))
    .filter(group => group.tools.length > 0);
}

export function shownServers(servers: ServerRow[], query: string): {server: ServerRow; tools: ToolRow[]}[] {
  return servers.flatMap(server => {
    const all = hit(query, server.name);
    const tools = all ? server.tools : server.tools.filter(tool => hit(query, tool.name, tool.description));
    return all || tools.length ? [{server, tools}] : [];
  });
}

export function serverToolState(server: ServerRow): 'on' | 'off' | 'mixed' {
  const enabled = server.tools.filter(tool => tool.enabled).length;
  return enabled === server.tools.length ? 'on' : enabled === 0 ? 'off' : 'mixed';
}

export function serverStatus(server: ServerRow): {label: string; tone: Tone} {
  if (server.status === 'error') return {label: `error: ${server.error ?? 'unknown'}`, tone: 'danger'};
  return {label: server.status, tone: server.status === 'running' ? 'ok' : 'muted'};
}

export function availabilityTone(availability: Availability): Tone {
  return availability === 'ready' ? 'ok' : availability === 'notConfigured' ? 'muted' : 'danger';
}

export function availabilityLabel(availability: Availability | undefined): string {
  return availability === 'ready' ? 'Ready' : availability === 'notConfigured' ? 'Not configured'
    : availability === 'unavailable' ? 'Unavailable' : 'Checking…';
}

export function hostTarget(host: RemoteHostRow): string {
  return `${host.user ? `${host.user}@` : ''}${host.host}${host.port ? `:${host.port}` : ''}${host.proxyJump ? ` via ${host.proxyJump}` : ''}`;
}

export function hostSummary(host: RemoteHostRow): string {
  const flags = [
    host.readOnly ? 'read only' : 'read write',
    host.commands ? 'commands allowed' : 'no commands',
    host.autoApprove ? 'runs without asking' : 'asks first',
  ];
  return `${flags.join(', ')}; ${host.allowedPaths.length ? host.allowedPaths.join(', ') : 'no paths'}`;
}

export function addAllowedPath(paths: readonly string[], input: string): {paths: string[]} | {error: string} {
  const path = input.trim();
  if (!path) return {error: 'required'};
  const error = hostPathError(paths, path);
  if (error) return {error};
  return {paths: [...paths, path]};
}

interface PeerMatrixRow {label: string; allowed: boolean[]}

export function peerMatrix(peers: PeerRow[], builtin: string[], servers: {server: ServerRow; tools: ToolRow[]}[], filter: string | null): {peers: PeerRow[]; rows: PeerMatrixRow[]} {
  const shown = peers.filter(peer => filter === null || peer.key === filter);
  const tools: [string, string][] = [
    ...builtin.map((name): [string, string] => ['', name]),
    ...servers.flatMap(({server, tools}) => tools.map((tool): [string, string] => [server.name, tool.name])),
  ];
  const rows = tools.flatMap(([server, tool]) => {
    const allowed = shown.map(peer => server ? peer.tools.some(([s, t]) => s === server && t === tool) : peer.builtin);
    if (filter !== null && !allowed.includes(true)) return [];
    return [{label: server ? `${server} / ${tool}` : tool, allowed}];
  });
  return {peers: shown, rows};
}

export function utc(atMs: number): string {
  return `${new Date(atMs).toISOString().slice(0, 19).replace('T', ' ')} UTC`;
}

type StateFilter = 'any' | 'installed' | 'configured' | 'missing';
export interface PluginFilters {harness: PluginHarness | null; state: StateFilter; catalog: string | null; component: string | null}
export const NO_FILTERS: PluginFilters = {harness: null, state: 'any', catalog: null, component: null};
export const COMPONENT_KINDS: [string, string][] = [
  ['skill', 'Skills'], ['command', 'Commands'], ['agent', 'Agents'], ['rule', 'Rules'], ['mcpServer', 'MCP servers'],
  ['hook', 'Hooks'], ['lsp', 'LSP servers'], ['extension', 'Extensions'],
];

interface CatalogGroup {name: string; rows: PluginRow[]}

export function groupCatalogs(rows: PluginRow[]): CatalogGroup[] {
  const groups = new Map<string, PluginRow[]>();
  for (const row of rows) {
    const name = row.catalog ?? OTHER_CATALOG;
    const group = groups.get(name);
    if (group) group.push(row);
    else groups.set(name, [row]);
  }
  return [...groups].sort(([a], [b]) => a.localeCompare(b))
    .map(([name, rows]) => ({name, rows: rows.sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id))}));
}

export function hasComponent(details: PluginDetails | null | undefined, kind: string): boolean | undefined {
  return details?.components?.some(component => component.kind === kind);
}

export function shownPlugins(
  harness: PluginHarness, installed: PluginRow[], available: PluginRow[], filters: PluginFilters, query: string,
  details: Record<string, {value?: PluginDetails}>,
) {
  let uninspected = 0;
  function matches(row: PluginRow) {
    if (filters.state === 'installed' && (row.installed === 'no' || row.installed === 'configured')) return false;
    if (filters.state === 'configured' && row.installed !== 'configured') return false;
    if (filters.state === 'missing' && row.installed !== 'no') return false;
    if (filters.catalog !== null && row.catalog !== filters.catalog) return false;
    if (!hit(query, row.name, row.id, row.publisher, row.description, row.catalog)) return false;
    if (filters.component === null) return true;
    const inspected = row.details ?? (filters.component ? details[detailKey(harness, row)]?.value : undefined);
    const match = hasComponent(inspected, filters.component);
    if (match === undefined) uninspected++;
    return match;
  }
  const filtering = filtersRows(filters, query);
  const rows = filtering ? installed.filter(matches) : installed;
  const groups = groupCatalogs(filtering ? available.filter(matches) : available);
  return {rows, groups, uninspected};
}

function filtersRows(filters: PluginFilters, query: string): boolean {
  return Boolean(query.trim()) || filters.state !== 'any' || filters.catalog !== null || filters.component !== null;
}

export function narrowing(filters: PluginFilters, query: string): boolean {
  return filters.harness !== null || filtersRows(filters, query);
}

export function installedLabel(row: PluginRow): string {
  switch (row.installed) {
    case 'no': return 'not installed';
    case 'configured': return 'configured; load not verified';
    case 'enabled': return 'installed, enabled';
    case 'disabled': return 'installed, disabled';
    case 'installed': return 'installed';
  }
}

export function pluginFacts(row: PluginRow): string {
  const metadata = ([['catalog', row.catalog], ['version', row.version], ['scope', row.scope]] as const)
    .filter(([, value]) => value).map(([key, value]) => `${key} ${value}`);
  if (row.installed !== 'no') metadata.unshift(installedLabel(row));
  return metadata.join(', ');
}

export function actionFor(harness: PluginHarness, row: PluginRow, kind: PluginActionKind): PluginAction {
  const scope = harness === 'codex' || harness === 'antigravity' ? 'user' : kind === 'install' ? null : row.scope;
  return {harness, kind, target: row.id, scope};
}

export function choosesScope(capability: Capability, action: PluginAction): boolean {
  return capability.kind === 'install' && action.scope === null;
}

export function detailKey(harness: PluginHarness, row: Pick<PluginRow, 'id' | 'scope'>): string {
  return JSON.stringify([harness, row.id, row.scope]);
}

export function sandboxEmptyText(statuses: ProviderStatus[] | null): string {
  if (!statuses) return 'Checking which sandboxes this machine can run…';
  const ready = statuses.filter(status => status.availability === 'ready').map(status => status.label);
  return ready.length
    ? `No sandbox_task runs yet. Start a local omp session with Full access and a version that supports restricted workers. Ready here: ${ready.join(', ')}.`
    : "No sandbox provider can run on this machine, so sessions don't get sandbox_task. The settings say what each one needs.";
}

export function sandboxRunSummary(run: SandboxRun): string {
  if (run.state === 'running') return 'Running…';
  if (run.state === 'failed') return run.error ? `Failed: ${run.error}` : 'Failed';
  if (!run.isolated) return 'Done in the workspace';
  if (run.files === 0) return 'Done, no changes';
  const counts = `${run.files} ${run.files === 1 ? 'file' : 'files'} +${run.added} −${run.removed}`;
  return run.applied ? `${counts}, applied` : run.pending ? `${counts}, patch` : counts;
}

export function parseSshHosts(text: string): string[] {
  return text.split(/[,\s]+/u).filter(Boolean);
}

export function createToolsFeed(client: () => Pick<ToolsApi, 'toolsSnapshot' | 'toolsHostPrompts'>) {
  type View = {
    accept(value: ToolsSnapshot, waiting: HostPrompt[]): void;
    report(error: string): void;
  };
  const groups = new Map<string, ReturnType<typeof group>>();
  let prompts: Promise<HostPrompt[]> | undefined;
  function readPrompts() {
    if (prompts) return prompts;
    const request = client().toolsHostPrompts();
    queueMicrotask(() => { if (prompts === request) prompts = undefined; });
    return prompts = request;
  }

  function group(project: string, harness: string | null) {
    const views = new Set<View>();
    let generation = 0;
    let latest: ((view: View) => void) | undefined;
    async function load(quiet: boolean) {
      const current = ++generation;
      try {
        const [value, waiting] = await Promise.all([client().toolsSnapshot(project, harness), readPrompts()]);
        if (current !== generation) return;
        latest = view => view.accept(value, waiting);
      } catch (cause) {
        if (current !== generation || (quiet && latest)) return;
        const error = String(cause);
        latest = view => view.report(error);
      }
      for (const view of views) latest(view);
    }
    const stop = pollVisible(document, TOOLS_REFRESH_MS, load);
    return {views, load, stop, join(view: View) {
      views.add(view);
      latest?.(view);
    }};
  }

  function subscribe(project: string, harness: string | null, accept: View['accept'], report: View['report']) {
    const key = JSON.stringify([project, harness]);
    const entry = groups.get(key) ?? group(project, harness);
    groups.set(key, entry);
    const view = {accept, report};
    entry.join(view);
    return () => {
      if (!entry.views.delete(view) || entry.views.size) return;
      entry.stop();
      groups.delete(key);
    };
  }
  async function refresh(quiet = false) {
    prompts = undefined;
    await Promise.all(Array.from(groups.values(), entry => entry.load(quiet)));
  }
  return {subscribe, refresh};
}
