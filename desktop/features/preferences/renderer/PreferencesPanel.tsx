import {Collapsible} from '@astryxdesign/core/Collapsible';
import {client} from './client';
import {useSlots} from './slots';
import {useDomainResource} from '../../../ui/useDomainResource';
import {createContext, useContext, useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type FormEvent, type ReactNode, type RefObject} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader, PopupSettings} from '../../../ui/TileDialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Selector} from '@astryxdesign/core/Selector';
import {Switch} from '@astryxdesign/core/Switch';
import {Heading, Text} from '@astryxdesign/core/Text';
import {
  splitSelectors, type ModelRolesProps, type BusySendMode, type ComposerGlowSettings, type DocumentKey, type DocumentRow,
  type DocumentTab, type InteropLimits, type RoleInventory, type PreferencesDocument, type PreferencesProject,
  type PreferencesSettings, type Selectors, type SettingEdit,
} from '../shared/api';
import type {HarnessChoice} from '../../../app/shared/api';
import {
  configEditor, configGroupsFor, configsGroups, configTabLabel, initialConfigTarget, sectionForTarget,
  supportsDelegation, type ConfigHarness, type ConfigsTab,
} from './configScope';
import {publishGlowSettings} from './composerGlowSettings';
import {remoteFeed} from '../../../ui/remoteFeed';
import {chooseProjectFolder} from './chooseProjectFolder';
import {
  CHAT_LINE_LENGTH_MAX, CHAT_LINE_LENGTH_MIN, CHAT_TEXT_SIZE_DEFAULT, CHAT_TEXT_SIZE_MAX, CHAT_TEXT_SIZE_MIN,
  CHAT_TEXT_SIZE_STEP, MAX_RULE_BYTES, parseInteropLimit,
} from '../shared/preferences';
import './preferences.css';

const utf8 = new TextEncoder();
const settingsFeed = remoteFeed(() => client().preferencesSettings(), 'focus');
const rolesFeed = remoteFeed<RoleInventory | null>(previous => client().preferencesModelRoles(previous?.revision ?? null));
let chosenProject: PreferencesProject | null = null;
let appliedChatSize: number | undefined;
let requestedChatSize: number | undefined;

export async function stepChatTextSize(direction: 1 | -1): Promise<void> {
  const current = requestedChatSize ?? appliedChatSize;
  if (current === undefined) return;
  const next = Math.min(CHAT_TEXT_SIZE_MAX, Math.max(CHAT_TEXT_SIZE_MIN, current + direction * CHAT_TEXT_SIZE_STEP));
  if (next === current) return;
  const saving = requestedChatSize !== undefined;
  requestedChatSize = next;
  if (saving) return;
  try {
    let size: number;
    do {
      size = requestedChatSize;
      const started = settingsFeed.version;
      const settings = await client().preferencesEditSetting({kind: 'chatTextSize', value: size});
      if (!settings) return;
      await settingsFeed.commit(started, settings);
    } while (requestedChatSize !== size);
  } finally {
    requestedChatSize = undefined;
  }
}

function applyPreferences(settings: PreferencesSettings) {
  const {reduceMotion, chatLineLength, chatTextSize} = settings;
  appliedChatSize = chatTextSize;
  const root = document.documentElement;
  if (reduceMotion === null) delete root.dataset.omguiReduceMotion;
  else root.dataset.omguiReduceMotion = String(reduceMotion);
  if (chatLineLength === null) root.style.removeProperty('--omgui-chat-width');
  else root.style.setProperty('--omgui-chat-width', `${chatLineLength}ch`);
  if (chatTextSize === CHAT_TEXT_SIZE_DEFAULT) root.style.removeProperty('--omgui-chat-text-scale');
  else root.style.setProperty('--omgui-chat-text-scale', String(chatTextSize / 100));
  publishGlowSettings(settings.composerGlow, settings.reduceMotion);
}

export function useDesktopPreferences() {
  const [busyMessageMode, setBusyMessageMode] = useState<BusySendMode>('queue');
  useEffect(() => settingsFeed.subscribe(settings => {
    applyPreferences(settings);
    setBusyMessageMode(settings.busyMessageMode);
  }), []);
  return busyMessageMode;
}

function LoadState({error, reload}: {error?: string; reload: () => void}) {
  if (!error) return <p role="status">Loading…</p>;
  return <><p className="preferences-error" role="alert">{error}</p><Button label="Retry" size="sm" onClick={reload} /></>;
}

function Actions({children}: {children: ReactNode}) {
  return <div className="preferences-actions">{children}</div>;
}

function Notice({message, error}: {message?: string; error?: string}) {
  return <>{error && <p className="preferences-error" role="alert">{error}</p>}{message && <p role="status">{message}</p>}</>;
}

const ConfigDraft = createContext<((dirty: boolean) => void) | undefined>(undefined);
function useConfigDraft(dirty: boolean) {
  const report = useContext(ConfigDraft);
  useLayoutEffect(() => {
    report?.(dirty);
    return () => report?.(false);
  }, [dirty, report]);
}

const names: Record<DocumentTab, string> = {projectInstructions: 'Shared project instructions', rules: 'Rules', agents: 'Agents', skills: 'Skills'};
const scopeName: Record<DocumentKey['scope'], string> = {global: 'All projects', project: 'This project'};

export interface ChatRulesContext {
  harness?: string | null;
  project?: string | null;
  remote: boolean;
}

function ChatRulesSummary({harness, project, remote}: ChatRulesContext) {
  return <VStack gap={1}>
    <Heading level={3}>Instructions for this chat</Heading>
    {project && <Text type="supporting">Project: {project}</Text>}
    <Text as="p" type="supporting">
      {remote
        ? 'Remote chat. Only local files are shown.'
        : harness === 'omp'
          ? 'OMGUI cannot confirm which files omp actually loaded.'
          : 'See Settings → Interop for app rules.'}
    </Text>
  </VStack>;
}

