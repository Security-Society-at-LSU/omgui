import {useFormAction} from '../../../ui/useFormAction';
import {TileTabs} from '../../../ui/TileTabs';
import {Activity, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Button, HStack, Heading, Icon, Text, VStack} from '@astryxdesign/core';
import {useSlots} from './slots';
import {client} from './client';
import {filterGroups, groupModels} from './groupModels';
import {harnessUnchanged, overrideUnchanged} from './modelDrafts';
import {WorkflowsScreen} from './WorkflowsScreen';
import {AgentDefinitionsScreen} from './AgentDefinitionsScreen';
import {useDomainResource, type PollTarget} from '../../../ui/useDomainResource';
import {modelErrorText} from '../../session-controls/shared/api';
import {splitSelectors} from '../../preferences/shared/api';
import {defaultSelect, action, ghostAction, Feedback, resourceStatus, submit, textFields, useEditor, useModelSuggestions} from './domainScreenControls';
import {InputIcon} from '../../../ui/InputIcons';
import {PlusIcon} from 'lucide-react';
import type {CustomProvider, HarnessDefault, ModelOverride, ModelSettings, ModelSettingsChange} from '../shared/api';

const loadSettings = () => client().modelsSettings();

const overrideLabels: Record<string, string> = {
  name: 'Display name', contextWindow: 'Context window (tokens)', maxContextWindow: 'Maximum context (tokens)',
  maxTokens: 'Maximum output (tokens)', reasoning: 'Reasoning', contextPromotionTarget: 'Larger context model',
  compactionModel: 'Compaction model', preferWebsockets: 'Prefer WebSockets',
};
const apiName = (api: string) => api === 'openai-completions' ? 'OpenAI compatible (chat)' : api || 'Default API';

function resumeDraft(unchanged: boolean, resume: () => void, busy: boolean) {
  return unchanged ? <>
    <Feedback notice="Other settings changed on disk. Your draft is still here." />
    {action('Continue draft with latest settings', resume, busy)}
  </> : <Feedback error="These settings changed on disk. Copy any edits you want to keep, then discard your draft to see the latest values." />;
}

function Overrides({settings, busy, change}: SettingsProps) {
  const [draft, setDraft] = useState<ModelOverride & {revision: string; existing?: ModelOverride}>();
  const cancel = () => setDraft(undefined);
  const edit = (item?: ModelOverride) => setDraft({...(item ?? {selector: '', fields: {}}), revision: settings.revision, existing: item});
  const stale = draft && draft.revision !== settings.revision;
  const selector = draft?.existing?.selector ?? draft?.selector.trim();
  const current = draft && settings.overrides.find(item => item.selector === selector);
  const duplicate = !draft?.existing && current;
  const unsupportedOnly = draft?.existing && !Object.keys(draft.existing.fields).length;
  const invalid = !draft || !selector || stale || !!duplicate ||
    ((!draft.existing || unsupportedOnly) && !Object.keys(draft.fields).length);
  const {id, suggestions} = useModelSuggestions(draft && settings.models);
  return <VStack gap={2}>
    {!draft && <HStack gap={1} wrap="wrap">
      {settings.overrides.map(item => <Button key={item.selector} label={`Edit ${item.selector}`} size="sm" variant="ghost"
        isDisabled={busy} onClick={() => edit(item)}>
        {item.selector}
      </Button>)}
      {action('Add override', () => edit(), busy)}
    </HStack>}
    {draft && <form className="preferences-fields" onSubmit={submit(() => {
      if (!invalid && selector) void change({kind: 'override', value: {selector, fields: draft.fields}}, draft.revision, cancel);
    })}>
      <label>Model selector
        <input placeholder="Choose or enter provider/model" list={id} required
          {...textFields(draft, setDraft, busy || !!draft.existing)('selector')} />
      </label>
      {suggestions}
      {duplicate && <>
        <Feedback error="This model already has an override. Edit it to review your changes alongside its saved settings." />
        {action('Edit existing override', () => setDraft({selector: duplicate.selector, existing: duplicate,
          revision: settings.revision, fields: {...duplicate.fields, ...draft.fields}}), busy)}
      </>}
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
      {unsupportedOnly && !stale && <Feedback notice="This override has no editable fields. Remove it directly in models.yml." />}
      {stale && !duplicate && resumeDraft(overrideUnchanged(draft.existing, current), () => setDraft({...draft, revision: settings.revision}), busy)}
      <VStack className="preferences-actions" gap={2}>
        <Button label="Save override" type="submit" isDisabled={busy || invalid} />
        {draft.existing && <Button label="Remove override" isDisabled={busy || stale || unsupportedOnly}
          onClick={() => void change({kind: 'removeOverride', id: draft.selector}, draft.revision, cancel)} />}
        <Button label="Cancel" variant="ghost" isDisabled={busy} onClick={cancel} />
      </VStack>
    </form>}
  </VStack>;
}

