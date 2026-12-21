import {client} from './client';
import {useEffect, useState, useSyncExternalStore, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {Collapsible} from '@astryxdesign/core/Collapsible';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {AccountLoginPrompt, AccountLoginState, AccountProviderEntry} from '../shared/api';
import {errorMessage} from '../../../app/shared/errorMessage';
import {
  AccountsStore, groupProviders, providerKeyId, providerPresentation,
  removalActionLabel, reviewingSignOut, signInActionLabel, type AccountFlow,
} from './accountsModel';
import './accounts.css';

let sharedStore: AccountsStore | undefined;

function loginError(message?: string) {
  return message && <Text type="supporting" role="alert" className="accounts-tone-danger">{message}</Text>;
}

function LoginPrompt({prompt, sessionId}: {prompt: AccountLoginPrompt; sessionId: string}) {
  const [draft, setDraft] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string>();
  const canSubmit = !submitting && draft.trim().length > 0;

  async function submit() {
    if (!canSubmit) return;
    setSubmitting(true);
    setError(undefined);
    try {
      await client().accountsLoginInput(sessionId, draft);
      setDraft('');
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setSubmitting(false);
    }
  }

  return <form onSubmit={event => {
    event.preventDefault();
    void submit();
  }}>
    <VStack gap={1}>
      <Text type="label">{prompt.message}</Text>
      {loginError(error)}
      <HStack gap={2} align="center" wrap="wrap">
        <StackItem size="fill">
          <TextInput label={prompt.message} isLabelHidden placeholder={prompt.placeholder ?? ''} width="100%"
            value={draft} isDisabled={submitting} onChange={setDraft} onEnter={() => void submit()} />
        </StackItem>
        <Button type="submit" label="Submit" size="sm" variant="primary" isDisabled={!canSubmit} />
      </HStack>
    </VStack>
  </form>;
}

function BrowserLogin({login}: {login: AccountLoginState}) {
  const {sessionId, displayUrl, hasCopyUrl, instructions, progress, prompt} = login;
  const [actionNote, setActionNote] = useState<string>();
  const [copies, setCopies] = useState(0);
  useEffect(() => {
    if (!copies) return;
    const timer = window.setTimeout(() => setCopies(0), 2_000);
    return () => window.clearTimeout(timer);
  }, [copies]);

  async function handleUrl(copy: boolean) {
    try {
      if (copy) {
        await client().accountsLoginCopyUrl(sessionId);
        setCopies(count => count + 1);
      } else {
        await client().accountsLoginOpenUrl(sessionId);
      }
      setActionNote(undefined);
    } catch (error) {
      setActionNote(errorMessage(error));
    }
  }

  return <>
    {displayUrl && <>
      <pre className="accounts-url"><code>{displayUrl}</code></pre>
      <HStack gap={2} wrap="wrap">
        {hasCopyUrl && <Button label={copies ? 'Copied' : 'Copy'} size="sm" variant="ghost" onClick={() => void handleUrl(true)} />}
        <Button label="Open browser" size="sm" variant="primary" onClick={() => void handleUrl(false)} />
      </HStack>
    </>}
    {instructions && <Text type="label">{instructions}</Text>}
    {progress && <Text type="supporting">{progress}</Text>}
    {loginError(actionNote)}
    <Text type="label" color="secondary">Waiting for sign in to finish in the browser…</Text>
    {prompt && <LoginPrompt key={prompt.message} prompt={prompt} sessionId={sessionId} />}
  </>;
}

function providerFlow(entry: AccountProviderEntry, flow: AccountFlow, store: AccountsStore) {
  function view(button: 'Cancel' | 'Dismiss' | null, content: ReactNode) {
    return <VStack gap={flow.phase === 'browser' || flow.phase === 'confirm' ? 2 : 1} className="accounts-flow">
      {content}
      {button && <HStack gap={2} wrap="wrap">
        <Button label={button} size="sm" variant="ghost" onClick={() => store.close(providerKeyId(entry.key), flow)} />
      </HStack>}
    </VStack>;
  }

  switch (flow.phase) {
    case 'opening':
    case 'starting':
      return view(flow.phase === 'opening' ? null : 'Cancel', <>
        <Text type="label" color="secondary">Waiting for the sign in URL…</Text>
        {flow.phase === 'starting' && flow.progress && <Text type="supporting">{flow.progress}</Text>}
      </>);
    case 'browser':
      return view('Cancel', <BrowserLogin key={flow.sessionId} login={flow} />);
    case 'succeeded':
      return view('Dismiss', <Text type="label" className="accounts-tone-ok">
        {flow.account ? `Signed in as ${flow.account}` : 'Signed in'}
      </Text>);
    case 'failed':
      return view('Dismiss', <Text type="label" role="alert" className="accounts-tone-danger">
        {`Sign in failed: ${flow.error ?? 'Unknown error'}`}
      </Text>);
    case 'cancelled':
      return view('Dismiss', <Text type="label" color="secondary">Sign in cancelled</Text>);
    case 'reading':
      return view('Cancel', <Text type="label" color="secondary">Reading the stored sign ins…</Text>);
    case 'removing':
      return view(null, <Text type="label" color="secondary">Signing out…</Text>);
    case 'done':
      return view('Dismiss', <Text type="label" className={`accounts-tone-${flow.tone}`}>{flow.message}</Text>);
    case 'confirm':
      return view('Cancel', <>
        <Text type="label">Remove which sign in?</Text>
        <ul className="accounts-credentials">
          {flow.credentials.map(({ticket, label, detail, active}) => <li key={ticket}>
            <HStack gap={2} align="center" justify="between" wrap="wrap">
              <StackItem size="fill">
                <VStack gap={0.5} className="accounts-credential-about">
                  <Text weight="semibold">{label}</Text>
                  <Text type="supporting">{detail}</Text>
                </VStack>
              </StackItem>
              {active && <Text type="supporting" className="accounts-tone-ok">In use</Text>}
              <Button
                label="Remove"
                size="sm"
                variant="destructive"
                onClick={() => void store.remove(entry.key, flow, ticket)}
              />
            </HStack>
          </li>)}
        </ul>
      </>);
  }
}

function ProviderRow({entry, flow, store}: {
  entry: AccountProviderEntry; flow?: AccountFlow; store: AccountsStore;
}) {
  const {active, statusLabel, detail} = providerPresentation(entry);
  const signIn = signInActionLabel(entry, flow);
  function action(label: string | null, kind: 'login' | 'signOut') {
    return label && <Button label={label} size="sm" isDisabled={reviewingSignOut(flow)}
      onClick={() => void store.start(entry, kind)} />;
  }

  return <article className="accounts-row" aria-label={entry.name}>
    <HStack gap={2} align="center" justify="between" wrap="wrap">
      <HStack gap={2} align="center" wrap="wrap">
        <VStack aria-hidden="true" className="accounts-dot" data-active={active ? 'true' : 'false'} />
        <Text weight="semibold">{entry.name}</Text>
        <Text type="supporting" className={active ? 'accounts-tone-ok' : 'accounts-tone-muted'}>
          {statusLabel}
        </Text>
      </HStack>
      {client().host === 'desktop' && signIn && <HStack gap={2} align="center" wrap="wrap">
        {action(signIn, 'login')}
        {action(removalActionLabel(entry), 'signOut')}
      </HStack>}
    </HStack>
    {detail && <Text type="supporting">{detail}</Text>}
    {flow && providerFlow(entry, flow, store)}
  </article>;
}

export function AccountsPanel() {
  const store = sharedStore ??= new AccountsStore(client());
  const {providers, flows, loading, error} = useSyncExternalStore(store.subscribe, store.getState);
  const initial = loading === 'initial';

  return <section className="accounts-panel" aria-label="Accounts and sign-in">
    <HStack gap={2} align="center" justify="between" wrap="wrap">
      <Heading level={2}>Accounts</Heading>
      <Button
        label="Refresh"
        size="sm"
        isLoading={loading === 'refresh'}
        isDisabled={initial}
        onClick={() => void store.refresh()}
      />
    </HStack>
    {client().host !== 'desktop' && <Text as="p" type="supporting">Manage sign-in on the desktop computer.</Text>}
    <Text as="p" type="supporting">Sign-ins apply across chats on this device.</Text>
    {providers.length > 0 ? <>
      {error && <Text as="p" role="alert" type="supporting" className="accounts-tone-danger">{error}</Text>}
      <VStack gap={3}>
        {groupProviders(providers).map(({harnessName, entries}) => <Card key={harnessName}>
          <Collapsible defaultIsOpen={false} chevronPosition="start" trigger={harnessName}>
            <VStack gap={3}>
              {entries.map(entry => {
                const id = providerKeyId(entry.key);
                return <ProviderRow key={id} entry={entry} flow={flows[id]} store={store} />;
              })}
            </VStack>
          </Collapsible>
        </Card>)}
      </VStack>
    </> : initial ? <Text as="p" role="status" color="secondary">Reading sign in status…</Text>
      : error ? <VStack gap={2} hAlign="start">
        <Text as="p" role="alert" className="accounts-tone-danger">{error}</Text>
        <Button label="Retry" size="sm" onClick={() => void store.refresh(true)} />
      </VStack> : <Text as="p" color="secondary">No providers</Text>}
  </section>;
}
