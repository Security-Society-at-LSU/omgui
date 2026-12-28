import {isRecord, nullableString} from '../../../app/shared/validation';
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

export type UpdatesOverview = ReturnType<typeof parseUpdatesOverview>;

export type UpdatesApi = ApiFor<typeof updatesRequests>;

export function isManagedUpdateProduct(value: unknown): value is ManagedUpdateProduct {
  return value === 'app' || value === 'omp' || value === 'claude' || value === 'codex' || value === 'agy';
}

function isUpdateChannel(value: unknown): value is UpdateChannel {
  return value === 'stable' || value === 'nightly';
}

function textList(value: unknown): value is string[] {
  return Array.isArray(value) && value.every(item => typeof item === 'string');
}
function natural(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}
function gateReport(value: unknown): value is UpdateGateReport | null {
  return value === null || (isRecord(value) && typeof value.from === 'string' && typeof value.to === 'string' &&
    Array.isArray(value.checks) && value.checks.every(check => isRecord(check) && typeof check.label === 'string' &&
      (check.verdict === 'pass' || check.verdict === 'harmful' || check.verdict === 'unrun') && textList(check.details)));
}
function product(value: unknown): value is UpdateProduct {
  return isRecord(value) && typeof value.id === 'string' && Object.hasOwn(updateProductNames, value.id) &&
    typeof value.label === 'string' && typeof value.source === 'string' && typeof value.installed === 'string' &&
    typeof value.changelog === 'string' && nullableString(value.current) && nullableString(value.offered) &&
    nullableString(value.newest) && nullableString(value.held) && nullableString(value.blocked) && nullableString(value.error) &&
    (value.lastCheckUnix === null || natural(value.lastCheckUnix)) && textList(value.staged) && gateReport(value.gateReport) &&
    (value.action === null || (value.blocked === null && isManagedUpdateProduct(value.id) && typeof value.offered === 'string' &&
      (value.action === 'download' || value.action === 'install')));
}
export function parseUpdatesOverview(json: string) {
  const value: unknown = JSON.parse(json);
  if (!isRecord(value) || !Array.isArray(value.products) || !value.products.every(product) ||
      !nullableString(value.previousAppVersion) || !nullableString(value.restoredAppVersion) ||
      !isUpdateChannel(value.channel) || !natural(value.checkIntervalSecs) || value.checkIntervalSecs < 1 ||
      (value.githubRequestsLeft !== null && !natural(value.githubRequestsLeft)) || !textList(value.warnings)) {
    throw new TypeError('Invalid native update overview');
  }
  return {
    products: value.products,
    previousAppVersion: value.previousAppVersion,
    restoredAppVersion: value.restoredAppVersion,
    channel: value.channel,
    checkIntervalSecs: value.checkIntervalSecs,
    githubRequestsLeft: value.githubRequestsLeft,
    warnings: value.warnings,
  };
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