type EditModel = (change: ModelSettingsChange, revision?: string, onSaved?: () => void) => Promise<void>;
type Editor = 'new' | CustomProvider;
type SettingsProps = {settings: ModelSettings; busy: boolean; change: EditModel};

function EnabledModels({settings, busy, change}: SettingsProps) {
  const [query, setQuery] = useState('');
  const catalog = useMemo(() => groupModels(settings.models, settings.providers), [settings.models, settings.providers]);
  const groups = useMemo(() => filterGroups(catalog, query), [catalog, query]);
  const enabled = useMemo(() => settings.models.filter(item => item.enabled).length, [settings.models]);
  const expand = groups.length === 1 || !!query.trim();
  return <details className="models-section">
    <summary>Enabled models · {enabled} of {settings.models.length}</summary>
    {settings.models.length === 0 ? <Text type="supporting">No models reported by OMP.</Text> :
      <VStack gap={1} className="models-groups">
        <VStack className="preferences-fields" gap={1}>
          <input type="search" aria-label="Filter models" placeholder="Filter by provider or model" value={query}
            onChange={event => setQuery(event.currentTarget.value)} />
        </VStack>
        {!groups.length && <Text type="supporting" role="status">No matching models.</Text>}
        {groups.map(group => <details className="models-section" key={group.id} open={expand}>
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
  const custom = new Set(settings.customProviders.map(item => item.id));
  const other = settings.providers.filter(item => !custom.has(item.id));
  return <>
    <VStack gap={1}>
      <HStack gap={2} vAlign="center" hAlign="between" wrap="wrap">
        <Heading level={3}>Custom providers</Heading>
        <Button label="Add provider" variant="primary" size="sm" isDisabled={busy}
          icon={<Icon icon={PlusIcon} />} onClick={() => edit('new')} />
      </HStack>
      {!settings.customProviders.length && <Text type="supporting">No custom providers yet.</Text>}
      {settings.customProviders.length > 0 && <ul className="preferences-list models-rows">
        {settings.customProviders.map(item => <li key={item.id}>
          {enabled(item.id)}
          <VStack gap={0}>
            <Text weight="medium">{item.id}</Text>
            <Text type="supporting">{item.models.length === 1 ? '1 model' : `${item.models.length} models`} · {apiName(item.api)}</Text>
          </VStack>
          {ghostAction(`Edit ${item.id}`, () => edit(item), busy, 'Edit')}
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
  const field = textFields(provider, value => setDraft({...draft, value}), busy);
  const modelInput = useRef<HTMLInputElement>(null);
  const modelIds = (text: string) => [...new Set([...provider.models, ...splitSelectors(text)])];
  const ids = modelIds(draft.pending);
  function setModels(models: string[], pending = draft.pending) {
    setDraft({...draft, value: {...provider, models}, pending});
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
  const invalid = duplicate || stale || draft.keyRejected;
  return <form className="preferences-fields models-editor" onSubmit={submit(() => {
    if (invalid) return;
    const auth = keepAuth ? 'keep' : provider.auth;
    const apiKeyEnv = auth === 'apiKey' ? provider.apiKeyEnv ?? '' : '';
    void change({kind: 'customProvider', value: {...provider, models: ids, auth, apiKeyEnv}}, draft.revision, close);
  })}>
    <VStack gap={3} className="models-fields">
      <label>{original ? 'Provider ID · fixed' : 'Provider ID · required'}<input name="providerId" required readOnly={!!original} maxLength={128}
        placeholder="e.g. lab" autoFocus={!original} autoComplete="off" spellCheck={false}
        pattern="(?:[a-zA-Z0-9_.]|-)+" title="Use letters, numbers, dots, underscores or hyphens."
        {...field('id')} />
      </label>
      {defaultSelect('API type', field('api'), settings.apis, apiName)}
      <label className="models-wide">Base URL<input type="url" maxLength={2048} pattern="https?://.+" title="Use an HTTP or HTTPS URL."
        placeholder="e.g. http://localhost:1234/v1"
        autoFocus={!!original} autoComplete="off" spellCheck={false}
        {...field('baseUrl')} /></label>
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
              setModels(ids, '');
            }}
            onPaste={event => {
              const text = event.clipboardData.getData('text');
              if (!/[\n,]/.test(text)) return;
              event.preventDefault();
              const input = event.currentTarget;
              const pasted = input.value.slice(0, input.selectionStart ?? 0) + text + input.value.slice(input.selectionEnd ?? 0);
              setModels(modelIds(pasted), '');
            }}
            onChange={event => setDraft({...draft, pending: event.currentTarget.value})} />
          </label>
          <Button label="Add model" icon={<Icon icon={PlusIcon} />}
            isDisabled={busy || !draft.pending.trim()} onClick={() => setModels(ids, '')} />
        </HStack>
        {provider.models.length ? <HStack gap={1} wrap="wrap" aria-label="Added models">
          {provider.models.map((model, index) => <HStack className="models-id" gap={1} vAlign="center" key={index}>
            <Text type="code">{model}</Text>
            <Button label={`Remove ${model}`} isIconOnly size="sm" variant="ghost" isDisabled={busy}
              icon={<Icon icon="close" size="sm" />} onClick={() => setModels(provider.models.filter((_, i) => i !== index))} />
          </HStack>)}
        </HStack> : <Text type="supporting">Press Enter to add one, or paste a comma or newline list.</Text>}
      </VStack>
      {stale && (canResume ? <>
        <Text as="p" role="status">Settings changed on disk. Review the endpoint before continuing. Private credentials may have changed.</Text>
        {action('Continue draft with latest settings', () => setDraft({...draft, revision: settings.revision}), busy)}
      </> : <Feedback error="This provider changed on disk. Your draft is still here. Copy any changes to keep, then cancel and reopen the form." />)}
      <Feedback error={error} />
      <HStack className="models-actions" gap={2} width="100%" wrap="wrap" vAlign="center" hAlign="between" paddingBlockStart={3}>
        {original && ghostAction('Remove provider…', () => void change({kind: 'removeCustomProvider', id: original.id}, draft.revision, close), busy || stale)}
        <HStack gap={2} vAlign="center" wrap="wrap">
          <Button label="Cancel" variant="ghost" isDisabled={busy} onClick={() => close(true)} />
          <Button label="Save provider" variant="primary" type="submit" isLoading={busy}
            isDisabled={busy || invalid} />
        </HStack>
      </HStack>
    </form>;
}

function HarnessForm({item, busy, change, revision}: {item: HarnessDefault; busy: boolean; change: EditModel; revision: string}) {
  const {model, effort} = item;
  const {draft, dirty, revision: baseline, original, field, reset, select} = useEditor({
    draft: {model, effort}, original: item, revision,
  }, busy);
  const unchanged = harnessUnchanged(original, item);
  const stale = dirty && (baseline !== revision || !unchanged);
  return <form className="preferences-fields" onSubmit={submit(() => {
    if (dirty && !stale) void change({kind: 'harness', id: item.harness, ...draft,
      beforeModel: original.model, beforeEffort: original.effort}, baseline, reset);
  })}>
    <Heading level={4}>{item.name}</Heading>
    {item.configPath && <Text type="supporting">{item.configPath}</Text>}
    <VStack className="models-fields" gap={2}>
      <label>Model<input placeholder="Harness default" {...field('model')} /></label>
      {defaultSelect('Thinking level', field('effort'), item.efforts)}
    </VStack>
    {stale && resumeDraft(unchanged, () => select({draft, original, revision, dirty}), busy)}
    <HStack gap={2} wrap="wrap">
      <Button label={`Save ${item.name} defaults`} type="submit" size="sm" isDisabled={busy || !dirty || stale}>Save defaults</Button>
      {dirty && ghostAction('Discard changes', reset, busy)}
    </HStack>
  </form>;
}

function Settings({screen, providers = false}: {screen: PollTarget; providers?: boolean}) {
  const [editor, setEditor] = useState<Editor>();
  function edit(item?: Editor) {
    screen.current?.scrollTo(0, 0);
    setEditor(item);
  }
  const {ModelRoles, invalidateModelCatalog, watchModelSettings} = useSlots();
  const resource = useDomainResource(loadSettings, screen, watchModelSettings);
  const {busy, feedback: message, clear, run, reportError} = useFormAction(modelErrorText);
  const settings = resource.value;
  const reload = () => run(async () => {
    await client().modelsRefresh();
    invalidateModelCatalog();
    resource.reload();
  });
  const change: EditModel = (action, revision = settings?.revision, onSaved) => run(async () => {
    if (!revision) return;
    const saved = await client().modelsEdit(revision, action);
    if (!saved) return;
    resource.setValue(saved);
    invalidateModelCatalog(saved.stamp);
    onSaved?.();
    const removed = action.kind === 'removeOverride' ? action.id
      : action.kind === 'override' && !Object.keys(action.value.fields).length ? action.value.selector : undefined;
    if (removed && saved.overrides.some(item => item.selector === removed)) {
      return reportError('Only editable fields were removed. Remove the remaining override directly in models.yml.');
    }
    if (action.kind !== 'customProvider' || saved.catalogError || !action.value.models.length) return 'Model settings saved.';
    const enabled = new Set(saved.models.filter(row => row.enabled).map(row => row.selector));
    const missing = action.value.models.some(id => !enabled.has(`${action.value.id}/${id}`));
    return missing ? 'Provider saved. Check authentication and enabled models for missing IDs.'
      : `Provider ${action.value.id} saved.`;
  });
  return <>
    {editor && <HStack gap={2} vAlign="center" wrap="wrap">
      <InputIcon name="model" />
      <Heading level={3}>{editor === 'new' ? 'Add provider' : `Edit ${editor.id}`}</Heading>
      <Text type="supporting">Global</Text>
    </HStack>}
    {!providers && <ModelRoles inEditor settingsStamp={settings?.stamp} />}
    {resourceStatus({...resource, error: resource.error && modelErrorText(resource.error)})}
    {!settings && editor && <Button label="Cancel" variant="ghost" onClick={() => edit()} />}
    {settings && <VStack gap={2}>
      {!editor && <Feedback error={message.error} />}
      {message.notice && !editor && <HStack gap={2} vAlign="center" wrap="wrap">
        <Icon icon="success" color="success" /><Feedback notice={message.notice} />
      </HStack>}
      {settings.catalogError && <Feedback error={`Model list not updated. ${modelErrorText(settings.catalogError)}`} />}
      {editor ? <ProviderEditor {...{settings, busy, change, editor}} error={message.error}
        close={cancel => { if (cancel) clear(); edit(); }} />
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
      {!resource.error && <HStack>{ghostAction('Reload model settings', () => void reload(), busy)}</HStack>}
      </>}
    </VStack>}
  </>;
}

type EditorRequest = {tab: 'roles' | 'agents'; nonce: number};

export function ModelsScreen({session = null, sessionProject, harness = null, project, request}: {
  session?: string | null; sessionProject?: string | null; harness?: string | null; project?: string | null; request?: EditorRequest;
} = {}) {
  const screen = useRef<HTMLElement>(null);
  const sections = [
    {label: 'Providers', short: 'Providers', panel: <Settings screen={screen} providers />},
    {label: 'Model settings', short: 'Models', panel: <Settings screen={screen} />},
    {label: 'Agent definitions', short: 'Agents', panel: <AgentDefinitionsScreen session={session} sessionProject={sessionProject} />},
    {label: 'Workflows', short: 'Workflows', panel: <WorkflowsScreen session={session} project={project} harness={harness} />},
  ] as const;
  type Section = typeof sections[number]['label'];
  const requested: Section = request?.tab === 'agents' ? 'Agent definitions' : request?.tab === 'roles' ? 'Model settings' : 'Providers';
  const [page, setPage] = useState<Section>(requested);
  const handled = useRef(request?.nonce);
  const navigate = (next: Section) => {
    screen.current?.scrollTo(0, 0);
    setPage(next);
  };
  useLayoutEffect(() => {
    if (!request || handled.current === request.nonce) return;
    handled.current = request.nonce;
    navigate(requested);
  }, [request, requested]);
  const title = 'OMP editor';
  return <VStack ref={screen} width="100%" className="preferences-panel standalone-domain models-screen" gap={3} role="region" aria-label={title}>
    <TileTabs className="models-nav" label={title + ' sections'} value={page} onChange={navigate}
      options={sections.map(({label, short}) => ({value: label, label, short}))} />
    {sections.map(({label, panel}) => <Activity key={label} mode={page === label ? 'visible' : 'hidden'}>
      {panel}
    </Activity>)}
  </VStack>;
}
