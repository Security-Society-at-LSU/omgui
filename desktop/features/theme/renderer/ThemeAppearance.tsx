import {useMemo, useState} from 'react';
import {
  Button, CheckboxInput, Collapsible, HStack, Heading, List, ListItem, Selector, Text, TextArea, TextInput,
  VStack,
} from '@astryxdesign/core';
import {ActionDialog} from '../../../ui/TileDialog';
import {TileTabs} from '../../../ui/TileTabs';
import type {ThemeDraftEdit, ThemeEdit, ThemeSnapshot} from '../shared/api';
import {errorMessage} from '../../../app/shared/errorMessage';
import {useFormAction} from '../../../ui/useFormAction';
import {hex} from './themeRecipes';
import {useLiveTheme} from './liveTheme';
import {thoughtStreamKey, thoughtStreamMode, type ThoughtStreamMode} from './thoughtStream';
import {availableThemeId, contrastRatio, dependentThemes, isUserTheme, keyGroups, recipeKeys, recipeStates} from './themeAppearanceModel';

type Apply = (edit: ThemeEdit, message?: string, onSuccess?: () => void) => Promise<void>;
type ThemeControls = {snapshot: ThemeSnapshot; busy: boolean; apply: Apply};
const thoughtStreams: Record<ThoughtStreamMode, {label: string; description: string}> = {
  omgui: {label: 'Native omgui', description: 'Group past activity and open the latest tool call.'},
  omp: {label: 'Show everything', description: 'Expand every tool call and show full thoughts as they arrive.'},
  codex: {label: 'Codex', description: 'Start all thoughts and tool calls collapsed.'},
  claude: {label: 'Claude', description: 'Hide routine activity and rotate a working word while the session runs.'},
};
const thoughtStreamOptions = [
  {value: 'theme', label: 'Follow theme'},
  ...Object.entries(thoughtStreams).map(([value, {label}]) => ({value, label})),
];

function ValueEditor({snapshot, token, busy, apply}: ThemeControls & {token: string}) {
  const override = snapshot.overrides[token];
  const resolved = snapshot.values[token];
  const [draft, setDraft] = useState<string>();
  const candidate = draft?.trim();
  const canApply = !busy && !!candidate && candidate !== override;
  const saveOverride = (value: string | null) => apply({kind: 'override', key: token, value},
    value === null ? 'Override reset.' : 'Override applied.', () => setDraft(undefined));
  const submit = () => {
    if (canApply) void saveOverride(candidate);
  };
  return <VStack gap={2}>
    <VStack as="dl" gap={1} style={{margin: 0, overflowWrap: 'anywhere'}}>
      <VStack as="dt"><Text type="label">Effective value</Text></VStack>
      <HStack as="dd" gap={2} style={{margin: 0}}>
        {hex(resolved) &&
          <VStack as="span" aria-hidden="true" width="1em" height="1em"
            style={{backgroundColor: resolved, border: 'thin solid var(--color-border)', flexShrink: 0}} />}
        <Text type="code">{resolved ?? 'Not set'}</Text>
      </HStack>
      <VStack as="dt"><Text type="label">Source</Text></VStack>
      <VStack as="dd" style={{margin: 0}}><Text type="supporting">{snapshot.sources[token] ?? 'Not set'}</Text></VStack>
      {override !== undefined && <><VStack as="dt"><Text type="label">Profile override</Text></VStack>
        <VStack as="dd" style={{margin: 0}}><Text type="code">{override}</Text></VStack></>}
    </VStack>
    {token !== 'window.ground.image' ? <>
      {token === 'icon.set' && <Text type="supporting">Custom icon sets must be installed in a theme folder.</Text>}
      {token === 'window.ground.gradient.stops' && <Text type="supporting">Enter a TOML array, for example <code>["#000000", "#334488"]</code>.</Text>}
      <TextInput label={`Override ${token}`} value={draft ?? override ?? resolved ?? ''}
        isDisabled={busy} onChange={setDraft} onEnter={submit} />
      <HStack gap={2} wrap="wrap">
        <Button size="sm" label="Apply override" variant="primary" isDisabled={!canApply} onClick={submit} />
        <Button size="sm" label="Reset override" variant="ghost" isDisabled={busy || override === undefined}
          onClick={() => void saveOverride(null)} />
      </HStack>
    </> : <Text type="supporting">Ground images must be installed in a theme folder.</Text>}
  </VStack>;
}

