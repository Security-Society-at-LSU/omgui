import {ACCOUNTS_POLL_WAIT_MS} from '../shared/accounts';
import type {AccountCredential, AccountLoginState, AccountProviderEntry, AccountsApi, AccountProviderKey} from '../shared/api';
import {errorMessage} from '../../../app/shared/errorMessage';

export type AccountFlow =
  | {phase: 'opening'}
  | AccountLoginState
  | {phase: 'failed'; error: string}
  | {phase: 'reading'}
  | {phase: 'confirm'; credentials: AccountCredential[]}
  | {phase: 'removing'}
  | {phase: 'done'; message: string; tone: 'ok' | 'warn' | 'danger' | 'muted'};

interface AccountsState {
  providers: AccountProviderEntry[];
  flows: Record<string, AccountFlow | undefined>;
  loading: 'initial' | 'refresh' | null;
  error?: string;
}

interface AccountProviderGroup {
  harnessName: string;
  entries: AccountProviderEntry[];
}

export function providerKeyId(key: AccountProviderKey): string {
  return `${key.harness}\0${key.provider}`;
}

export function removalActionLabel({auth, removal}: AccountProviderEntry): string | null {
  if (auth.kind !== 'login' || !auth.signedIn) return null;
  switch (removal) {
    case 'listed': return 'Check for stored sign-ins';
    case 'command': return 'Review sign out';
    case 'unsupported': return null;
  }
}

export function reviewingSignOut(flow?: AccountFlow): boolean {
  return flow?.phase === 'reading' || flow?.phase === 'confirm' || flow?.phase === 'removing';
}

function isPollableLogin(flow?: AccountFlow): flow is AccountLoginState & {phase: 'starting' | 'browser'} {
  return flow?.phase === 'starting' || flow?.phase === 'browser';
}

export function signInActionLabel({auth}: AccountProviderEntry, flow?: AccountFlow): string | null {
  if (auth.kind !== 'login' || flow?.phase === 'opening' || isPollableLogin(flow)) return null;
  if (flow?.phase === 'failed') return 'Retry';
  return flow?.phase === 'succeeded' || auth.signedIn ? 'Sign in again' : 'Sign in';
}

export function providerPresentation({auth}: AccountProviderEntry): {
  active: boolean;
  statusLabel: string;
  detail: string | null;
} {
  switch (auth.kind) {
    case 'login': {
      const statusLabel = auth.account ? `Signed in as ${auth.account}` : auth.signedIn ? 'Signed in' : 'Not signed in';
      return {active: auth.signedIn, statusLabel, detail: null};
    }
    case 'apiKey': {
      const statusLabel = auth.configuredVia ? `Configured via ${auth.configuredVia}` : 'Not configured';
      return {active: auth.configuredVia !== null, statusLabel, detail: auth.instructions};
    }
    case 'unavailable':
      return {active: false, statusLabel: 'Unavailable', detail: auth.reason};
  }
}

export function groupProviders(entries: readonly AccountProviderEntry[]): AccountProviderGroup[] {
  const groups = new Map<string, AccountProviderGroup>();
  for (const entry of entries) {
    const {harnessName} = entry;
    const group = groups.get(harnessName);
    if (group) group.entries.push(entry);
    else groups.set(harnessName, {harnessName, entries: [entry]});
  }
  return [...groups.values()];
}

export class AccountsStore {
  private state: AccountsState = {providers: [], flows: {}, loading: 'initial'};
  private listeners = new Set<() => void>();
  private polling = new Set<string>();
  private credentialReads = new Map<string, Promise<AccountCredential[]>>();
  private request = 0;

  constructor(readonly api: AccountsApi) {}

  getState = () => this.state;

  subscribe = (notify: () => void) => {
    this.listeners.add(notify);
    if (this.listeners.size === 1) {
      void this.refresh(true);
      for (const [id, flow] of Object.entries(this.state.flows)) {
        if (isPollableLogin(flow)) void this.watch(id, flow);
      }
    } else if (!this.state.loading) {
      void this.refresh();
    }
    return () => {
      this.listeners.delete(notify);
      if (this.listeners.size) return;
      this.request++;
      const flows = Object.fromEntries(Object.entries(this.state.flows).filter(([, flow]) =>
        flow?.phase === 'opening' || isPollableLogin(flow) || flow?.phase === 'removing'));
      this.state = {providers: [], flows, loading: 'initial'};
    };
  };

  private publish(next: AccountsState) {
    this.state = next;
    for (const notify of this.listeners) notify();
  }

  private setFlow(id: string, flow?: AccountFlow) {
    const flows = {...this.state.flows};
    if (flow) flows[id] = flow;
    else delete flows[id];
    this.publish({...this.state, flows});
  }

