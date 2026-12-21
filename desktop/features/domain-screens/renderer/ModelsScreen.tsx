import {TileTabs} from '../../../ui/TileTabs';
import {Activity, useId, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Icon} from '@astryxdesign/core/Icon';
import {Heading, Text} from '@astryxdesign/core/Text';
import {useSlots} from './slots';
import {client} from './client';
import {groupModels} from './groupModels';
import {WorkflowsScreen} from './WorkflowsScreen';
import {AgentDefinitionsScreen} from './AgentDefinitionsScreen';
import {useDomainResource, type PollTarget} from '../../../ui/useDomainResource';
import {modelErrorText} from '../../session-controls/shared/api';
import {splitSelectors} from '../../preferences/shared/api';
import {Feedback, ResourceStatus} from './domainScreenControls';
import {InputIcon} from '../../../ui/InputIcons';
import {PlusIcon} from '../../../ui/SidebarIcons';
import type {CustomProvider, HarnessDefault, ModelOverride, ModelSettings, ModelSettingsChange} from '../shared/api';

const loadSettings = () => client().modelsSettings();
const settingsStamp = () => client().modelsSettingsStamp();

const overrideLabels: Record<string, string> = {
  name: 'Display name', contextWindow: 'Context window (tokens)', maxContextWindow: 'Maximum context (tokens)',
  maxTokens: 'Maximum output (tokens)', reasoning: 'Reasoning', contextPromotionTarget: 'Larger context model',
  compactionModel: 'Compaction model', preferWebsockets: 'Prefer WebSockets',
};
const apiName = (api: string) => api === 'openai-completions' ? 'OpenAI compatible (chat)' : api || 'Default API';

function Overrides({settings, busy, change}: {settings: ModelSettings; busy: boolean; change: EditModel}) {
  const [draft, setDraft] = useState<ModelOverride & {revision: string; existing: boolean}>();
  const selectorsId = useId();
  return <VStack gap={2}>
    {!draft && <HStack gap={1} wrap="wrap">
      {settings.overrides.map(item => <Button key={item.selector} label={`Edit ${item.selector}`} size="sm" variant="ghost"
        isDisabled={busy} onClick={() => setDraft({...item, revision: settings.revision, existing: true})}>
        {item.selector}
      </Button>)}
      <Button label="Add override" size="sm" variant="secondary" isDisabled={busy}
        onClick={() => setDraft({selector: '', fields: {}, revision: settings.revision, existing: false})} />
    </HStack>}
    {draft && <form className="preferences-fields" onSubmit={event => {
      event.preventDefault();
      const {selector, fields, revision} = draft;
      void change({kind: 'override', value: {selector, fields}}, revision).then(saved => {if (saved) setDraft(undefined);});
    }}>
      <label>Model selector<input placeholder="Choose or enter provider/model" list={selectorsId} value={draft.selector} required disabled={busy || draft.existing} onChange={event => setDraft({...draft, selector: event.currentTarget.value})} /></label>
      <datalist id={selectorsId}>{settings.models.map(model => <option key={model.selector} value={model.selector} />)}</datalist>
      <VStack className="models-fields" gap={2}>{settings.overrideFields.map(({key, kind}) => {
        const field = draft.fields[key];
        const update = (value?: string | number | boolean) => {
          const fields = {...draft.fields};
          if (value === undefined) delete fields[key];
          else fields[key] = value;
          setDraft({...draft, fields});
        };
        return <label key={key}>{overrideLabels[key] ?? key}{kind === 'flag'
          ? <select value={field === undefined ? '' : String(field)} disabled={busy} onChange={event => update(event.currentTarget.value ? event.currentTarget.value === 'true' : undefined)}>
            <option value="">Default</option><option value="true">On</option><option value="false">Off</option>
          </select>
          : <input type={kind === 'count' ? 'number' : 'text'} min={0} placeholder="Default" value={typeof field === 'boolean' ? '' : field ?? ''} disabled={busy}
            onChange={event => update(event.currentTarget.value === '' ? undefined : kind === 'count' ? event.currentTarget.valueAsNumber : event.currentTarget.value)} />}</label>;
      })}</VStack>
      <VStack className="preferences-actions" gap={2}>
        <Button label="Save override" type="submit" isDisabled={busy || !draft.selector.trim()} />
        {draft.existing && <Button label="Remove override" type="button" variant="secondary" isDisabled={busy}
          onClick={() => void change({kind: 'removeOverride', id: draft.selector}, draft.revision).then(saved => {if (saved) setDraft(undefined);})} />}
        <Button label="Cancel" type="button" variant="ghost" isDisabled={busy} onClick={() => setDraft(undefined)} />
      </VStack>
    </form>}
  </VStack>;
}

