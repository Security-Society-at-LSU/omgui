import type {HarnessChoice} from '../../../app/shared/api';

export interface DraftScope {
  harness: string;
  project: string | null;
  workspaceRevision: number | undefined;
}

export function harnessIsReady(row: HarnessChoice | undefined): boolean {
  return Boolean(row && row.deferred !== true && row.unavailableReason === null);
}

export function draftHarness(harnesses: readonly HarnessChoice[] | null | undefined, preferred: string): string {
  if (!harnesses) return '';
  if (preferred && harnesses.some(row => row.id === preferred)) return preferred;
  return harnesses.find(harnessIsReady)?.id ?? '';
}

export interface DraftHarnessCheck {
  id: string;
  status: 'checking' | 'failed';
  message?: string;
}

interface DraftReadinessInput {
  harness: string;
  harnesses: readonly HarnessChoice[] | null;
  loadFailed: boolean;
  starting: boolean;
  modelReady: boolean;
  harnessCheck?: DraftHarnessCheck;
}

type DraftReadiness =
  | {ready: true; cliReady: true; block?: undefined}
  | {ready: false; cliReady: boolean; block: string};

export function draftLaunchReadiness({harness, harnesses, loadFailed, starting, modelReady, harnessCheck}: DraftReadinessInput): DraftReadiness {
  const blocked = (block: string, cliReady = false) => ({ready: false, cliReady, block} as const);
  if (starting) return blocked('A session is already starting.');
  if (loadFailed) return blocked('Could not load harnesses. Retry loading them before sending.');
  if (!harnesses) return blocked('Harnesses are still loading. Try again when they are ready.');
  if (!harness) {
    return blocked(harnesses.some(entry => entry.deferred === true && entry.unavailableReason === null)
      ? 'Choose a harness and check its availability before starting.'
      : 'No harness is available to start a session.');
  }
  if (harnessCheck?.id === harness) {
    if (harnessCheck.status === 'checking') return blocked(`Checking ${harness} availability. Wait for it to finish before starting.`);
    const detail = harnessCheck.message ? ` ${harnessCheck.message}` : '';
    return blocked(`Could not check ${harness} availability.${detail} Select ${harness} again to retry.`);
  }
  const row = harnesses.find(entry => entry.id === harness);
  if (row?.deferred) return blocked(`${harness} availability has not been checked. Select ${harness} to check it before starting.`);
  if (!harnessIsReady(row)) return blocked(`${harness} is unavailable. Choose an available harness or check Harness recovery.`);
  if (harness === 'omp' && !modelReady) {
    return blocked('OMP model choices are not ready. Wait for the catalog to load, choose a model or role, or select Retry session controls, then try again.', true);
  }
  return {ready: true, cliReady: true};
}

export interface HarnessProbeUpdate {
  harnesses: HarnessChoice[] | null;
  harnessCheck?: DraftHarnessCheck;
}

export function applyHarnessProbe(
  harnesses: HarnessChoice[] | null,
  id: string,
  rows: readonly HarnessChoice[] | null,
  failure?: string,
): HarnessProbeUpdate {
  const probed = rows?.find(row => row.id === id);
  if (!probed || probed.deferred === true) {
    const message = failure ?? (probed ? 'The host did not check this harness.' : 'The host did not return an availability result.');
    return {harnesses, harnessCheck: {id, status: 'failed', message}};
  }
  const same = harnesses?.some(row => row.id === id
    && row.unavailableReason === probed.unavailableReason && row.deferred === probed.deferred);
  return {
    harnesses: same ? harnesses : harnesses ? harnesses.map(row => row.id === id ? probed : row) : [probed],
    harnessCheck: undefined,
  };
}

export function draftModelReady(readyScope: DraftScope | undefined, scope: DraftScope): boolean {
  return readyScope === scope;
}

export function recordDraftModelReady(
  readyScope: DraftScope | undefined,
  currentScope: DraftScope,
  scope: DraftScope,
  ready: boolean,
): DraftScope | undefined {
  if (scope !== currentScope) return readyScope;
  return ready ? scope : undefined;
}