function RuleEditor({document, documentKey, path, project, onSaved, onBack}: {
  document: PreferencesDocument; documentKey: DocumentKey; path: string; project: string | null;
  onSaved: (document: PreferencesDocument) => void; onBack: () => void;
}) {
  const original = document.text.replace(/\r\n?/g, '\n');
  const [draft, setDraft] = useState<PreferencesDocument>();
  const text = draft?.text ?? original;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [notice, setNotice] = useState<string>();
  const dirty = draft !== undefined;
  useConfigDraft(dirty);
  const tooLarge = text.length > MAX_RULE_BYTES || utf8.encode(text).length > MAX_RULE_BYTES;
  const revision = draft ? draft.revision : document.revision;
  const canSave = !busy && !tooLarge && dirty && (revision !== null || !!text.trim());

  async function edit(next: string | null) {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    setNotice(undefined);
    try {
      const saved = await client().preferencesEditRule(project, {key: documentKey, revision, text: next});
      if (saved) {
        onSaved(saved);
        setDraft(undefined);
        setNotice(next === null ? 'Rule deleted.' : 'Rule saved.');
      }
    } catch (cause) {
      setError(String(cause));
    } finally {
      setBusy(false);
    }
  }

  return <form className="preferences-fields" onSubmit={event => {event.preventDefault(); if (canSave) void edit(text);}}>
    <Text type="supporting" className="preferences-path">{scopeName[documentKey.scope]} · {path}</Text>
    <label>Rule Markdown
      <textarea autoFocus spellCheck={false} className="preferences-code" value={text} disabled={busy}
        onChange={event => {
          const text = event.currentTarget.value;
          setDraft(text === original ? undefined : {revision, text});
        }} />
    </label>
    <Notice error={tooLarge ? 'Rule text must be at most 256 KiB.' : error} message={notice} />
    <Actions>
      <Button type="submit" variant="primary" label="Save rule" isDisabled={!canSave} />
      {document.revision && <Button type="button" variant="secondary" label="Delete rule" isDisabled={busy || dirty} onClick={() => void edit(null)} />}
      {dirty && <Button type="button" variant="ghost" label="Discard changes" isDisabled={busy} onClick={() => setDraft(undefined)} />}
      <Button type="button" variant="ghost" label="Back to rules" isDisabled={busy || dirty} onClick={onBack} />
    </Actions>
  </form>;
}

function OpenDocument({selection, project, onChanged, onBack}: {
  selection: DocumentRow; project: string | null; onChanged: () => void; onBack: () => void;
}) {
  const {key, path} = selection;
  const fetch = useCallback(() => client().preferencesReadDocument(project, key), [project, key]);
  const {value, setValue, error, reload} = useDomainResource(fetch);
  const editable = key.kind === 'rules' || key.kind === 'instructions';
  return <>
    <Heading level={3}>{key.name}</Heading>
    {!value ? <><LoadState error={error} reload={reload} /><Button size="sm" label="Back to documents" onClick={onBack} /></>
      : editable ? <RuleEditor document={value} documentKey={key} path={path} project={project} onBack={onBack}
          onSaved={saved => {setValue(saved); onChanged();}} />
      : <>
        <Text type="supporting" className="preferences-path">{path}</Text>
        {value.revision === null ? <p>This document no longer exists.</p> : <pre className="preferences-code">{value.text}</pre>}
        <Button size="sm" label="Back to documents" onClick={onBack} />
      </>}
  </>;
}

function NewRule({project, onSelect, onBack}: {
  project: PreferencesProject | null; onSelect: (row: DocumentRow) => void; onBack: () => void;
}) {
  const [name, setName] = useState('');
  const [scope, setScope] = useState<DocumentKey['scope']>(project ? 'project' : 'global');
  useConfigDraft(name.length > 0);
  const valid = /^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$/.test(name);
  function open(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!valid) return;
    const filename = `${name}.md`;
    const prefix = scope === 'global' ? '~/.omp/agent/rules' : `${project?.label}/.omp/rules`;
    onSelect({key: {kind: 'rules', scope, name: filename}, path: `${prefix}/${filename}`, exists: false});
  }
  return <form onSubmit={open} className="preferences-fields">
    <label>Rule name<input autoFocus autoComplete="off" value={name} maxLength={64}
      onChange={event => setName(event.currentTarget.value)} /></label>
    <label>Scope<select value={scope} onChange={event => setScope(event.currentTarget.value === 'project' ? 'project' : 'global')}>
      <option value="global">All projects</option>
      {project && <option value="project">This project</option>}
    </select></label>
    <Actions><Button type="submit" variant="primary" label="Edit rule" isDisabled={!valid} />
      <Button label="Cancel" variant="ghost" onClick={onBack} /></Actions>
  </form>;
}

function DocumentConfigs({tab, chatRules}: {tab: DocumentTab; chatRules?: ChatRulesContext}) {
  const sharedOnly = tab === 'projectInstructions';
  const [project, setProject] = useState(chatRules || sharedOnly ? null : chosenProject);
  const [picking, setPicking] = useState(false);
  const [pickError, setPickError] = useState<string>();
  const [selection, setSelection] = useState<DocumentRow>();
  const [creating, setCreating] = useState(false);
  const fetch = useCallback(() => client().preferencesDocuments(project?.token ?? null, tab), [project, tab]);
  const {value, error, reload} = useDomainResource(sharedOnly && !project ? null : fetch);
  async function chooseProject() {
    setPicking(true);
    setPickError(undefined);
    try {
      const next = await chooseProjectFolder();
      if (next) {
        chosenProject = sharedOnly ? null : next;
        setProject(next);
      }
    } catch (cause) {
      setPickError(String(cause));
    } finally {
      setPicking(false);
    }
  }
  const listing = !selection && !creating;
  return <>
    {chatRules && <ChatRulesSummary {...chatRules} />}
    <Heading level={2}>{names[tab]}</Heading>
    {sharedOnly && !project && <Text as="p" type="supporting">{client().host === 'desktop'
      ? 'Choose a folder to edit shared instructions. Each harness decides which files to read.'
      : 'Use the desktop app to choose a local project folder.'}</Text>}
    {selection ? <OpenDocument selection={selection} project={project?.token ?? null} onChanged={reload} onBack={() => setSelection(undefined)} />
      : creating ? <NewRule project={project} onSelect={row => {setCreating(false); setSelection(row);}} onBack={() => setCreating(false)} />
      : null}
    {listing && <>
      <Actions>
        {project && !sharedOnly && <Button variant="ghost" size="sm" label="Show global files only" isDisabled={picking}
          onClick={() => {chosenProject = null; setProject(null);}} />}
        {client().host === 'desktop' && <Button variant="secondary" size="sm" label={project ? 'Change project folder…' : 'Choose project folder…'} isDisabled={picking} onClick={() => void chooseProject()} />}
        {tab === 'rules' && <Button variant="secondary" size="sm" label="New rule" isDisabled={picking} onClick={() => setCreating(true)} />}
        {(!sharedOnly || project) && <Button variant="ghost" size="sm" label="Refresh" isDisabled={picking} onClick={reload} />}
      </Actions>
      {project && <Text type="supporting" className="preferences-path">{project.label}</Text>}
      <Notice error={pickError} />
      {sharedOnly && !project ? null : !value || error ? <LoadState error={error} reload={reload} /> : value.length === 0 ? <p>No {names[tab].toLowerCase()} found.</p>
        : <ul className="preferences-list">{value.map(row => <li key={`${row.key.scope}:${row.key.kind}:${row.key.name}`}>
          <div><strong>{row.key.name}</strong><p>{scopeName[row.key.scope]} · {row.path}
            {row.key.name.endsWith('.md.disabled') ? ' · Disabled' : ''}</p></div>
          <Button size="sm" variant="secondary" label={row.exists ? `Open ${row.key.name}` : `Create ${row.key.name}`}
            isDisabled={picking} onClick={() => setSelection(row)} />
        </li>)}</ul>}
    </>}
  </>;
}

const emptySelectors: Selectors = {candidates: [], fallbacks: []};

function newRoleDraft(target: string) {
  return {target, before: emptySelectors, candidates: '', fallbacks: ''};
}