type EditModel = (change: ModelSettingsChange, revision?: string) => Promise<boolean>;
type Editor = 'new' | CustomProvider;
type SettingsProps = {settings: ModelSettings; busy: boolean; change: EditModel};

function EnabledModels({settings, busy, change}: SettingsProps) {
  const [query, setQuery] = useState('');
  const groups = useMemo(() => groupModels(settings.models, settings.providers, query), [settings, query]);
  return <details className="models-section">
    <summary>Enabled models · {settings.models.filter(item => item.enabled).length} of {settings.models.length}</summary>
    {settings.models.length === 0 ? <Text type="supporting">No models reported by OMP.</Text> :
      <VStack gap={1} className="models-groups">
        <VStack className="preferences-fields" gap={1}>
          <input type="search" aria-label="Filter models" placeholder="Filter by provider or model" value={query}
            onChange={event => setQuery(event.currentTarget.value)} />
        </VStack>
        {!groups.length && <Text type="supporting" role="status">No matching models.</Text>}
        {groups.map(group => <details className="models-section" key={group.id} open={groups.length === 1 || !!query.trim()}>
          <summary title={group.id}>{group.name} · {group.models.filter(item => item.enabled).length} of {group.models.length}</summary>
          <ul className="preferences-list models-checks">{group.models.map(model => <li key={model.selector}>
            <label title={model.selector}><input type="checkbox" checked={model.enabled} disabled={busy}
              aria-label={model.selector} onChange={event => void change({kind: 'model', id: model.selector, enabled: event.currentTarget.checked})} />
              {model.label}</label>
          </li>)}</ul>
        </details>)}
      </VStack>}
  </details>;
}

function ProviderList({settings, busy, change, edit}: SettingsProps & {edit: (provider: Editor) => void}) {
  const providers = new Map(settings.providers.map(item => [item.id, item]));
  const enabled = (id: string) => {
    const item = providers.get(id);
    return item && <input type="checkbox" checked={item.enabled} aria-label={`Enable ${id}`} disabled={busy}
      onChange={event => void change({kind: 'provider', id, enabled: event.currentTarget.checked})} />;
  };
  const other = settings.providers.filter(item => !settings.customProviders.some(custom => custom.id === item.id));
  return <>
    <VStack gap={1}>
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
        <Heading level={3}>Custom providers</Heading>
        <Button label="Add provider" variant="primary" size="sm" isDisabled={busy}
          icon={<Icon icon={PlusIcon} />} onClick={() => edit('new')} />
      </HStack>
      {!settings.customProviders.length && <Text type="supporting" color="secondary">No custom providers yet.</Text>}
      {settings.customProviders.length > 0 && <ul className="preferences-list models-rows">
        {settings.customProviders.map(item => <li key={item.id}>
          {enabled(item.id)}
          <VStack gap={0}>
            <Text weight="medium">{item.id}</Text>
            <Text type="supporting" color="secondary">{item.models.length === 1 ? '1 model' : `${item.models.length} models`} · {apiName(item.api)}</Text>
          </VStack>
          <Button label={`Edit ${item.id}`} variant="ghost" size="sm" isDisabled={busy} onClick={() => edit(item)}>Edit</Button>
        </li>)}
      </ul>}
    </VStack>
    {other.length > 0 && <VStack gap={1}>
      <Heading level={3}>Built-in providers</Heading>
      <ul className="preferences-list models-checks">{other.map(item => <li key={item.id}>
        <label>{enabled(item.id)} {item.name || item.id}</label>
      </li>)}</ul>
    </VStack>}
  </>;
}