function ThoughtStreamControl({snapshot, busy, apply}: ThemeControls) {
  const selected = snapshot.overrides[thoughtStreamKey] ?? 'theme';
  const {label, description} = thoughtStreams[thoughtStreamMode(snapshot.values)];
  return <VStack gap={1}>
    <Selector label="Thought stream" value={selected} options={thoughtStreamOptions} width="100%" size="sm"
      isDisabled={busy} description={selected === 'theme' ? `${label}: ${description}` : description}
      onChange={value => {
        if (!value || value === selected) return;
        void apply({kind: 'override', key: thoughtStreamKey, value: value === 'theme' ? null : value},
          value === 'theme' ? 'Thought stream follows the theme again.' : 'Thought stream saved.');
      }} />
    <Text type="supporting">Works with any harness. Chat can only show the details it shares.</Text>
  </VStack>;
}

function useInspectorSelection(keys: string[], initial: string, overrides?: ThemeSnapshot['overrides']) {
  const [selected, onChange] = useState(initial);
  const value = keys.includes(selected) ? selected : keys[0];
  const options = overrides
    ? keys.map(key => Object.hasOwn(overrides, key) ? {value: key, label: `${key} (overridden)`} : key)
    : keys;
  return {options, value, onChange, width: '100%', size: 'sm'} as const;
}

function ThemeInspector(controls: ThemeControls) {
  const {values, overrides} = controls.snapshot;
  const {tokens, recipes} = useMemo(() => keyGroups(values, overrides), [values, overrides]);
  const [mode, setMode] = useState<'tokens' | 'recipes'>('tokens');
  const category = useInspectorSelection([...tokens.keys()], 'color');
  const part = useInspectorSelection([...recipes.keys()], 'style.button.primary');
  const state = useInspectorSelection(part.value === 'style.sidebar.list' ? ['base'] : [...recipeStates], 'base');
  const fields = mode === 'tokens' ? tokens.get(category.value)
    : recipeKeys(part.value, state.value, recipes.get(part.value));
  const field = useInspectorSelection(fields ?? [], 'color.accent', overrides);
  return <Collapsible defaultIsOpen={false} trigger="Theme inspector and overrides">
    <VStack gap={3}>
      <Text type="supporting">Inspect resolved values and their sources. Overrides apply only to the current profile. Use numbers without units, colors such as #9cc4ff or accent@0.5, or the theme’s named values.</Text>
      <TileTabs label="Value type" value={mode} onChange={setMode}
        options={[{value: 'tokens', label: 'Tokens'}, {value: 'recipes', label: 'Recipes'}]} />
      {mode === 'tokens' ? <Selector label="Token group" {...category} /> : <>
        <Selector label="Component and part" {...part} />
        <Selector label="Recipe state" {...state} />
      </>}
      {field.value && <>
        <Selector label={mode === 'tokens' ? 'Token' : 'Recipe field'} {...field} />
        <ValueEditor key={`${controls.snapshot.active}:${field.value}`} token={field.value} {...controls} />
      </>}
    </VStack>
  </Collapsible>;
}

const sampleTabs = ['Chat', 'Terminal', 'Files', 'Changes'];
const sampleMessages: Record<string, string> = {
  'Accessibility review': 'The accessibility review is ready for a second look.',
  'Release notes': 'Updated the release notes to include the new theme controls.',
  'Research': 'Compare the results before choosing a final design.',
};
const sampleSessions = Object.keys(sampleMessages);
const contrastPairs = [['text', 'ground'], ['text.2', 'side'], ['text.3', 'card'], ['on.accent', 'accent'],
  ['on.warn.fill', 'warn.fill'], ['on.danger.fill', 'danger.fill']];