export function ModelRoles({settingsStamp, inEditor, onOpenEditor}: ModelRolesProps) {
  const [value, setValue] = useState<RoleInventory | null>();
  const [error, setError] = useState<string>();
  useEffect(() => rolesFeed.subscribe(setValue, setError), []);
  const lastSettings = useRef(settingsStamp);
  useEffect(() => {
    if (settingsStamp !== lastSettings.current) {
      lastSettings.current = settingsStamp;
      void rolesFeed.validate(value ?? null);
    }
  }, [settingsStamp, value]);
  const [role, setRole] = useState('default');
  const [creating, setCreating] = useState(false);
  const [draft, setDraft] = useState<{target: string; before: Selectors; candidates: string; fallbacks: string}>();
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string>();
  const [saveError, setSaveError] = useState<string>();
  useConfigDraft(draft !== undefined);
  const selected = value?.roles.find(item => item.role === role);
  const moved = draft && draft.target !== value?.target;
  const before = selected && 'error' in selected ? undefined
    : selected && !creating ? {candidates: selected.candidates, fallbacks: selected.fallbacks} : emptySelectors;
  const fields = draft ?? (value && before && {target: value.target, before, candidates: before.candidates.join(', '), fallbacks: before.fallbacks.join(', ')});
  const canSave = draft && before && !busy && !moved && /^[A-Za-z0-9_-]{1,64}$/.test(role)
    && (!creating || !!draft.candidates || !!draft.fallbacks);

  function resetDraft(next?: typeof draft) {
    setDraft(next);
    setNotice(undefined);
    setSaveError(undefined);
  }
  function select(next: string, custom: boolean) {
    setRole(next);
    setCreating(custom);
    resetDraft(custom && value ? newRoleDraft(value.target) : undefined);
  }
  async function save(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!canSave) return;
    setBusy(true);
    setNotice(undefined);
    setSaveError(undefined);
    try {
      const after = {candidates: splitSelectors(draft.candidates), fallbacks: splitSelectors(draft.fallbacks)};
      await client().preferencesEditModelRole({target: draft.target, role, before: draft.before, after});
      setValue(undefined);
      void rolesFeed.refresh();
      setNotice('Model role saved.');
      setDraft(undefined);
      setCreating(false);
    } catch (cause) {
      setSaveError(String(cause));
    } finally {
      setBusy(false);
    }
  }
  if (inEditor && !settingsStamp && (!value || error)) return null;
  return <>
    {!inEditor && <HStack gap={2} vAlign="center" wrap="wrap" hAlign="between" width="100%">
      <Heading level={2}>Model roles</Heading>
      {onOpenEditor && <Button label="Open OMP editor" size="sm" onClick={onOpenEditor} />}
    </HStack>}
    {!value || error ? <LoadState error={error} reload={rolesFeed.refresh} /> : <form className="preferences-fields" onSubmit={save}>
      {inEditor && <HStack hAlign="between" width="100%" gap={2} vAlign="center">
        <Heading level={3}>Model roles</Heading>
        <Button type="button" variant="secondary" size="sm" label={creating ? 'Cancel new role' : 'New role'}
          isDisabled={busy || !creating && !!draft} onClick={() => select(creating ? 'default' : '', !creating)} />
      </HStack>}
      <label>{inEditor ? creating ? 'New role name' : 'Global OMP role' : 'Role'}
        {creating ? <input value={role} placeholder="e.g. reviewer" maxLength={64} autoFocus autoComplete="off" disabled={busy} onChange={e => {
          setRole(e.currentTarget.value);
          if (!draft) setDraft(newRoleDraft(value.target));
        }} />
          : <select value={role} disabled={busy || !!(inEditor && draft)} onChange={e => select(e.currentTarget.value, false)}>
            {!selected && <option value={role}>{role}</option>}
            {value.roles.map(item => <option key={item.role} value={item.role}>{item.role}{'error' in item && ' (invalid)'}</option>)}
          </select>}
      </label>
      {selected && 'error' in selected && <Notice error={selected.error} />}
      {moved && <Notice error="The OMP config location changed. Discard these edits before continuing." />}
      {fields && <>
        <label>{inEditor ? 'Preferred models' : 'Model selectors'}<textarea value={fields.candidates} placeholder="e.g. provider/model:medium, @smol" disabled={busy}
          onChange={e => setDraft({...fields, candidates: e.currentTarget.value})} /></label>
        <label>{inEditor ? 'Fallback models' : 'Fallback chain'}<textarea value={fields.fallbacks} placeholder="e.g. provider/fallback, @default" disabled={busy}
          onChange={e => setDraft({...fields, fallbacks: e.currentTarget.value})} /></label>
        {inEditor && <Text type="supporting" color="secondary">Separate selectors with commas. Clear a field to reset it.</Text>}
      </>}
      <Notice error={saveError} message={notice} />
      <Actions>
        <Button type="submit" variant="primary" label="Save model role" isDisabled={!canSave} />
        {!inEditor && <Button type="button" variant="secondary" label={creating ? 'Cancel new role' : 'New role'} isDisabled={busy}
          onClick={() => select(creating ? 'default' : '', !creating)} />}
        {(!inEditor || draft && !creating) && <Button type="button" variant="ghost" label={inEditor ? 'Discard role edits' : 'Refresh'}
          isDisabled={busy} onClick={() => {resetDraft(); void rolesFeed.refresh();}} />}
      </Actions>
    </form>}
  </>;
}

const settingsGroups = [
  {label: 'Application', items: ['General', 'Appearance', 'Extensions']},
  {label: 'Connections', items: ['Harnesses', 'Accounts', 'Web app', 'Interop']},
] as const;
export type SettingsTab = typeof settingsGroups[number]['items'][number];

export type SettingsLeaveGuard = (proceed: () => void) => void;

type SaveOptions = {field?: string; saved?: string; onSaved?: () => void};

function useSettingsEditor() {
  const [value, setValue] = useState<PreferencesSettings>();
  const [error, setError] = useState<string>();
  useEffect(() => settingsFeed.subscribe(setValue, setError), []);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{field?: string; notice?: string; error?: string}>({});

  async function save(edit: SettingEdit, {field, saved = 'Setting saved.', onSaved}: SaveOptions = {}) {
    if (busy) return;
    setBusy(true);
    setFeedback({field});
    try {
      const started = settingsFeed.version;
      const next = await client().preferencesEditSetting(edit);
      if (next) {
        void settingsFeed.commit(started, next);
        setFeedback({field, notice: saved});
        onSaved?.();
      }
    } catch (cause) {
      setFeedback({field, error: String(cause)});
    } finally {
      setBusy(false);
    }
  }

  return {value, error, reload: settingsFeed.refresh, busy, notice: feedback.notice, saveError: feedback.error, field: feedback.field, save};
}