function ProviderEditor({settings, busy, change, editor, error, close}: SettingsProps & {
  editor: Editor; error?: string; close: (cancel?: boolean) => void;
}) {
  const original = editor === 'new' ? undefined : editor;
  const [draft, setDraft] = useState(() => ({
    value: original ?? {id: '', api: 'openai-completions', baseUrl: '', models: [], auth: 'none' as const, apiKeyEnv: ''},
    pending: '', revision: settings.revision, keyRejected: false,
  }));
  const provider = draft.value;
  const modelInput = useRef<HTMLInputElement>(null);
  const ids = [...new Set([...provider.models, ...splitSelectors(draft.pending)])];
  function addModels(text: string) {
    const models = [...new Set([...provider.models, ...splitSelectors(text)])];
    setDraft({...draft, value: {...provider, models}, pending: ''});
    modelInput.current?.focus();
  }
  const keepAuth = original && original.auth === provider.auth &&
    (provider.auth !== 'apiKey' || (original.apiKeyEnv ?? '') === (provider.apiKeyEnv ?? ''));
  const duplicate = !original && settings.customProviders.some(item => item.id === provider.id);
  const stale = draft.revision !== settings.revision;
  const current = stale && original && settings.customProviders.find(item => item.id === original.id);
  const canResume = !original ? !duplicate : current && current.baseUrl === original.baseUrl && current.api === original.api &&
    current.auth === original.auth && current.apiKeyEnv === original.apiKeyEnv &&
    current.models.length === original.models.length && current.models.every((id, index) => id === original.models[index]);
  const authWarning = original && (
    !keepAuth && original.apiKeyEnv !== '' ? 'Saving replaces or removes the existing API key setting in models.yml.'
    : keepAuth && original.baseUrl !== provider.baseUrl && provider.auth !== 'none' ? 'Only use a trusted URL. This endpoint will use the existing authentication.'
    : undefined
  );
  return <form className="preferences-fields models-editor" onSubmit={event => {
      event.preventDefault();
      if (duplicate || stale || draft.keyRejected) return;
      const auth = keepAuth ? 'keep' : provider.auth;
      const apiKeyEnv = auth === 'apiKey' ? provider.apiKeyEnv ?? '' : '';
      void change({kind: 'customProvider', value: {...provider, models: ids, auth, apiKeyEnv}}, draft.revision)
        .then(saved => {if (saved) close();});
    }}>
    <VStack gap={3} className="models-fields">
      <label>{original ? 'Provider ID · fixed' : 'Provider ID · required'}<input name="providerId" value={provider.id} required readOnly={!!original} disabled={busy} maxLength={128}
        placeholder="e.g. lab" autoFocus={!original} autoComplete="off" spellCheck={false}
        pattern="(?:[a-zA-Z0-9_.]|-)+" title="Use letters, numbers, dots, underscores or hyphens."
        onChange={event => setDraft({...draft, value: {...provider, id: event.currentTarget.value}})} />
      </label>
      <label>API type<select value={provider.api} disabled={busy} onChange={event => setDraft({...draft, value: {...provider, api: event.currentTarget.value}})}>
        <option value="">Default</option>
        {provider.api && !settings.apis.includes(provider.api) && <option value={provider.api}>{provider.api}</option>}
        {settings.apis.map(api => <option key={api} value={api}>{apiName(api)}</option>)}
      </select></label>
      <label className="models-wide">Base URL<input type="url" maxLength={2048} pattern="https?://.+" title="Use an HTTP or HTTPS URL."
        value={provider.baseUrl} disabled={busy} placeholder="e.g. http://localhost:1234/v1"
        autoFocus={!!original} autoComplete="off" spellCheck={false}
        onChange={event => setDraft({...draft, value: {...provider, baseUrl: event.currentTarget.value}})} /></label>
    </VStack>
    {duplicate && <Feedback error="This provider ID is already in use. Choose another name." />}
    <VStack gap={3} className="models-fields">
      <label className={provider.auth === 'apiKey' ? undefined : 'models-wide'}>Authentication<select disabled={busy} value={provider.auth}
        onChange={event => setDraft({...draft, keyRejected: false, value: {...provider, auth: event.currentTarget.value as CustomProvider['auth']}})}>
        <option value="none">None</option>
        <option value="apiKey">API key</option>
        <option value="oauth">OAuth</option>
      </select></label>
      {provider.auth === 'apiKey' &&
        <label>API key environment variable<input disabled={busy} value={provider.apiKeyEnv ?? ''} placeholder="e.g. LOCAL_API_KEY"
          required={!keepAuth || (original?.apiKeyEnv === '' && ids.length > 0)} autoComplete="off" spellCheck={false}
          pattern="[A-Z_][A-Z0-9_]*" title="Enter an environment variable name like LOCAL_API_KEY, never a key or a command."
          onChange={event => {
            if (event.currentTarget.validity.patternMismatch) setDraft({...draft, keyRejected: true});
            else setDraft({...draft, keyRejected: false, value: {...provider, apiKeyEnv: event.currentTarget.value}});
          }} />
          <Text type="supporting">{original?.apiKeyEnv === null && original.auth === 'apiKey'
            ? 'Leave blank to keep the existing key.' : 'Never paste a secret here.'}</Text>
        </label>}
      {provider.auth === 'oauth' && <Text type="supporting">Sign in under Accounts.</Text>}
    </VStack>
      {draft.keyRejected && <Feedback error="Use only uppercase letters, digits and underscores. Start with a letter or underscore." />}
      {authWarning && <Text as="p" role="status">{authWarning}</Text>}
      <VStack gap={2} width="100%">
        <HStack className="models-add-id" gap={2} vAlign="end" width="100%" wrap="wrap">
          <label>Model IDs<input name="modelIds" ref={modelInput} value={draft.pending} disabled={busy}
            placeholder="Enter or paste IDs" autoComplete="off" spellCheck={false}
            onKeyDown={event => {
              if (event.nativeEvent.isComposing || !['Enter', ','].includes(event.key)) return;
              event.preventDefault();
              addModels(draft.pending);
            }}
            onPaste={event => {
              const text = event.clipboardData.getData('text');
              if (!/[\n,]/.test(text)) return;
              event.preventDefault();
              const input = event.currentTarget;
              addModels(input.value.slice(0, input.selectionStart ?? 0) + text + input.value.slice(input.selectionEnd ?? 0));
            }}
            onChange={event => setDraft({...draft, pending: event.currentTarget.value})} />
          </label>
          <Button label="Add model" type="button" variant="secondary" icon={<Icon icon={PlusIcon} />}
            isDisabled={busy || !draft.pending.trim()} onClick={() => addModels(draft.pending)} />
        </HStack>
        {provider.models.length ? <HStack gap={1} wrap="wrap" aria-label="Added models">
          {provider.models.map((model, index) => <HStack className="models-id" gap={1} vAlign="center" key={index}>
            <Text type="code">{model}</Text>
            <Button label={`Remove ${model}`} type="button" isIconOnly size="sm" variant="ghost" isDisabled={busy}
              icon={<Icon icon="close" size="sm" />} onClick={() => {
                setDraft({...draft, value: {...provider, models: provider.models.filter((_, i) => i !== index)}});
                modelInput.current?.focus();
              }} />
          </HStack>)}
        </HStack> : <Text type="supporting" color="secondary">Press Enter to add one, or paste a comma or newline list.</Text>}
      </VStack>
      {stale && (canResume ? <>
        <Text as="p" role="status">Settings changed on disk. Review the endpoint before continuing. Private credentials may have changed.</Text>
        <Button label="Continue draft with latest settings" type="button" size="sm" isDisabled={busy}
          onClick={() => setDraft({...draft, revision: settings.revision})} />
      </> : <Feedback error="This provider changed on disk. Your draft is still here. Copy any changes to keep, then cancel and reopen the form." />)}
      <Feedback error={error} />
      <HStack className="models-actions" gap={2} width="100%" wrap="wrap" vAlign="center" hAlign="between" paddingBlockStart={3}>
        {original && <Button label="Remove provider…" type="button" variant="ghost" size="sm" isDisabled={busy || stale}
          onClick={() => void change({kind: 'removeCustomProvider', id: original.id}, draft.revision).then(saved => {if (saved) close();})} />}
        <HStack gap={2} vAlign="center" wrap="wrap">
          <Button label="Cancel" type="button" variant="ghost" isDisabled={busy} onClick={() => close(true)} />
          <Button label="Save provider" variant="primary" type="submit" isLoading={busy}
            isDisabled={busy || duplicate || stale || draft.keyRejected} />
        </HStack>
      </HStack>
    </form>;
}

