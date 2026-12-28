import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

export const updateProductNames = {
  app: 'Oh My GUI', omp: 'omp', claude: 'Claude Code', codex: 'Codex', agy: 'Antigravity', opencode: 'OpenCode',
} as const;
type UpdateProductId = keyof typeof updateProductNames;
export type ManagedUpdateProduct = Exclude<UpdateProductId, 'opencode'>;
export type UpdateChannel = 'stable' | 'nightly';

export interface UpdateGateReport {
  from: string;
  to: string;
  checks: {label: string; verdict: 'pass' | 'harmful' | 'unrun'; details: string[]}[];
}

export interface UpdateProduct {
  id: UpdateProductId;
  label: string;
  source: string;
  current: string | null;
  installed: string;
  offered: string | null;
  newest: string | null;
  changelog: string;
  lastCheckUnix: number | null;
  staged: string[];
  held: string | null;
  action: 'download' | 'install' | null;
  blocked: string | null;
  gateReport: UpdateGateReport | null;
  error: string | null;
}

export interface UpdatesOverview {
  products: UpdateProduct[];
  previousAppVersion: string | null;
  restoredAppVersion: string | null;
  channel: UpdateChannel;
  checkIntervalSecs: number;
  githubRequestsLeft: number | null;
  warnings: string[];
}

export type UpdatesApi = ApiFor<typeof updatesRequests>;

export function isManagedUpdateProduct(value: unknown): value is ManagedUpdateProduct {
  return value === 'app' || value === 'omp' || value === 'claude' || value === 'codex' || value === 'agy';
}

export function isUpdateChannel(value: unknown): value is UpdateChannel {
  return value === 'stable' || value === 'nightly';
}

function parseVersion(version: unknown): string {
  if (typeof version !== 'string' || version.length > 256 ||
      !/^\d+\.\d+\.\d+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/.test(version) ||
      /[^0-9A-Za-z+.-]/.test(version)) {
    throw new TypeError('Invalid update version');
  }
  return version;
}

function parseTarget([id, version]: readonly unknown[]): [ManagedUpdateProduct, string] {
  if (!isManagedUpdateProduct(id)) throw new TypeError('Invalid update target');
  return [id, parseVersion(version)];
}

export const updatesRequests = defineRequests({
  updatesOverview: request<UpdatesOverview>(0, () => []),
  updatesCheck: request<UpdatesOverview>(0, () => []),
  updatesSetChannel: request<UpdatesOverview, [channel: UpdateChannel]>(1, ([channel]) => {
    if (!isUpdateChannel(channel)) throw new TypeError('Invalid app update channel');
    return [channel];
  }),
  updatesDownload: request<UpdatesOverview, [id: ManagedUpdateProduct, version: string]>(2, parseTarget),
  updatesInstall: request<UpdatesOverview | null, [id: ManagedUpdateProduct, version: string]>(2, parseTarget),
  updatesRestoreApp: request<null, [version: string]>(1, ([version]) => [parseVersion(version)]),
});