function ThemeGallery({values}: {values: ThemeSnapshot['values']}) {
  const [narrow, setNarrow] = useState(false);
  const [enlarged, setEnlarged] = useState(false);
  const [session, setSession] = useState(sampleSessions[0]);
  const [tab, setTab] = useState(sampleTabs[0]);
  const [draft, setDraft] = useState('');
  const [sample, setSample] = useState(sampleMessages[sampleSessions[0]]);
  const [field, setField] = useState('');
  const [deleting, setDeleting] = useState(false);
  const size = (role: string, fallback: number) => (Number(values[`text.${role}`]) || fallback) * (enlarged ? 2 : 1);
  const codeStyle = {fontSize: size('mono', 12), whiteSpace: 'pre-wrap', overflowWrap: 'anywhere'} as const;
  return <Collapsible defaultIsOpen={false} trigger="Appearance gallery">
    <VStack gap={3}>
      <Text type="supporting">Try the active theme with sample content. Nothing in this gallery changes your settings or sessions.</Text>
      <TileTabs label="Preview width" value={narrow ? 'narrow' : 'wide'} onChange={value => setNarrow(value === 'narrow')}
        options={[{value: 'wide', label: 'Wide'}, {value: 'narrow', label: 'Narrow'}]} />
      <CheckboxInput label="Enlarge sample text (200%)" size="sm" value={enlarged} onChange={setEnlarged} />
      <HStack gap={2} width="100%" maxWidth={narrow ? '22.5rem' : undefined} wrap="wrap">
        <VStack as="section" padding={3} data-omgui-recipe="container.side" aria-label="Sample sessions"
          style={{flex: narrow ? '1 1 100%' : '1 1 11rem', minInlineSize: 0}}>
          <Selector label="Sample session" width="100%" options={sampleSessions} value={session}
            onChange={value => {if (value) {setSession(value); setSample(sampleMessages[value]); setDeleting(false);}}} />
        </VStack>
        <VStack as="section" gap={2} padding={3} data-omgui-recipe="container.card" aria-label="Sample session content"
          style={{flex: narrow ? '1 1 100%' : '2 1 19rem', minInlineSize: 0, fontSize: size('body', 14), overflowWrap: 'anywhere'}}>
          <VStack as="h4" style={{fontSize: size('heading', 17)}}><Text type="inherit" weight="semibold">{session}</Text></VStack>
          <Selector label="Sample view" width="100%" value={tab} options={sampleTabs} onChange={setTab} />
          {tab === 'Chat' ? <>
            <VStack padding={3} data-omgui-recipe="container.raised" style={{whiteSpace: 'pre-wrap'}}>
              <Text as="p" type="inherit">{sample || 'No sample message. Send another sample to restore the preview.'}</Text>
            </VStack>
            {deleting ? <VStack padding={3} gap={2} data-omgui-recipe="container.popup">
              <Text as="p" type="inherit">Delete this sample message?</Text>
              <HStack gap={2} wrap="wrap">
                <Button label="Cancel" variant="ghost" onClick={() => setDeleting(false)} />
                <Button label="Delete sample" variant="destructive" onClick={() => {setSample(''); setDeleting(false);}} />
              </HStack>
            </VStack> : <HStack><Button label="Delete sample…" variant="ghost" isDisabled={!sample} onClick={() => setDeleting(true)} /></HStack>}
            <VStack padding={3} gap={2} align="start" data-omgui-recipe="container.composer">
              <TextArea label="Sample message" rows={2} width="100%" value={draft} onChange={setDraft} />
              <Button label="Send sample" variant="primary" isDisabled={!draft.trim()}
                onClick={() => {setSample(draft.trim()); setDraft(''); setDeleting(false);}} />
            </VStack>
          </> : tab === 'Terminal' ? <pre style={codeStyle}>$ git status --short{'\n'} M theme.toml</pre>
            : tab === 'Changes' ? <pre style={codeStyle}><del>− radius = "card"</del>{'\n'}<ins>+ radius = "row"</ins></pre>
              : <List edge="flush">{['theme.toml', 'fonts/', 'images/'].map(path => <ListItem key={path} label={<Text type="inherit">{path}</Text>} />)}</List>}
          <TextInput label="Sample field" value={field} onChange={setField} />
          <HStack gap={2} wrap="wrap"><Button label="Secondary action" onClick={() => setField('Sample value')} />
            <Button label="Disabled action" variant="primary" isDisabled /></HStack>
        </VStack>
      </HStack>
      <Heading level={4}>Text contrast</Heading>
      <Text type="supporting">Text over solid theme colors (WCAG AA target for normal text: 4.5:1). Image and gradient backgrounds are not included.</Text>
      <List edge="flush" density="compact">
        {contrastPairs.map(([fg, bg]) => {
          const ratio = contrastRatio(values[`color.${fg}`], values[`color.${bg}`]);
          const label = `${fg} on ${bg}: ${ratio === null ? 'Unavailable' : `${ratio.toFixed(2)}:1${ratio < 4.5 ? ' (below AA)' : ''}`}`;
          return <ListItem key={fg} label={<Text type="supporting">{label}</Text>}
            startContent={<VStack paddingBlock={1} paddingInline={2} aria-hidden="true"
              style={{color: values[`color.${fg}`], backgroundColor: values[`color.${bg}`], border: 'thin solid var(--color-border)'}}>
              <Text color="inherit">Aa</Text>
            </VStack>} />;
        })}
      </List>
    </VStack>
  </Collapsible>;
}