function HarnessForm({item, busy, change, revision}: {item: HarnessDefault; busy: boolean; change: EditModel; revision: string}) {
  const [draft, setDraft] = useState<{model: string; effort: string; revision: string; beforeModel: string; beforeEffort: string}>();
  const value = draft ?? item;
  return <form className="preferences-fields" onSubmit={event => {
    event.preventDefault();
    if (draft) {
      const {revision: baseline, ...fields} = draft;
      void change({kind: 'harness', id: item.harness, ...fields}, baseline).then(saved => {if (saved) setDraft(undefined);});
    }
  }}>
    <Heading level={4}>{item.name}</Heading>
    {item.configPath && <Text type="supporting">{item.configPath}</Text>}
    <VStack className="models-fields" gap={2}>
      <label>Model<input placeholder="Harness default" value={value.model} disabled={busy}
        onChange={event => setDraft({...draft ?? {effort: item.effort, revision, beforeModel: item.model, beforeEffort: item.effort}, model: event.currentTarget.value})} /></label>
      <label>Thinking level<select value={value.effort} disabled={busy}
        onChange={event => setDraft({...draft ?? {model: item.model, revision, beforeModel: item.model, beforeEffort: item.effort}, effort: event.currentTarget.value})}>
        <option value="">Default</option>
        {value.effort && !item.efforts.includes(value.effort) && <option value={value.effort}>{value.effort}</option>}
        {item.efforts.map(effort => <option key={effort}>{effort}</option>)}
      </select></label>
    </VStack>
    <HStack gap={2} wrap="wrap">
      <Button label={`Save ${item.name} defaults`} type="submit" size="sm" isDisabled={busy || !draft}>Save defaults</Button>
      {draft && <Button label="Discard changes" type="button" variant="ghost" size="sm" isDisabled={busy} onClick={() => setDraft(undefined)} />}
    </HStack>
  </form>;
}