const reduceMotionNames = {system: 'Follow system', true: 'Always reduce', false: 'Don’t reduce'} as const;
const textSizes = Array.from({length: (CHAT_TEXT_SIZE_MAX - CHAT_TEXT_SIZE_MIN) / CHAT_TEXT_SIZE_STEP + 1},
  (_, index) => CHAT_TEXT_SIZE_MIN + index * CHAT_TEXT_SIZE_STEP);

function FieldFeedback({statusId, errorId, label, show, notice, error}: {
  statusId: string; errorId: string; label: string; show: boolean; notice?: string; error?: string;
}) {
  return <>
    {show && error && <p id={errorId} className="preferences-error" role="alert">Couldn’t save {label}. {error}</p>}
    <p id={statusId} className="preferences-field-status" role="status">{show && notice}</p>
  </>;
}

const glowSwitches = [
  ['working', 'While the agent is working'],
  ['voice', 'During voice chat'],
  ['waiting', 'While waiting for your input'],
] as const;

function ComposerGlowControls({glow, busy, save, notice, error}: {
  glow: ComposerGlowSettings; busy: boolean; save: SaveSetting; notice?: string; error?: string;
}) {
  const statusId = useId();
  const errorId = useId();
  const update = (patch: Partial<ComposerGlowSettings>) => void save({kind: 'composerGlow', value: {...glow, ...patch}},
    {field: 'composerGlow', saved: 'Composer glow saved.'});

  return <VStack as="section" gap={1} width="100%" aria-label="Composer glow" aria-busy={busy} aria-describedby={error ? errorId : statusId}>
    <Switch label="Enable composer glow" value={glow.enabled} isDisabled={busy} size="sm" labelPosition="start"
      labelSpacing="spread" width="100%" onChange={enabled => update({enabled})} />
    <Collapsible trigger="Glow options" defaultIsOpen={false}>
      <VStack gap={2}>
        {glowSwitches.map(([key, label]) => (
          <VStack key={key} className="preferences-switch-row">
            <Switch label={label} value={glow[key]} isDisabled={busy || !glow.enabled}
              size="sm" labelPosition="start" labelSpacing="spread" width="100%"
              onChange={checked => update({[key]: checked})} />
          </VStack>
        ))}
      </VStack>
      <fieldset className="preferences-fields" disabled={busy || !glow.enabled} aria-label="Glow options">
        <label>Voice source<select value={glow.source} disabled={!glow.voice}
          onChange={event => update({source: event.currentTarget.value as ComposerGlowSettings['source']})}>
          <option value="microphone">Microphone</option>
          <option value="speech">AI speech</option>
          <option value="both">Both</option>
        </select></label>
        <label>Glow palette<select value={glow.palette}
          onChange={event => update({palette: event.currentTarget.value as ComposerGlowSettings['palette']})}>
          <option value="lime">Lime · Blue · Lavender</option>
          <option value="sunset">Lavender · Teal · Orange</option>
          <option value="white">White</option>
          <option value="custom">Custom</option>
        </select></label>
        {glow.palette === 'custom' && <HStack gap={2} width="100%" className="preferences-glow-colors">
          {glow.colors.map((color, index) => (
            <label key={index}>Color {index + 1}
              <input type="color" defaultValue={color} ref={input => {
                if (!input) return;
                input.value = color;
                const commit = () => {
                  const colors: ComposerGlowSettings['colors'] = [...glow.colors];
                  colors[index] = input.value;
                  update({colors});
                };
                input.addEventListener('change', commit);
                return () => input.removeEventListener('change', commit);
              }} />
            </label>
          ))}
        </HStack>}
      </fieldset>
    </Collapsible>
    <FieldFeedback statusId={statusId} errorId={errorId} label="composer glow" show notice={notice} error={error} />
  </VStack>;
}

