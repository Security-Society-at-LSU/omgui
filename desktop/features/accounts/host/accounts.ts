import type {BrowserWindow} from 'electron';
import {accountsRequests} from '../shared/wiring';
import {isSafeHttpUrl, type AccountLoginState, type AccountProviderKey, type NativeAccountLoginState} from '../shared/api';
import {parseAccountCredentials, parseAccountProviders, parseAccountSignOutResult, parseNativeLoginState} from '../shared/accounts';
import type {DesktopHandle} from '../../../app/host/api';

export interface AccountsNative {
  accountsList(dataDir: string): Promise<string>;
  accountsLogin(dataDir: string, harness: string, provider: string): Promise<string>;
  accountsLoginUpdates(dataDir: string, sessionId: string, knownSeq?: number, waitMs?: number): Promise<string | null | undefined>;
  accountsLoginInput(dataDir: string, sessionId: string, text: string): Promise<void>;
  accountsLoginCancel(dataDir: string, sessionId: string): Promise<void>;
  accountsCredentials(dataDir: string, harness: string, provider: string): Promise<string>;
  accountsSignOut(dataDir: string, harness: string, provider: string, ticket: string): Promise<string>;
}

interface AccountsHostDeps {
  openExternal: (url: string) => Promise<void>;
  writeClipboard: (text: string) => void;
}

interface HostLoginSession {
  requestId: string;
  window: BrowserWindow;
  url: string | null;
  copyUrl: string | null;
  lastAutoOpenedSeq: number;
  openErrorNote: string | null;
  running: boolean;
  detach: () => void;
}

interface HostTicket {
  window: BrowserWindow;
  key: AccountProviderKey;
}

function isTerminal(phase: AccountLoginState['phase']): boolean {
  return phase === 'succeeded' || phase === 'failed' || phase === 'cancelled';
}