function Settings({screen, providers, editor, edit}: {
  screen: PollTarget; providers: boolean; editor?: Editor; edit: (item?: Editor) => void;
}) {
  const {ModelRoles, invalidateModelCatalog} = useSlots();
  const resource = useDomainResource(loadSettings, screen, settingsStamp);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{error?: string; notice?: string}>({});
  const settings = resource.value;
  async function reload() {
    if (busy) return;
    setBusy(true);
    setMessage({});
    try {
      await client().modelsRefresh();
      invalidateModelCatalog();
      resource.reload();
    } catch (cause) { setMessage({error: modelErrorText(cause)}); }
    finally { setBusy(false); }
  }
  const change: EditModel = async (action, revision = settings?.revision) => {
    if (!revision || busy) return false;
    setBusy(true);
    setMessage({});
    try {
      const saved = await client().modelsEdit(revision, action);
      if (!saved) return false;
      resource.setValue(saved);
      invalidateModelCatalog(saved.stamp);
      let notice = 'Model settings saved.';
      if (action.kind === 'customProvider' && !saved.catalogError && action.value.models.length) {
        const enabled = new Set(saved.models.filter(row => row.enabled).map(row => row.selector));
        const missing = action.value.models.some(id => !enabled.has(`${action.value.id}/${id}`));
        notice = missing ? 'Provider saved. Check authentication and enabled models for missing IDs.'
          : `Provider ${action.value.id} saved.`;
      }
      setMessage({notice});
      return true;
    } catch (cause) { setMessage({error: modelErrorText(cause)}); return false; }
    finally { setBusy(false); }
  };
  return <>
    {!providers && <ModelRoles inEditor settingsStamp={settings?.stamp} />}
    <ResourceStatus error={resource.error && modelErrorText(resource.error)} reload={resource.reload} loading={!settings} />
    {!settings && editor && <Button label="Cancel" variant="ghost" onClick={() => edit()} />}
    {settings && <VStack gap={2}>
      {!editor && <Feedback error={message.error} />}
      {message.notice && !editor && <HStack gap={2} vAlign="center" wrap="wrap">
        <Icon icon="success" color="success" /><Feedback notice={message.notice} />
      </HStack>}
      {settings.catalogError && <Feedback error={`Model list not updated. ${modelErrorText(settings.catalogError)}`} />}
      {editor ? <ProviderEditor {...{settings, busy, change, editor}} error={message.error}
        close={cancel => { if (cancel) setMessage({}); edit(); }} />
        : providers ? <ProviderList {...{settings, busy, change, edit}} /> : <>
      <EnabledModels {...{settings, busy, change}} />
      <details className="models-section">
        <summary>Model overrides · {settings.overrides.length}</summary>
        <Overrides {...{settings, busy, change}} />
      </details>
      {settings.harnesses.length > 0 && <details className="models-section">
        <summary>Per-harness defaults</summary>
        <VStack gap={4}>{settings.harnesses.map(item => <HarnessForm key={item.harness} revision={settings.revision} {...{item, busy, change}} />)}</VStack>
      </details>}
      {!resource.error && <HStack><Button label="Reload model settings" variant="ghost" size="sm" isDisabled={busy} onClick={() => void reload()} /></HStack>}
      </>}
    </VStack>}
  </>;
}