  async refresh(initial = false) {
    const request = ++this.request;
    this.publish({...this.state, loading: initial ? 'initial' : 'refresh'});
    try {
      const providers = await this.api.accountsList();
      if (request !== this.request) return;
      const flows = {...this.state.flows};
      for (const [id, flow] of Object.entries(flows)) {
        if (flow?.phase === 'removing') continue;
        const matches = (entry: AccountProviderEntry) => providerKeyId(entry.key) === id;
        const next = providers.find(matches);
        if (!next) delete flows[id];
        else if (reviewingSignOut(flow)) {
          const old = this.state.providers.find(matches);
          if (old?.auth.kind !== 'login' || next.auth.kind !== 'login' || !removalActionLabel(next) ||
              old.auth.account !== next.auth.account || old.removal !== next.removal) delete flows[id];
        }
      }
      this.publish({providers, flows, loading: null});
    } catch (error) {
      if (request === this.request) this.publish({...this.state, loading: null, error: errorMessage(error)});
    }
  }

  async start(entry: AccountProviderEntry, action: 'login' | 'signOut') {
    const id = providerKeyId(entry.key);
    const flow = this.state.flows[id];
    if (!this.state.providers.includes(entry) || !signInActionLabel(entry, flow) || reviewingSignOut(flow)) return;
    if (action === 'signOut' && !removalActionLabel(entry)) return;

    const pending = {phase: action === 'login' ? 'opening' : 'reading'} as const;
    this.setFlow(id, pending);
    try {
      if (action === 'login') {
        const login = await this.api.accountsLogin(entry.key);
        if (this.state.flows[id] !== pending) return;
        this.acceptLogin(id, login);
        if (isPollableLogin(login)) void this.watch(id, login);
      } else {
        const previous = this.credentialReads.get(id);
        if (previous) {
          await previous.catch(() => {});
          if (this.state.flows[id] !== pending) return;
        }
        const read = this.api.accountsCredentials(entry.key);
        this.credentialReads.set(id, read);
        const credentials = await read.finally(() => this.credentialReads.delete(id));
        if (this.state.flows[id] !== pending) return;
        this.setFlow(id, credentials.length ? {phase: 'confirm', credentials}
          : {phase: 'done', message: 'No stored sign in to remove', tone: 'muted'});
      }
    } catch (error) {
      if (this.state.flows[id] !== pending) return;
      this.setFlow(id, action === 'login' ? {phase: 'failed', error: errorMessage(error)}
        : {phase: 'done', message: `Can't read the stored sign ins: ${errorMessage(error)}`, tone: 'danger'});
    }
  }

  private acceptLogin(id: string, login: AccountLoginState) {
    if (login.phase !== 'succeeded' || !this.listeners.size) return this.setFlow(id, login);
    const providers = this.state.providers.map(entry =>
      providerKeyId(entry.key) === id && entry.auth.kind === 'login'
        ? {...entry, auth: {kind: 'login' as const, signedIn: true, account: login.account}}
        : entry);
    this.publish({...this.state, providers, flows: {...this.state.flows, [id]: login}});
    void this.refresh();
  }

  private async watch(id: string, login: AccountLoginState) {
    const {sessionId} = login;
    if (this.polling.has(sessionId)) return;
    this.polling.add(sessionId);
    try {
      while (this.listeners.size && this.state.flows[id] === login) {
        const next = await this.api.accountsLoginUpdates(sessionId, login.seq, ACCOUNTS_POLL_WAIT_MS);
        if (this.state.flows[id] !== login) return;
        if (!next || next.sessionId !== sessionId) throw new Error('This sign-in session is no longer available.');
        if (next.seq < login.seq || (next.seq === login.seq && isPollableLogin(next))) continue;
        this.acceptLogin(id, next);
        if (!isPollableLogin(next)) return;
        login = next;
      }
    } catch (error) {
      if (this.state.flows[id] === login) this.setFlow(id, {phase: 'failed', error: errorMessage(error)});
    } finally {
      this.polling.delete(sessionId);
    }
  }

  close(id: string, flow: AccountFlow) {
    if (this.state.flows[id] !== flow || flow.phase === 'removing' || flow.phase === 'opening') return;
    if (isPollableLogin(flow)) {
      this.setFlow(id, {...flow, phase: 'cancelled', prompt: null});
      void this.api.accountsLoginCancel(flow.sessionId).catch(() => {});
    } else {
      this.setFlow(id);
    }
  }

  async remove(key: AccountProviderKey, review: AccountFlow, ticket: string) {
    const id = providerKeyId(key);
    if (this.state.flows[id] !== review || review.phase !== 'confirm' ||
        !review.credentials.some(credential => credential.ticket === ticket)) return;
    this.setFlow(id, {phase: 'removing'});
    try {
      const {remainingSource} = await this.api.accountsSignOut(key, ticket);
      this.setFlow(id, remainingSource === null
        ? {phase: 'done', message: 'Sign in removed', tone: 'ok'}
        : {phase: 'done', message: `Sign in removed; still signed in through ${remainingSource}`, tone: 'warn'});
    } catch (error) {
      this.setFlow(id, {phase: 'done', message: `Sign out failed: ${errorMessage(error)}`, tone: 'danger'});
    }
    if (this.listeners.size) void this.refresh();
  }
}