function ThemeFiles({snapshot, busy, apply}: ThemeControls) {
  const [name, setName] = useState('');
  const [includeSizing, setIncludeSizing] = useState(true);
  const [extend, setExtend] = useState(false);
  const [confirmation, setConfirmation] = useState<{id: string; revision: string}>();
  if (confirmation && confirmation.revision !== snapshot.target?.revision) setConfirmation(undefined);
  const {choices, active} = snapshot;
  const users = choices.filter(choice => isUserTheme(choice.id));
  const names = new Map(choices.map(({id, name}) => [id, name]));
  const deleting = users.find(choice => choice.id === confirmation?.id);
  const extendable = names.has(active) && isUserTheme(active);
  const nameText = name.trim();
  const canSave = !busy && !!nameText && nameText.length <= 256;
  const exportName = `${nameText || names.get(active) || active} (full)`;
  const dependents = deleting ? dependentThemes(deleting.id, choices) : [];
  const save = () => {
    if (canSave) void apply({kind: 'save', id: availableThemeId(nameText, choices), name: nameText,
      includeSizing, extend: extendable && extend}, `Saved “${nameText}” and made it active.`);
  };
  return <>
    <Collapsible defaultIsOpen={false} trigger="Save or export a theme">
      <VStack gap={3}>
        <Text type="supporting">Save switches to the new theme and removes the profile overrides it copied. Export writes a resolved theme without changing your profile.</Text>
        <TextInput label="Theme name" isDisabled={busy} value={name} onChange={setName} onEnter={save} />
        <CheckboxInput label="Include fonts and sizing" size="sm" value={includeSizing} isDisabled={busy} onChange={setIncludeSizing} />
        {extendable && <CheckboxInput label="Extend the current theme" size="sm" value={extend} isDisabled={busy} onChange={setExtend} />}
        <HStack gap={2} wrap="wrap">
          <Button size="sm" label="Save as theme" variant="primary" isDisabled={!canSave} onClick={save} />
          <Button size="sm" label="Export resolved theme" isDisabled={busy || exportName.length > 256}
            onClick={() => void apply({kind: 'export', id: availableThemeId(exportName, choices), name: exportName}, `Exported “${exportName}”.`)} />
        </HStack>
        {exportName.length > 256 && <Text type="supporting">Enter a shorter name to export the resolved theme.</Text>}
      </VStack>
    </Collapsible>
    <Collapsible defaultIsOpen={false} trigger={`Your themes (${users.length})`}>
      {users.length === 0 ? <Text type="supporting">No user themes yet.</Text> : <List edge="flush" hasDividers>
        {users.map(choice => <ListItem key={choice.id}
          label={choice.name + (choice.id === active ? ' (active)' : '')}
          description={`${choice.id}${choice.extends ? `, extends ${names.get(choice.extends) ?? choice.extends}` : ''}`}
          endContent={<Button label="Delete…" aria-label={`Delete ${choice.name}…`} variant="ghost"
            isDisabled={busy} onClick={() => {
              if (snapshot.target) setConfirmation({id: choice.id, revision: snapshot.target.revision});
            }} />} />)}
      </List>}
    </Collapsible>
    {deleting && <ActionDialog title="Delete theme" purpose="info" width="min(90vw, 27rem)" onCancel={() => setConfirmation(undefined)}
      confirm={{
        label: 'Delete theme',
        variant: 'destructive',
        isLoading: busy,
        onClick: () => {
          void apply({kind: 'delete', id: deleting.id}, `Deleted “${deleting.name}”.`).then(() => setConfirmation(undefined));
        },
      }}>
      <Text as="p">Delete “{deleting.name}” ({deleting.id}) and its bundled assets?</Text>
      {dependents.length > 0 && <Text as="p">These themes extend it and will no longer load: {dependents.map(choice => `${choice.name} (${choice.id})`).join(', ')}.</Text>}
    </ActionDialog>}
  </>;
}