const sections = ['Providers', 'Model settings', 'Agent definitions', 'Workflows'] as const;
type Section = typeof sections[number];
const shortLabel: Record<Section, string> = {Providers: 'Providers', 'Model settings': 'Models', 'Agent definitions': 'Agents', Workflows: 'Workflows'};
type EditorRequest = {tab: 'roles' | 'agents'; nonce: number};
const requestedSection = (request?: EditorRequest): Section =>
  request?.tab === 'agents' ? 'Agent definitions' : request?.tab === 'roles' ? 'Model settings' : 'Providers';

export function ModelsScreen({session = null, sessionProject, harness = null, project, request}: {
  session?: string | null; sessionProject?: string | null; harness?: string | null; project?: string | null; request?: EditorRequest;
} = {}) {
  const screen = useRef<HTMLElement>(null);
  const [page, setPage] = useState<Section>(() => requestedSection(request));
  const [editor, setEditor] = useState<Editor>();
  const handled = useRef(request?.nonce);
  const navigate = (next: Section) => {
    screen.current?.scrollTo(0, 0);
    setPage(next);
  };
  useLayoutEffect(() => {
    if (!request || handled.current === request.nonce) return;
    handled.current = request.nonce;
    navigate(requestedSection(request));
  }, [request]);
  const edit = (item?: Editor) => {
    screen.current?.scrollTo(0, 0);
    setEditor(item);
  };
  const title = 'OMP editor';
  return <VStack ref={screen} width="100%" className="preferences-panel standalone-domain models-screen" gap={3} role="region" aria-label={title}>
    <TileTabs className="models-nav" label={title + ' sections'} value={page} onChange={navigate}
      options={sections.map(section => ({value: section, label: section, short: shortLabel[section]}))} />
    <Activity mode={page === 'Providers' ? 'visible' : 'hidden'}>
      {editor && <HStack gap={2} vAlign="center" wrap="wrap">
        <InputIcon name="model" />
        <Heading level={3}>{editor === 'new' ? 'Add provider' : `Edit ${editor.id}`}</Heading>
        <Text type="supporting" color="secondary">Global</Text>
      </HStack>}
      <Settings screen={screen} providers editor={editor} edit={edit} />
    </Activity>
    <Activity mode={page === 'Model settings' ? 'visible' : 'hidden'}>
      <Settings screen={screen} providers={false} edit={edit} />
    </Activity>
    <Activity mode={page === 'Agent definitions' ? 'visible' : 'hidden'}>
      <AgentDefinitionsScreen inEditor session={session} sessionProject={sessionProject} />
    </Activity>
    <Activity mode={page === 'Workflows' ? 'visible' : 'hidden'}>
      <WorkflowsScreen session={session} project={project} harness={harness} />
    </Activity>
  </VStack>;
}
