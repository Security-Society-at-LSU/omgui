import {useEffect, useState} from 'react';
import {VStack} from '@astryxdesign/core/Layout';
import {Switch} from '@astryxdesign/core/Switch';
import {Heading, Text} from '@astryxdesign/core/Text';
import {errorMessage} from '../../../app/shared/errorMessage';
import {hostClient, rendererClient} from '../../../ui/client';
import {useFormSubmission, type SaveFeedback} from '../../../ui/useFormAction';
import {remoteFeed} from '../../../ui/remoteFeed';
import {applyExtensionStates, EXTENSIONS_CHANGED, type ExtensionChange, type ExtensionSettingsApi, type ExtensionState} from '../shared/api';
import {GrantPrompt} from './GrantPrompt';

const client = rendererClient<ExtensionSettingsApi>;
const feed = remoteFeed(() => client().extensionList());

export function useExtensionSettings() {
  useEffect(() => {
    const stop = feed.subscribe(applyExtensionStates);
    const event = hostClient().host === 'desktop' ? EXTENSIONS_CHANGED : 'omgui-workspace-changed';
    window.addEventListener(event, feed.refresh);
    return () => {
      window.removeEventListener(event, feed.refresh);
      stop();
    };
  }, []);
}

export function ExtensionSettings() {
  const [states, setStates] = useState<ExtensionState[]>();
  const [{field, error}, setFeedback] = useState<SaveFeedback>({});
  const {busy, run} = useFormSubmission(setFeedback, errorMessage);
  const desktop = hostClient().host === 'desktop';
  useEffect(() => feed.subscribe(setStates, error => setFeedback(current => ({...current, error}))), []);
  function change({manifest: {id}, revision}: ExtensionState, action: ExtensionChange) {
    return run(async () => {
      const updated = await client().extensionChange(id, revision, action);
      applyExtensionStates([updated]);
      setStates(current => current?.map(state => state.manifest.id === id ? updated : state));
    }, id);
  }
  return <VStack gap={4}>
    <Heading level={2}>Extensions</Heading>
    {!desktop && <Text>Use the desktop app to change extensions and permissions.</Text>}
    {error && <Text role="alert">{error}</Text>}
    {!states && !error && <Text role="status">Loading extensions…</Text>}
    {states?.length === 0 && <Text>No extensions installed.</Text>}
    {states?.map(state => {
      const {manifest: {id, title, version, trust}, enabled} = state;
      return <VStack key={id} as="section" gap={2}>
        <Switch label={title} labelPosition="start" labelSpacing="spread" width="100%" value={enabled}
          description={`${id} · ${version} · ${trust}`}
          isLoading={busy && field === id} isDisabled={!desktop || busy}
          onChange={value => void change(state, value ? 'enable' : 'disable')} />
        <GrantPrompt state={state} busy={!desktop || busy} onGrant={() => void change(state, 'approve')}
          onRevoke={() => void change(state, 'revoke')} />
      </VStack>;
    })}
  </VStack>;
}