interface AppearanceDraft {
  snapshot: ThemeSnapshot | null;
  changed: boolean;
  isDisabled: boolean;
  edit(command: ThemeDraftEdit): Promise<void>;
}

export function ThemeAppearance({draft}: {draft?: AppearanceDraft} = {}) {
  const {snapshot: live, error, edit, switching} = useLiveTheme();
  const inWorkspace = draft !== undefined;
  const snapshot = draft?.snapshot ?? live;
  const {busy: saving, feedback, clear, run} = useFormAction(errorMessage);
  const busy = saving || switching || !!error || !live?.target || draft?.isDisabled === true;
  if (feedback.notice && feedback.field !== undefined && feedback.field !== snapshot?.active) clear();
  const apply: Apply = (action, message, onSuccess) => run(async () => {
    const drafted = draft && (action.kind === 'select' || action.kind === 'override' || action.kind === 'plain');
    if (drafted) await draft.edit(action as ThemeDraftEdit);
    else await edit(action, live?.target);
    onSuccess?.();
    return drafted ? undefined : message;
  }, action.kind === 'select' || action.kind === 'save' ? action.id : undefined);
  return <VStack gap={3}>
    {error && <p className="preferences-error" role="alert">{error}</p>}
    {!snapshot ? !error && <Text type="supporting" role="status">Loading themes…</Text> : <>
      {!inWorkspace && <Text as="p" role="status" style={{overflowWrap: 'anywhere'}}>Active profile: {(!error && (snapshot.profileName || snapshot.target?.profileSlug)) || 'Unavailable'}</Text>}
      <Selector label="Theme" value={snapshot.choices.some(choice => choice.id === snapshot.active) ? snapshot.active : 'system'}
        options={snapshot.choices.map(choice => ({value: choice.id, label: choice.name}))} width="100%" size="sm" isDisabled={busy}
        onChange={value => {if (value && value !== snapshot.active) void apply({kind: 'select', id: value}, 'Theme saved.');}} />
      {inWorkspace && <>
      <CheckboxInput label="Plain background" size="sm" value={snapshot.values['window.plain'] === 'true'} isDisabled={busy}
        description="Turn off decorative backgrounds and window transparency for this profile."
        onChange={value => void apply({kind: 'plain', value})} />
      <ThoughtStreamControl snapshot={snapshot} busy={busy} apply={apply} />
      </>}
      {snapshot.notices.length > 0 && <VStack gap={1} role="status">
        <Heading level={3}>Theme notices</Heading>
        {[...new Set(snapshot.notices)].map(notice => <Text key={notice} as="p" type="supporting">{notice}</Text>)}
      </VStack>}
      {inWorkspace && <>
      <ThemeGallery values={snapshot.values} />
      <ThemeInspector key={live?.target?.profileSlug} snapshot={snapshot} busy={busy} apply={apply} />
      {draft?.changed && <Text type="supporting">Save or discard your appearance changes before saving, exporting or deleting theme files.</Text>}
      {live && <ThemeFiles key={`${live.target?.profileSlug ?? ''}:${live.active}`} snapshot={live} busy={busy || draft?.changed === true} apply={apply} />}
      </>}
    </>}
    {feedback.error && <p className="preferences-error" role="alert">{feedback.error}</p>}
    {feedback.notice && <p role="status">{feedback.notice}</p>}
  </VStack>;
}