export function AppearanceSettings({leaveGuard, onAdvanced}: {leaveGuard?: RefObject<SettingsLeaveGuard | null>; onAdvanced?: () => void} = {}) {
  const {ThemeAppearance} = useSlots();
  const {value, error, reload, busy, notice, saveError, field, save} = useSettingsEditor();
  const [lengthDraft, setLengthDraft] = useState<string>();
  const [leaving, setLeaving] = useState<(() => void) | null>(null);
  const textSizeRef = useRef<HTMLSelectElement>(null);
  const lengthRef = useRef<HTMLInputElement>(null);
  const motionStatusId = useId();
  const motionErrorId = useId();
  const textSizeHelpId = useId();
  const textSizeStatusId = useId();
  const textSizeErrorId = useId();
  const lengthHelpId = useId();
  const lengthPendingId = useId();
  const lengthStatusId = useId();
  const lengthErrorId = useId();

  const savedLength = value?.chatLineLength ?? null;
  const length = lengthDraft ?? savedLength?.toString() ?? '';
  const lengthValue = length === '' ? null : Number(length);
  const validLength = lengthValue === null || /^\d+$/.test(length) && lengthValue >= CHAT_LINE_LENGTH_MIN && lengthValue <= CHAT_LINE_LENGTH_MAX;
  const lengthPending = value !== undefined && lengthDraft !== undefined && (!validLength || lengthValue !== savedLength);

  useLayoutEffect(() => {
    if (!leaveGuard) return;
    leaveGuard.current = proceed => {
      if (lengthPending) setLeaving(current => current ?? proceed);
      else proceed();
    };
    return () => { leaveGuard.current = null; };
  }, [leaveGuard, lengthPending]);

  useEffect(() => {
    if (leaving && !lengthPending) {
      setLeaving(null);
      leaving();
    }
  }, [leaving, lengthPending]);

  if (!value) {
    return <div className="preferences-panel appearance-settings"><LoadState error={error} reload={reload} /></div>;
  }
  const lengthName = lengthValue === null ? 'theme default' : String(lengthValue);
  const lengthSaved = lengthValue === null ? 'Chat line length reset to theme default.' : `Chat line length applied: ${lengthValue}.`;
  const applyLength = (onSaved?: () => void) => void save({kind: 'chatLineLength', value: lengthValue},
    {field: 'chatLineLength', saved: lengthSaved, onSaved: () => { setLengthDraft(undefined); onSaved?.(); }});
  const continueEditing = () => {
    setLeaving(null);
    requestAnimationFrame(() => lengthRef.current?.focus());
  };

  return <div className="preferences-panel appearance-settings">
    <div className="preferences-content">
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Heading level={2}>Appearance</Heading>
        {onAdvanced && <Button label="Advanced appearance" size="sm" variant="secondary" onClick={onAdvanced} />}
      </HStack>
      <ThemeAppearance />
      <ComposerGlowControls glow={value.composerGlow} busy={busy} save={save}
        notice={field === 'composerGlow' ? notice : undefined} error={field === 'composerGlow' ? saveError : undefined} />
      <div className="preferences-fields" aria-busy={busy}>
        <div className="preferences-fields">
          <label>Reduce motion<select value={value.reduceMotion === null ? 'system' : String(value.reduceMotion)}
            aria-disabled={busy} aria-describedby={field === 'reduceMotion' && saveError ? motionErrorId : motionStatusId}
            onChange={event => {
              const choice = event.currentTarget.value as keyof typeof reduceMotionNames;
              void save({kind: 'reduceMotion', value: choice === 'system' ? null : choice === 'true'},
                {field: 'reduceMotion', saved: `Reduce motion saved: ${reduceMotionNames[choice]}.`});
            }}>
            <option value="system">{reduceMotionNames.system}</option><option value="true">{reduceMotionNames.true}</option>
            <option value="false">{reduceMotionNames.false}</option>
          </select></label>
          <FieldFeedback statusId={motionStatusId} errorId={motionErrorId} label="reduce motion"
            show={field === 'reduceMotion'} notice={notice} error={saveError} />
        </div>
        <div className="preferences-fields">
          <label>Text size<select ref={textSizeRef} value={String(value.chatTextSize)}
            aria-disabled={busy} aria-describedby={`${textSizeHelpId} ${field === 'chatTextSize' && saveError ? textSizeErrorId : textSizeStatusId}`}
            onChange={event => {
              const size = Number(event.currentTarget.value);
              void save({kind: 'chatTextSize', value: size}, {field: 'chatTextSize', saved: `Text size saved: ${size}%.`});
            }}>
            {textSizes.map(size => <option key={size} value={size}>
              {size === CHAT_TEXT_SIZE_DEFAULT ? `${size}% (default)` : `${size}%`}
            </option>)}
          </select></label>
          <Text as="p" id={textSizeHelpId} type="supporting">Chat zoom · Ctrl + / −</Text>
          <Actions><Button type="button" size="sm" variant="ghost" label="Reset text size"
            isDisabled={busy || value.chatTextSize === CHAT_TEXT_SIZE_DEFAULT}
            onClick={event => {
              const reset = event.currentTarget;
              void save({kind: 'chatTextSize', value: CHAT_TEXT_SIZE_DEFAULT}, {
                field: 'chatTextSize', saved: `Text size reset to ${CHAT_TEXT_SIZE_DEFAULT}%.`, onSaved: () => {
                  const active = reset.ownerDocument.activeElement;
                  if (active === reset || active === reset.ownerDocument.body) textSizeRef.current?.focus();
                },
              });
            }} /></Actions>
          <FieldFeedback statusId={textSizeStatusId} errorId={textSizeErrorId} label="text size"
            show={field === 'chatTextSize'} notice={notice} error={saveError} />
        </div>
        <form className="preferences-fields" onSubmit={event => {
          event.preventDefault();
          if (lengthPending && validLength) applyLength();
        }}>
          <label>Chat line length<input ref={lengthRef} inputMode="numeric" value={length} placeholder="Theme default" readOnly={busy}
            onChange={event => setLengthDraft(event.currentTarget.value)} aria-invalid={!validLength}
            aria-describedby={`${lengthHelpId} ${lengthPendingId} ${field === 'chatLineLength' && saveError ? lengthErrorId : lengthStatusId}`} /></label>
          <Text as="p" id={lengthHelpId} type="supporting">{CHAT_LINE_LENGTH_MIN}–{CHAT_LINE_LENGTH_MAX} characters</Text>
          <p id={lengthPendingId} className={`preferences-field-status ${validLength ? 'preferences-pending' : 'preferences-error'}`}
            role="status">{lengthPending ? (validLength
              ? 'Unapplied change. Select Apply line length to save it.'
              : `Not applied. Enter a whole number from ${CHAT_LINE_LENGTH_MIN} to ${CHAT_LINE_LENGTH_MAX}, or leave it empty.`) : null}</p>
          <Actions><Button type="submit" size="sm" variant="primary" label="Apply line length" isDisabled={busy || !validLength || lengthValue === savedLength} />
            <Button type="button" size="sm" variant="ghost" label="Reset line length" isDisabled={busy || lengthValue === null && savedLength === null}
              onClick={() => void save({kind: 'chatLineLength', value: null},
                {field: 'chatLineLength', saved: 'Chat line length reset to theme default.', onSaved: () => setLengthDraft(undefined)})} /></Actions>
          <FieldFeedback statusId={lengthStatusId} errorId={lengthErrorId} label="chat line length"
            show={field === 'chatLineLength'} notice={notice} error={saveError} />
        </form>
      </div>

    </div>
    {leaving && lengthPending && <Dialog aria-label="Apply chat line length?" isOpen purpose="form" width="min(90vw, 28rem)"
      onOpenChange={open => { if (!open && !busy) continueEditing(); }}>
      <VStack gap={3}>
        <DialogHeader title="Apply chat line length?" />
        <Text as="p">{validLength
          ? `Chat line length has an unapplied change: ${lengthName}.`
          : `Chat line length “${length}” isn’t valid. Enter a whole number from ${CHAT_LINE_LENGTH_MIN} to ${CHAT_LINE_LENGTH_MAX}, or leave it empty.`}</Text>
        <Text as="p" type="supporting">Discard keeps the saved line length. Other saved settings don’t change.</Text>
        {field === 'chatLineLength' && saveError &&
          <p className="preferences-error" role="alert">Couldn’t apply chat line length. {saveError}</p>}
        <HStack gap={2} hAlign="end" wrap="wrap">
          <Button label="Continue editing" variant="ghost" isDisabled={busy} onClick={continueEditing} />
          <Button label="Discard" variant="secondary" isDisabled={busy} onClick={() => {
            setLengthDraft(undefined);
            setLeaving(null);
            leaving();
          }} />
          <Button label="Apply" variant="primary" isLoading={busy} isDisabled={busy || !validLength}
            onClick={() => applyLength(() => {
              setLeaving(null);
              leaving();
            })} />
        </HStack>
      </VStack>
    </Dialog>}
  </div>;
}

const interopLimitFields = [
  ['depth', 'Maximum delegation depth'],
  ['children', 'Maximum live delegated children per parent'],
  ['live', 'Maximum live delegated sessions'],
] as const;

type SaveSetting = (edit: SettingEdit, options?: SaveOptions) => Promise<void>;

