import {defineRequests, request, type ApiFor} from '../../../app/shared/request';
import {parseSessionId} from '../../../app/shared/sessionId';

export type UsageMode = 'history' | 'live';

export interface UsageLimit {
  label: string;
  window: string;
  fraction: number | null;
  resetsAt: number | null;
  reportedAt: number | null;
  stale?: true;
}

export interface UsageAccount {
  label: string;
  status: 'report' | 'signed-in' | 'unlinked-report' | 'unlinked-sign-in';
  limits: UsageLimit[];
  savedResets: number;
  usableResets: number;
  resetUnavailable?: 'invalid-credential' | 'refresh-required';
  resetExpiresAt?: number;
  resetTarget: string | null;
}

export interface UsageProvider {
  id: string;
  name: string;
  accounts: UsageAccount[];
  capacity: string | null;
}

export interface UsageReport {
  generatedAt: number | null;
  showSummary: boolean;
  providers: UsageProvider[];
  reportError: string | null;
}

export type SessionUsageMetric = SessionUsage['cost'];
export type SessionUsage = ReturnType<typeof parseSessionUsage>;

export type UsageApi = ApiFor<typeof usageRequests>;

export function parseSessionUsage(json: string) {
  const value = JSON.parse(json) as Record<string, unknown>;
  const metric = (key: 'cost' | 'tokens') => {
    const row = value?.[key] as Record<string, unknown> | undefined;
    if (!row || typeof row.partial !== 'boolean' ||
      !(row.value === null || typeof row.value === 'number' && Number.isFinite(row.value) && row.value >= 0 &&
        (key === 'cost' || Number.isSafeInteger(row.value)))) {
      throw new TypeError('Invalid session usage');
    }
    return {value: row.value, partial: row.partial};
  };
  return {cost: metric('cost'), tokens: metric('tokens')};
}

export const usageRequests = defineRequests({
  usageReport: request<UsageReport, [mode: UsageMode, refresh: boolean]>(2, ([mode, refresh]) => {
    if ((mode !== 'history' && mode !== 'live') || typeof refresh !== 'boolean') {
      throw new TypeError('Invalid usage request');
    }
    return [mode, refresh];
  }),
  usageRedeemReset: request<void, [target: string]>(1, ([target]) => {
    if (typeof target !== 'string' || !/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/.test(target)) {
      throw new TypeError('Invalid usage reset ticket');
    }
    return [target];
  }),
  sessionUsage: request<SessionUsage, [id: string]>(1, ([id]) => [parseSessionId(id)]),
});
