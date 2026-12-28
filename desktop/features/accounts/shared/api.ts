import {
  type Decoded, exactRecord, hexToken, plainRecord, flag, stringOrNull, text, oneOf, int, project,
  nonBlankInput,
} from '../../../app/shared/validation';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

const ACCOUNTS_MAX_URL_LENGTH = 8_192;

export interface AccountProviderKey {
  harness: string;
  provider: string;
}

export type AccountProviderEntry = Decoded<typeof providerFields>;
type AccountAuth =
  | {kind: 'login'; signedIn: boolean; account: string | null}
  | {kind: 'apiKey'; configuredVia: string | null; instructions: string}
  | {kind: 'unavailable'; reason: string};

export type NativeAccountLoginState = Decoded<typeof loginFields>;
export type AccountLoginPrompt = Decoded<typeof promptFields>;
export type AccountCredential = Decoded<typeof credentialFields>;

export type AccountSignOutResult = ReturnType<typeof parseAccountSignOutResult>;
export type AccountLoginState = ReturnType<typeof toRendererState>;

export type AccountsApi = ApiFor<typeof accountsRequests>;

function isAccountKeyPart(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 128 &&
    !value.startsWith('.') && !/[^A-Za-z0-9._-]/.test(value);
}

function parseAccountProviderKey(value: unknown): AccountProviderKey {
  const key = exactRecord(value, ['harness', 'provider'], 'Invalid account provider key');
  if (!isAccountKeyPart(key.harness) || !isAccountKeyPart(key.provider)) {
    throw new TypeError('Invalid account provider key');
  }
  return {harness: key.harness, provider: key.provider};
}

function parseAccountToken(value: unknown, label = 'account session ID'): string {
  return hexToken(value, label);
}

export function isSafeHttpUrl(value: unknown): value is string {
  if (typeof value !== 'string' || value.length === 0 || value.length > ACCOUNTS_MAX_URL_LENGTH ||
      /[\s\p{Cc}\uD800-\uDFFF]/u.test(value)) {
    return false;
  }
  try {
    const parsed = new URL(value);
    return parsed.protocol === 'https:' || parsed.protocol === 'http:';
  } catch {
    return false;
  }
}

function parseAuth(value: unknown): AccountAuth {
  const auth = plainRecord(value, 'account auth payload');
  switch (auth.kind) {
    case 'login':
      return {
        kind: 'login',
        signedIn: flag(auth.signedIn, 'login auth payload'),
        account: stringOrNull(auth.account, 'login auth payload'),
      };
    case 'apiKey':
      return {
        kind: 'apiKey',
        configuredVia: stringOrNull(auth.configuredVia, 'API key auth payload'),
        instructions: text(auth.instructions, 'API key auth payload', Infinity),
      };
    case 'unavailable':
      return {kind: 'unavailable', reason: text(auth.reason, 'unavailable auth payload', Infinity)};
    default:
      throw new TypeError('Invalid account auth kind');
  }
}

export const providerFields = {
  key: parseAccountProviderKey,
  name: textField,
  harnessName: textField,
  removal: oneOf('listed', 'command', 'unsupported'),
  auth: parseAuth,
};

function textField(value: unknown, label: string) {
  return text(value, label, Infinity);
}

const promptFields = {
  message: textField,
  placeholder: stringOrNull,
};

function loginUrl(value: unknown) {
  const url = stringOrNull(value, 'native account login state');
  return isSafeHttpUrl(url) ? url : null;
}

export const loginFields = {
  sessionId: (value: unknown) => parseAccountToken(value, 'login session ID'),
  seq: (value: unknown, label: string) => int(value, 0, Infinity, label),
  phase: oneOf('starting', 'browser', 'succeeded', 'failed', 'cancelled'),
  url: loginUrl,
  copyUrl: loginUrl,
  urlSeq: (value: unknown, label: string) => value === null ? null : int(value, 0, Infinity, label),
  autoOpen: flag,
  instructions: stringOrNull,
  progress: stringOrNull,
  prompt: (value: unknown) => value === null ? null : project(promptFields, value, 'login prompt payload'),
  account: stringOrNull,
  error: stringOrNull,
};

export const credentialFields = {
  ticket: (value: unknown) => parseAccountToken(value, 'sign-out ticket'),
  label: textField,
  detail: textField,
  active: flag,
};

export function parseAccountSignOutResult(json: string) {
  const label = 'account sign-out result';
  const result = plainRecord(JSON.parse(json), label);
  return {remainingSource: stringOrNull(result.remainingSource, label)};
}

export function toRendererState(nativeState: NativeAccountLoginState, openErrorNote: string | null) {
  return {
    sessionId: nativeState.sessionId,
    seq: nativeState.seq,
    phase: nativeState.phase,
    displayUrl: nativeState.url,
    hasCopyUrl: nativeState.copyUrl !== null,
    instructions: nativeState.instructions,
    progress: nativeState.progress ?? openErrorNote,
    prompt: nativeState.prompt,
    account: nativeState.account,
    error: nativeState.error,
  };
}

export const ACCOUNTS_MAX_WAIT_MS = 30_000;

const ACCOUNTS_MAX_INPUT_LENGTH = 16_384;

function loginSession([id]: readonly unknown[]): [string] {
  return [parseAccountToken(id, 'login session ID')];
}

export const accountsRequests = defineRequests({
  accountsList: request<AccountProviderEntry[]>(0, () => []),
  accountsLogin: request<AccountLoginState, [key: AccountProviderKey]>(1, ([key]) => [parseAccountProviderKey(key)]),
  accountsLoginUpdates: request<AccountLoginState | null, [sessionId: string, knownSeq: number | null, waitMs: number]>(3,
    ([sessionId, knownSeq, waitMs]) => [
    parseAccountToken(sessionId, 'login session ID'),
    knownSeq === null ? null : int(knownSeq, 0, 0xffff_ffff, 'account login sequence'),
    int(waitMs, 0, ACCOUNTS_MAX_WAIT_MS, 'account login wait timeout'),
  ]),
  accountsLoginInput: request<void, [sessionId: string, text: string]>(2, ([sessionId, text]) => [
    parseAccountToken(sessionId, 'login session ID'),
    nonBlankInput(text, ACCOUNTS_MAX_INPUT_LENGTH, 'account login input'),
  ]),
  accountsLoginCancel: request<void, [sessionId: string]>(1, loginSession),
  accountsLoginOpenUrl: request<void, [sessionId: string]>(1, loginSession),
  accountsLoginCopyUrl: request<void, [sessionId: string]>(1, loginSession),
  accountsCredentials: request<AccountCredential[], [key: AccountProviderKey]>(1, ([key]) => [parseAccountProviderKey(key)]),
  accountsSignOut: request<AccountSignOutResult, [key: AccountProviderKey, ticket: string]>(2, ([key, ticket]) => [
    parseAccountProviderKey(key),
    parseAccountToken(ticket, 'sign-out ticket'),
  ]),
}, {
  activation: {
    accountsLoginOpenUrl: 'Opening a sign-in link in your browser requires a user gesture.',
    accountsLoginCopyUrl: 'Copying a sign-in link requires a user gesture.',
    accountsSignOut: 'Signing out requires a user gesture.',
  },
});