function DelegationSwitches({harness, disabled, busy, save, supportedOnly}: {
  harness: ConfigHarness; busy: boolean; disabled: boolean; save: SaveSetting; supportedOnly?: boolean;
}) {
  return <>
    {harness.interopRestriction && <Text as="p" type="supporting">Unavailable: {harness.interopRestriction}</Text>}
    {harness.interopInject !== null ? <Switch label={`Inject session tools for ${harness.label}`} value={harness.interopInject === true}
      description={harness.interopCallerRestriction ?? undefined}
      isDisabled={disabled} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
      onChange={checked => void save({kind: 'interopHarness', harness: harness.id, injection: true, value: checked})} />
      : !supportedOnly && <Text as="p" type="supporting">{harness.interopCallerRestriction ?? 'This harness does not accept app session tools.'}</Text>}
    {harness.interopCallerMode !== null && <Switch label={`Use ${harness.label} permissions for delegation`}
      description={`When off, delegation is read-only. When on, ${harness.label} can start other sessions with up to Full access, allowing them to edit files and run commands without asking.`}
      value={harness.interopCallerMode} isDisabled={disabled} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
      onChange={checked => void save({kind: 'interopCallerMode', harness: harness.id, value: checked})} />}
    {harness.interopTarget !== null || (!supportedOnly && harness.interopTargetReason) ? <Switch label={`Allow ${harness.label} as a delegation target`} value={harness.interopTarget === true}
      description={harness.interopTarget === null ? `Unavailable: ${harness.interopTargetReason ?? 'enforcement of delegated access has not been verified.'}`
        : harness.id === 'claude-code' || harness.id === 'codex'
          ? 'Other sessions can use your CLI account and quota. Verified levels are enforced. Unverified levels need opt-in.'
          : undefined}
      isDisabled={disabled || harness.interopTarget === null} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
      onChange={checked => void save({kind: 'interopHarness', harness: harness.id, injection: false, value: checked})} />
      : !supportedOnly && <Text as="p" type="supporting">Unavailable: {harness.interopTargetReason ?? 'enforcement of delegated access has not been verified.'}</Text>}
    {harness.interopLevels.length > 0 && <VStack gap={1}>
      {harness.interopLevels.map(level => <Text key={level.level} as="p" type="supporting">
        {level.level}: {level.status === 'verified' ? 'Verified' : level.status === 'unverified' ? `Unverified — ${level.caveat ?? 'not verified by live evidence'}` : `Unsupported — ${level.reason ?? 'not supported'}`}
      </Text>)}
    </VStack>}
    {harness.interopAllowUnverified !== null && <Switch label={`Allow unverified access levels for ${harness.label}`}
      description="Unverified levels use a native mapping that live evidence has not confirmed. Disabling is always allowed."
      value={harness.interopAllowUnverified} isDisabled={busy} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
      onChange={checked => void save({kind: 'interopUnverified', harness: harness.id, value: checked})} />}
  </>;
}

function AppRulesSwitch({harness, busy, save, label = harness.label}: {
  harness: ConfigHarness; busy: boolean; save: SaveSetting; label?: string;
}) {
  if (harness.appRules === null) return null;
  return <Switch label={label} value={harness.appRules} isDisabled={busy}
    size="sm" labelPosition="start" labelSpacing="spread" width="100%"
    onChange={checked => void save({kind: 'appRules', harness: harness.id, value: checked})} />;
}

function InteropControls({value, busy, save}: {
  value: PreferencesSettings; busy: boolean; save: SaveSetting;
}) {
  const [draft, setDraft] = useState<Partial<InteropLimits>>({});
  const limits = {...value.interopLimits, ...draft};
  const depth = parseInteropLimit(limits.depth);
  const children = parseInteropLimit(limits.children);
  const live = parseInteropLimit(limits.live);
  const invalid = depth === null || children === null || live === null;
  const changed = depth !== value.interopLimits.depth || children !== value.interopLimits.children || live !== value.interopLimits.live;
  const disabled = busy || !value.interopEnabled;
  return <>
    <VStack as="section" gap={3} className="preferences-group">
      <Heading level={3}>Delegation</Heading>
      <Switch label="Enable session interop"
        description="Turning off blocks existing sessions too."
        value={value.interopEnabled} isDisabled={busy} size="sm" labelPosition="start" labelSpacing="spread" width="100%"
        onChange={checked => void save({kind: 'interopEnabled', value: checked})} />
      <Text as="p" type="supporting">Targets must also enforce the granted access and be available on this device.</Text>
      {value.harnesses.map(harness => (
        <VStack key={harness.id} gap={1} className="preferences-switch-row">
          <Text as="p" type="label">{harness.label}</Text>
          <DelegationSwitches busy={busy} harness={harness} disabled={disabled} save={save} />
        </VStack>
      ))}
    </VStack>
    <VStack as="section" gap={3} className="preferences-group">
      <Heading level={3}>Delegation limits</Heading>
      <Text as="p" type="supporting">
        Zero blocks new delegations.
      </Text>
      <form className="preferences-fields" onSubmit={event => {
        event.preventDefault();
        if (!disabled && changed && depth !== null && children !== null && live !== null) {
          void save({kind: 'interopLimits', value: {depth, children, live}}, {onSaved: () => setDraft({})});
        }
      }}>
        {interopLimitFields.map(([field, label]) => (
          <label key={field}>{label}<input inputMode="numeric" value={limits[field]} disabled={disabled}
            aria-invalid={parseInteropLimit(limits[field]) === null}
            onChange={event => {
              const text = event.currentTarget.value;
              setDraft(current => ({...current, [field]: text}));
            }} /></label>
        ))}
        {invalid && <Text as="p" type="supporting">Each limit must be a non-negative whole number in range.</Text>}
        <Actions><Button type="submit" size="sm" variant="primary" label="Save limits" isDisabled={disabled || invalid || !changed} /></Actions>
      </form>
    </VStack>
  </>;
}

function WindowSettings() {
  const popups = useContext(PopupSettings);
  const [enabled, setEnabled] = useState<boolean>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string>();
  useEffect(() => {
    void client().backgroundMode().then(setEnabled, cause => setError(String(cause)));
  }, []);
  async function change(next: boolean) {
    setSaving(true);
    setError(undefined);
    try {
      await client().setBackgroundMode(next);
      setEnabled(next);
    } catch (cause) {
      setError(String(cause));
    } finally {
      setSaving(false);
    }
  }
  return <VStack as="section" gap={3} className="preferences-group">
    <Heading level={3}>Window</Heading>
    <Switch label="Keep running after closing the window"
      value={enabled ?? false} isDisabled={enabled === undefined || saving} size="sm"
      labelPosition="start" labelSpacing="spread" width="100%" onChange={next => void change(next)} />
    <Switch label="Open popups inside tiles" htmlName="tilePopups"
      value={popups.local ?? false} isDisabled={popups.local === undefined || saving} size="sm"
      labelPosition="start" labelSpacing="spread" width="100%" onChange={next => {
        setSaving(true);
        setError(undefined);
        void popups.save(next).catch(cause => setError(String(cause))).finally(() => setSaving(false));
      }} />
    <VStack className="preferences-setting-row">
      <Text as="p" type="supporting">Quit stops all work.</Text>
      <Button size="sm" label="Quit app" isDisabled={saving}
        onClick={() => void client().quitApp().catch(cause => setError(String(cause)))} />
    </VStack>
    <Notice error={error} />
  </VStack>;
}

function FastRefreshSettings({busy}: {busy: boolean}) {
  const refresh = client().fastRefresh;
  const [switching, setSwitching] = useState(false);
  const [error, setError] = useState<string>();
  if (!refresh) return null;
  const toggle = async () => {
    setSwitching(true);
    setError(undefined);
    try {
      await refresh.toggle();
    } catch (cause) {
      setError(String(cause));
    } finally {
      setSwitching(false);
    }
  };
  return <VStack as="section" gap={3} className="preferences-group">
    <Heading level={3}>Developer</Heading>
    <VStack className="preferences-setting-row">
      <VStack gap={1} className="preferences-setting-copy">
        <Text as="p" type="label">Fast Refresh is {refresh.enabled ? 'on' : 'off'}</Text>
        <Text as="p" type="supporting">
          {refresh.enabled ? 'Reloads UI edits on save.'
            : 'Reload UI edits until quit.'}
        </Text>
      </VStack>
      <Button size="sm" label={refresh.enabled ? 'Disable Fast Refresh' : 'Enable Fast Refresh'}
        isDisabled={busy} isLoading={switching} onClick={() => void toggle()} />
    </VStack>
    <Notice error={error} />
  </VStack>;
}