function toRendererState(nativeState: NativeAccountLoginState, openErrorNote: string | null): AccountLoginState {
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

export function registerAccounts(
  handle: DesktopHandle,
  native: AccountsNative,
  dataDir: string,
  deps: AccountsHostDeps,
): void {
  const {openExternal, writeClipboard} = deps;
  const starts = new Map<string, () => void>();
  const sessions = new Map<string, HostLoginSession>();
  const tickets = new Map<string, HostTicket>();

  function releaseSession(sessionId: string): void {
    const session = sessions.get(sessionId);
    if (!session) return;
    session.running = false;
    session.detach();
  }

  function evictFinishedSessions(): void {
    if (sessions.size <= 32) return;
    for (const [id, session] of sessions) {
      if (!session.running) sessions.delete(id);
      if (sessions.size <= 16) break;
    }
  }

  function attachWindowCleanup(window: BrowserWindow, cleanup: () => void): () => void {
    const contents = window.webContents;
    const navigate = ({isMainFrame}: {isMainFrame: boolean}) => {
      if (isMainFrame) cleanup();
    };
    contents.once('render-process-gone', cleanup);
    contents.once('destroyed', cleanup);
    contents.on('did-start-navigation', navigate);
    return () => {
      contents.removeListener('render-process-gone', cleanup);
      contents.removeListener('destroyed', cleanup);
      contents.removeListener('did-start-navigation', navigate);
    };
  }

  async function maybeAutoOpen(session: HostLoginSession, nativeState: NativeAccountLoginState): Promise<void> {
    if (!nativeState.autoOpen || !nativeState.url || nativeState.urlSeq === null ||
        nativeState.urlSeq <= session.lastAutoOpenedSeq || !isSafeHttpUrl(nativeState.url)) {
      return;
    }
    session.lastAutoOpenedSeq = nativeState.urlSeq;
    try {
      await openExternal(nativeState.url);
      session.openErrorNote = null;
    } catch (error) {
      const detail = error instanceof Error && error.message ? error.message : 'unknown error';
      session.openErrorNote = `The browser did not open (${detail}); copy the URL instead`;
    }
  }

  function requireSession(window: BrowserWindow, sessionId: string): HostLoginSession {
    const session = sessions.get(sessionId);
    if (!session || session.window !== window) {
      throw new Error('This sign-in session is no longer available.');
    }
    return session;
  }

  handle(accountsRequests.accountsList, async () =>
    parseAccountProviders(await native.accountsList(dataDir)), {web: true});

  handle(accountsRequests.accountsLogin, async (window, key) => {
    evictFinishedSessions();
    const requestId = JSON.stringify([window.id, key.harness, key.provider]);
    if (starts.has(requestId)) throw new Error('Sign-in is already starting for this provider.');
    const detach = attachWindowCleanup(window, () => {
      detach();
      starts.delete(requestId);
    });
    starts.set(requestId, detach);
    let nativeState: NativeAccountLoginState;
    try {
      nativeState = parseNativeLoginState(await native.accountsLogin(dataDir, key.harness, key.provider));
      if (starts.get(requestId) !== detach) {
        if (!isTerminal(nativeState.phase) && !sessions.has(nativeState.sessionId)) {
          void native.accountsLoginCancel(dataDir, nativeState.sessionId).catch(() => {});
        }
        throw new Error('This sign-in session is no longer available.');
      }
    } finally {
      if (starts.get(requestId) === detach) starts.delete(requestId);
      detach();
    }

    const {sessionId} = nativeState;
    for (const [id, previous] of sessions) {
      if (id === sessionId || previous.requestId === requestId) releaseSession(id);
    }
    const session: HostLoginSession = {
      requestId,
      window,
      url: nativeState.url,
      copyUrl: nativeState.copyUrl,
      lastAutoOpenedSeq: 0,
      openErrorNote: null,
      running: !isTerminal(nativeState.phase),
      detach: attachWindowCleanup(window, () => {
        releaseSession(sessionId);
        sessions.delete(sessionId);
        void native.accountsLoginCancel(dataDir, sessionId).catch(() => {});
      }),
    };
    sessions.set(sessionId, session);
    if (session.running) await maybeAutoOpen(session, nativeState);
    else releaseSession(sessionId);
    return toRendererState(nativeState, session.openErrorNote);
  });

  handle(accountsRequests.accountsLoginUpdates, async (window, sessionId, knownSeq, waitMs) => {
    const session = sessions.get(sessionId);
    if (!session?.running || session.window !== window) return null;
    const raw = await native.accountsLoginUpdates(dataDir, sessionId, knownSeq ?? undefined, waitMs);
    if (!session.running || sessions.get(sessionId) !== session) return null;
    if (raw == null) {
      releaseSession(sessionId);
      sessions.delete(sessionId);
      return null;
    }
    const nativeState = parseNativeLoginState(raw);
    if (nativeState.sessionId !== sessionId) return null;
    session.url = nativeState.url;
    session.copyUrl = nativeState.copyUrl;
    if (isTerminal(nativeState.phase)) releaseSession(sessionId);
    else await maybeAutoOpen(session, nativeState);
    return toRendererState(nativeState, session.openErrorNote);
  });

  handle(accountsRequests.accountsLoginInput, async (window, sessionId, text) => {
    const session = requireSession(window, sessionId);
    if (!session.running) throw new Error('This sign-in session has already ended.');
    await native.accountsLoginInput(dataDir, sessionId, text);
  });

  handle(accountsRequests.accountsLoginCancel, async (window, sessionId) => {
    const session = requireSession(window, sessionId);
    releaseSession(sessionId);
    await native.accountsLoginCancel(dataDir, sessionId);
  });

  handle(accountsRequests.accountsLoginOpenUrl, async (window, sessionId) => {
    const session = requireSession(window, sessionId);
    if (!session.running) throw new Error('This sign-in session has already ended.');
    if (!session.url || !isSafeHttpUrl(session.url)) {
      throw new Error('No browser sign-in URL is available for this session.');
    }
    try {
      await openExternal(session.url);
    } catch (error) {
      const detail = error instanceof Error && error.message ? error.message : 'unknown error';
      throw new Error(`The browser did not open (${detail}); copy the URL instead`);
    }
  });

  handle(accountsRequests.accountsLoginCopyUrl, async (window, sessionId) => {
    const session = requireSession(window, sessionId);
    if (!session.running) throw new Error('This sign-in session has already ended.');
    if (!session.copyUrl || !isSafeHttpUrl(session.copyUrl)) {
      throw new Error('No sign-in URL is available to copy.');
    }
    writeClipboard(session.copyUrl);
  });

  handle(accountsRequests.accountsCredentials, async (window, key) => {
    const credentials = parseAccountCredentials(await native.accountsCredentials(dataDir, key.harness, key.provider));
    for (const [ticket, entry] of tickets) {
      if (entry.window === window && entry.key.harness === key.harness && entry.key.provider === key.provider) {
        tickets.delete(ticket);
      }
    }
    for (const credential of credentials) {
      tickets.set(credential.ticket, {window, key});
    }
    return credentials;
  });

  handle(accountsRequests.accountsSignOut, async (window, key, ticket) => {
    const entry = tickets.get(ticket);
    for (const [id, item] of tickets) {
      if (item.window === window && item.key.harness === key.harness && item.key.provider === key.provider) {
        tickets.delete(id);
      }
    }
    if (!entry || entry.window !== window || entry.key.harness !== key.harness || entry.key.provider !== key.provider) {
      throw new Error('The stored sign in confirmation expired. Check the account again.');
    }
    return parseAccountSignOutResult(await native.accountsSignOut(dataDir, key.harness, key.provider, ticket));
  });
}