function GeneralOrInteropSettings({tab}: {tab: Exclude<SettingsTab, 'Appearance' | 'Harnesses' | 'Accounts' | 'Web app'>}) {
  const {value, error, reload, busy, notice, saveError, save} = useSettingsEditor();
  const defaultHarnessId = useId();
  const defaultHarnessHelpId = useId();
  const busyModeLabelId = useId();
  const busyModeHelpId = useId();
  if (!value) return <LoadState error={error} reload={reload} />;

  const appRuleHarnesses = value.harnesses.filter(
    (harness): harness is typeof harness & {appRules: boolean} => harness.appRules !== null,
  );

  return <>
    <Heading level={2}>{tab}</Heading>
    <VStack gap={3} width="100%" className="preferences-groups" aria-busy={busy}>
      {tab === 'General' ? <>
        {client().host === 'desktop' && <WindowSettings />}
        <VStack as="section" gap={3} className="preferences-group">
          <Heading level={3}>Sessions</Heading>
          <VStack className="preferences-setting-row">
            <VStack gap={1} className="preferences-setting-copy">
              <label htmlFor={defaultHarnessId}>Default harness</label>
              <Text as="p" id={defaultHarnessHelpId} type="supporting">
                For new chats.
              </Text>
            </VStack>
            <VStack className="preferences-setting-control">
              <select id={defaultHarnessId} aria-describedby={defaultHarnessHelpId}
                value={value.defaultHarness} disabled={busy}
                onChange={event => void save({kind: 'defaultHarness', value: event.currentTarget.value})}>
                {!value.harnesses.some(h => h.id === value.defaultHarness) &&
                  <option value={value.defaultHarness}>{value.defaultHarness}</option>}
                {value.harnesses.map(h => <option key={h.id} value={h.id}>{h.label}</option>)}
              </select>
            </VStack>
          </VStack>
        </VStack>
        <VStack as="section" gap={3} className="preferences-group">
          <Heading level={3}>Composer</Heading>
          <VStack className="preferences-setting-row">
            <VStack gap={1} className="preferences-setting-copy">
              <Text as="p" id={busyModeLabelId} type="label">Messages while busy</Text>
              <Text as="p" id={busyModeHelpId} type="supporting">
                Queue waits for the next turn. Steer joins the current turn. Ctrl+Enter switches once.
              </Text>
            </VStack>
            <VStack className="preferences-setting-control">
              <SegmentedControl label="Messages while busy" aria-labelledby={busyModeLabelId}
                aria-describedby={busyModeHelpId} value={value.busyMessageMode} size="sm" isDisabled={busy}
                onChange={mode => {
                  if (mode === 'queue' || mode === 'steer') void save({kind: 'busyMessageMode', value: mode});
                }}>
                <SegmentedControlItem value="queue" label="Queue" />
                <SegmentedControlItem value="steer" label="Steer" />
              </SegmentedControl>
            </VStack>
          </VStack>
        </VStack>
        <FastRefreshSettings busy={busy} />
      </> : <>
        <InteropControls value={value} busy={busy} save={save} />
        <VStack as="section" gap={3} className="preferences-group">
          <Heading level={3}>App rules</Heading>
          <Text as="p" type="supporting">Let the app provide rules to harnesses without native rules integration.</Text>
          {appRuleHarnesses.length > 0 && (
            <VStack gap={2} className="preferences-switch-list">
              {appRuleHarnesses.map(harness => (
                <VStack key={harness.id} className="preferences-switch-row">
                  <AppRulesSwitch harness={harness} busy={busy} save={save} />
                </VStack>
              ))}
            </VStack>
          )}
        </VStack>
      </>}
    </VStack>
    <Notice message={notice} error={saveError} />
  </>;
}

function Settings({tab, appearanceGuard, onAdvanced}: {onAdvanced?: () => void; tab: SettingsTab; appearanceGuard: RefObject<SettingsLeaveGuard | null>}) {
  const {AccountsPanel, HarnessesPanel, WebAppPanel, ExtensionSettings} = useSlots();
  if (tab === 'Harnesses') return <HarnessesPanel shown />;
  if (tab === 'Extensions') return <ExtensionSettings />;
  if (tab === 'Appearance') return <AppearanceSettings leaveGuard={appearanceGuard} onAdvanced={onAdvanced} />;
  if (tab === 'Accounts') return <AccountsPanel />;
  if (tab === 'Web app') return <WebAppPanel />;
  return <GeneralOrInteropSettings tab={tab} />;
}

export {configTabLabel, type ConfigsTab};

export const settingsTabs = settingsGroups.flatMap(group => [...group.items]);
export const configTabs = configsGroups.flatMap(group => [...group.items]);

function NavGroup<T extends string>({label, items, active, onSelect}: {
  label: string; items: readonly T[]; active: T; onSelect: (tab: T) => void;
}) {
  const labelId = useId();
  return (
    <VStack gap={1} role="group" aria-labelledby={labelId} className="preferences-nav-group">
      <Text as="p" id={labelId} type="supporting" color="secondary" className="preferences-nav-label">{label}</Text>
      {items.map(tab => {
        const current = tab === active;
        return (
          <Button
            key={tab}
            label={tab}
            size="sm"
            variant={current ? 'secondary' : 'ghost'}
            className="preferences-nav-item"
            aria-current={current ? 'page' : undefined}
            onClick={() => onSelect(tab)}
          />
        );
      })}
    </VStack>
  );
}

type OpenOmpEditor = (section: 'roles' | 'agents') => void;

function Configs({tab, target, onTarget, onSelect, harnesses, chatRules, contentRef, onOpenOmpEditor}: {
  tab: ConfigsTab; target: string | null; onTarget: (harness: ConfigHarness) => void; onSelect: (tab: ConfigsTab) => void;
  harnesses?: HarnessChoice[] | null; chatRules?: ChatRulesContext; contentRef: RefObject<HTMLElement | null>;
  onOpenOmpEditor?: OpenOmpEditor;
}) {
  const {ToolsPanel} = useSlots();
  const {value, error, reload, busy, save, saveError, notice, field} = useSettingsEditor();
  if (!value) return <VStack gap={2} padding={3}><LoadState error={error} reload={reload} /></VStack>;
  const choices = value.harnesses.map(item => ({
    ...item, label: item.id === 'omp' ? 'OMP' : item.label,
    unavailableReason: harnesses?.find(h => h.id === item.id)?.unavailableReason,
  }));
  const selected = choices.find(option => option.id === target);
  const omp = choices.find(option => option.id === 'omp');
  const harness = selected?.id ?? null;
  const editor = configEditor(tab, harness);
  const feedback = `${harness}/${tab}`;
  const saveForTarget: SaveSetting = edit => save(edit, {field: feedback});
  return <>
    <nav className="preferences-nav configs-nav" aria-label="Configs sections">
      <Selector label="Configuration harness" placeholder="Choose a harness" size="sm" width="100%"
        containerClassName="configs-target" options={choices.map(({id, label}) => ({value: id, label}))}
        value={harness ?? undefined} isDisabled={busy} onChange={id => {
          const next = choices.find(item => item.id === id);
          if (next) onTarget(next);
        }} />
      {configGroupsFor(selected).map(group => <NavGroup<ConfigsTab> key={group.label}
        label={group.label} items={group.items} active={tab} onSelect={onSelect} />)}
    </nav>
    <section ref={contentRef} className="preferences-content" aria-label={tab} tabIndex={0}>
      {target && !selected && <Text as="p" role="status">This device has no registered harness for {target}.</Text>}
      {selected?.unavailableReason && <Text as="p" role="status">{selected.label} is unavailable. {selected.unavailableReason}</Text>}
      {editor === null ? <>
        <Heading level={2}>{tab}</Heading>
        <Text as="p" type="supporting">{selected?.label ?? 'This harness'} does not use OMP files.</Text>
        {omp && <Button label="Configure OMP" size="sm" onClick={() => onTarget(omp)} />}
      </> : editor === 'delegation' ? <>
        <Heading level={2}>Delegation</Heading>
        {selected && supportsDelegation(selected) ? <VStack className="preferences-groups" width="100%" gap={3}>
          {!value.interopEnabled && <Text as="p" type="supporting">Enable Settings → Interop to edit.</Text>}
          <DelegationSwitches busy={busy} harness={selected} disabled={busy || !value.interopEnabled} save={saveForTarget} supportedOnly />
        </VStack> : <Text as="p" type="supporting">{selected?.interopRestriction ?? 'Choose a harness that supports delegation.'}</Text>}
      </> : editor === 'tools' ? <ToolsPanel harness={harness} harnesses={choices} embedded />
        : editor === 'roles' ? <ModelRoles onOpenEditor={onOpenOmpEditor && (() => onOpenOmpEditor('roles'))} />
        : editor === 'agents' ? <>
          <Heading level={2}>Agent definitions</Heading>
          <Text as="p" type="supporting">Global and project agents.</Text>
          {onOpenOmpEditor && <Button label="Open OMP editor" size="sm" onClick={() => onOpenOmpEditor('agents')} />}
        </> : <>
          {tab === 'Rules' && selected && selected.appRules !== null && <VStack className="preferences-groups" width="100%" gap={1}>
            <AppRulesSwitch harness={selected} busy={busy} save={saveForTarget} label={`Provide app rules to ${selected.label}`} />
          </VStack>}
          <DocumentConfigs key={`${editor}:${harness}`} tab={editor}
            chatRules={tab === 'Rules' && target === initialConfigTarget(undefined, chatRules) ? chatRules : undefined} />
        </>}
      {field === feedback && <Notice error={saveError} message={notice} />}
    </section>
  </>;
}

export function PreferencesPanel({page, initialConfig, initialSettings = 'General', leaveRef, chatRules, harness, harnesses, onOpenOmpEditor, onAdvanced}: {
  onAdvanced?: () => void;
  onOpenOmpEditor?: OpenOmpEditor;
  harness?: string | null; harnesses?: HarnessChoice[] | null;
  page: 'Configs' | 'Settings'; initialConfig?: ConfigsTab; initialSettings?: SettingsTab; chatRules?: ChatRulesContext;
  leaveRef?: RefObject<SettingsLeaveGuard | null>;
}) {
  const [target, setTarget] = useState(() => initialConfigTarget(harness, chatRules));
  const [config, setConfig] = useState<ConfigsTab>(initialConfig ?? (target === 'omp' ? 'Model roles' : 'Rules'));
  const [settings, setSettings] = useState<SettingsTab>(initialSettings);
  const dirty = useRef(false);
  const report = useCallback((next: boolean) => { dirty.current = next; }, []);
  const [discard, setDiscard] = useState<(() => void) | null>(null);
  const contentRef = useRef<HTMLElement>(null);
  const appearanceGuard = useRef<SettingsLeaveGuard | null>(null);
  const activeTab = page === 'Settings' ? settings : config;
  const leave = useCallback<SettingsLeaveGuard>(proceed => {
    const guard = appearanceGuard.current;
    if (guard) guard(proceed);
    else if (dirty.current) setDiscard(current => current ?? proceed);
    else proceed();
  }, []);

  useEffect(() => {
    if (!leaveRef) return;
    leaveRef.current = leave;
    return () => { leaveRef.current = null; };
  }, [leaveRef, leave]);

  useLayoutEffect(() => {
    contentRef.current?.scrollTo({top: 0, left: 0, behavior: 'instant'});
  }, [page, activeTab, target]);

  const selectConfig = (tab: ConfigsTab) => {
    if (tab !== config) leave(() => setConfig(tab));
  };
  const selectTarget = (next: ConfigHarness) => {
    if (next.id !== target) leave(() => {
      setTarget(next.id);
      setConfig(sectionForTarget(config, next));
    });
  };
  const selectSettings = (tab: SettingsTab) => {
    if (tab !== settings) leave(() => setSettings(tab));
  };

  return <VStack gap={0} className="preferences-panel preferences-shell">
    {page === 'Configs' ? <ConfigDraft.Provider value={report}>
      <Configs tab={config} target={target} onTarget={selectTarget} onSelect={selectConfig} harnesses={harnesses}
        chatRules={chatRules} contentRef={contentRef} onOpenOmpEditor={onOpenOmpEditor} />
    </ConfigDraft.Provider> : <>
      <nav className="preferences-nav" aria-label="Settings sections">
        {settingsGroups.map(group => <NavGroup<SettingsTab> key={group.label}
          label={group.label} items={'webAccess' in client() ? group.items : group.items.filter(item => item !== 'Web app')} active={settings} onSelect={selectSettings} />)}
      </nav>
      <section ref={contentRef} className="preferences-content" aria-label={activeTab} tabIndex={0}>
        <Settings tab={settings} appearanceGuard={appearanceGuard} onAdvanced={onAdvanced} />
      </section>
    </>}
    {discard && <Dialog isOpen aria-label="Discard configuration changes?" purpose="form" onOpenChange={open => {if (!open) setDiscard(null);}}>
      <VStack gap={3}>
        <DialogHeader title="Discard configuration changes?" />
        <Text as="p">You have unsaved changes in {config}.</Text>
        <HStack gap={2} hAlign="end">
          <Button label="Continue editing" variant="secondary" onClick={() => setDiscard(null)} />
          <Button label="Discard" variant="destructive" onClick={() => {dirty.current = false; setDiscard(null); discard();}} />
        </HStack>
      </VStack>
    </Dialog>}
  </VStack>;
}
