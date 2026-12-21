import {client} from './client';
import {useDomainResource, type PollTarget} from '../../../ui/useDomainResource';
import {useCallback, useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {Icon} from '@astryxdesign/core/Icon';
import type {AgentChange, AgentDraft, AgentRef} from '../shared/api';
import {splitSelectors, type PreferencesProject} from '../../preferences/shared/api';
import {FolderIcon} from '../../../ui/SidebarIcons';
import {defaultOptions, Feedback, ModelSelectors, ResourceStatus, submit, useEditorAction} from './domainScreenControls';

const blank: AgentDraft = {name: '', description: '', model: [], thinking: '', tools: [], spawns: [], body: ''};
const reference = ({id, revision}: AgentRef): AgentRef => ({id, revision});
function selection(agent?: AgentRef, draft: AgentDraft = blank, copy = false) {
  return {base: copy ? null : agent ?? null, template: copy ? agent ?? null : null,
    dirty: copy, modelText: draft.model.join(', '),
    draft: copy ? {...draft, name: `${draft.name.slice(0, 59)}-copy`} : draft};
}

function Checks({legend, choices, values, onChange}: {legend: string; choices: string[]; values: string[]; onChange: (values: string[]) => void}) {
  const options = [...new Set([...choices, ...values])];
  if (!options.length) return null;
  return <details className="models-section">
    <summary>{legend} · {values.length || (legend === 'Tools' ? 'OMP defaults' : 'None')}</summary>
    <VStack className="models-checks" gap={1}>{options.map(name => <label key={name}>
      <input type="checkbox" checked={values.includes(name)} onChange={event => onChange(event.currentTarget.checked
        ? [...values, name] : values.filter(value => value !== name))} /><Text type="inherit" color="inherit">{name}</Text>
    </label>)}</VStack>
  </details>;
}

export function AgentDefinitionsScreen({session, sessionProject}: {session: string | null; sessionProject?: string | null}) {
  const actions = useRef<HTMLElement>(null);
  const [scope, setScope] = useState<'session' | 'user' | PreferencesProject>('session');
  const project = typeof scope === 'object' ? scope : null;
  const picker = useEditorAction();
  const [draftTarget, setDraftTarget] = useState<{session: string | null; project?: string | null}>();
  const origin = draftTarget ?? {session, project: sessionProject};
  const listingSession = scope === 'session' ? origin.session : null;
  const folder = project?.label ?? (listingSession ? origin.project : null);
  const changedChat = scope === 'session' && origin.session !== session;
  const dirtyChanged = useCallback((dirty: boolean) => {
    setDraftTarget(previous => dirty ? previous ?? {session, project: sessionProject} : undefined);
  }, [session, sessionProject]);
  const chooseProject = () => picker.run(async () => {
    const answer = await client().preferencesChooseProject();
    if (answer) setScope(answer);
  });
  const disabled = picker.busy || !!draftTarget;
  return <>
    <HStack ref={actions} gap={1} vAlign="center" wrap="wrap">
      {client().host === 'desktop' ? <Button label={project ? 'Change project folder…' : 'Choose project folder…'} icon={<Icon icon={FolderIcon} />} tooltip={folder ?? undefined}
        variant="ghost" size="sm" isDisabled={disabled} onClick={() => void chooseProject()}>
        {folder || 'Choose project…'}
      </Button> : folder && <Text type="supporting">{folder}</Text>}
      {(project || session && scope === 'session') && <Button label="Show user agents only" size="sm" variant="ghost" isDisabled={disabled}
        onClick={() => setScope('user')}>User only</Button>}
      {session && scope !== 'session' && <Button label="Use current session project" size="sm" variant="ghost" isDisabled={disabled}
        onClick={() => setScope('session')}>Follow chat</Button>}
    </HStack>
    {draftTarget && <Text as="p" type="supporting" role="status">{changedChat
      ? 'This draft belongs to the previous selection.'
      : 'Save or discard edits to switch agents or folders.'}</Text>}
    {changedChat && <Button label="Discard draft and follow chat" size="sm" isDisabled={picker.busy} onClick={() => dirtyChanged(false)} />}
    <Feedback {...picker.feedback} />
    <Definitions key={project ? `folder:${project.token}` : listingSession ? `session:${listingSession}` : 'user'}
      actions={actions} session={listingSession} projectToken={project?.token ?? null} onDirtyChange={dirtyChanged} />
  </>;
}

function Definitions({actions, session, projectToken, onDirtyChange}: {
  actions: PollTarget; session: string | null; projectToken: string | null; onDirtyChange: (dirty: boolean) => void;
}) {
  const target = {session, projectToken};
  const deferred = useRef<(() => void) | null>(null);
  const load = useCallback(() => {
    const listing = client().agentDefinitions({session, projectToken});
    deferred.current?.();
    deferred.current = null;
    return listing;
  }, [session, projectToken]);
  const tools = useCallback(() => client().agentDefinitionChoices({session, projectToken}), [session, projectToken]);
  const listing = useDomainResource(load, actions);
  const choices = useDomainResource(tools, actions, deferred);
  const [editor, setEditor] = useState(() => selection());
  const {base, template, draft, dirty, modelText} = editor;
  useLayoutEffect(() => onDirtyChange(dirty), [dirty, onDirtyChange]);
  const {busy, feedback, clear, run} = useEditorAction();
  const agents = listing.value?.agents ?? [];
  const source = base ?? template;
  const selected = agents.find(agent => agent.id === source?.id);
  const current = base && selected;
  const conflict = source !== null && selected?.revision !== source.revision;
  const clash = agents.find(agent => agent.id !== base?.id && agent.name === draft.name.trim());
  const update = (changes: Partial<AgentDraft>) => setEditor({...editor, dirty: true, draft: {...draft, ...changes}});
  function show(next: typeof editor) {
    setEditor(next);
    clear();
  }
  function choose(agent?: AgentRef, copy = false) {
    if (busy) return;
    if (!agent) return show(selection());
    const ref = reference(agent);
    return run(async () => show(selection(ref, await client().agentDefinitionDraft(target, ref), copy)));
  }
  const save = (change: AgentChange) => run(async () => {
    const saved = await client().agentDefinitionEdit(target, change);
    if (!saved) return;
    listing.setValue(saved.listing);
    const row = saved.listing.agents.find(agent => agent.id === saved.selected);
    show(row && saved.draft ? selection(reference(row), saved.draft) : selection());
    return change.kind === 'delete' ? 'Agent deleted.' : change.kind === 'enabled'
      ? change.enabled ? 'Agent enabled.' : 'Agent disabled.' : 'Agent definition saved.';
  });
  return <>
    <ResourceStatus error={listing.error ?? choices.error} loading={!listing.value || !choices.value} reload={() => {
      if (listing.error) listing.reload();
      if (choices.error) choices.reload();
    }} />
    {listing.value && <VStack gap={2}>
      <HStack className="preferences-fields models-agent-picker" gap={2} wrap="wrap" vAlign="end">
        <label>Agent definition<select aria-label="Agent definition" disabled={busy || dirty} value={base?.id ?? ''}
          onChange={event => void choose(agents.find(agent => agent.id === event.currentTarget.value))}>
          <option value="">New global agent</option>
          {base && !current && <option value={base.id}>{draft.name} · Missing</option>}
          {agents.map(agent => <option key={agent.id} value={agent.id}>
            {agent.name} · {agent.scope === 'user' ? 'User' : 'Project'}{agent.enabled ? '' : ' · Disabled'}
          </option>)}
        </select></label>
        {current && !dirty && <Button label="New agent" size="sm" variant="secondary" isDisabled={busy}
          onClick={() => void choose()} />}
        {current && !conflict && !dirty && <Button label="Duplicate agent" size="sm" variant="secondary" isDisabled={busy}
          onClick={() => void choose(current, true)}>Duplicate</Button>}
        {!listing.error && <Button label="Refresh agent list" size="sm" variant="ghost" isDisabled={busy} onClick={listing.reload}>Reload</Button>}
      </HStack>
      {listing.value.problems.length > 0 && <details><summary>Unreadable agent definitions ({listing.value.problems.length})</summary>
        <ul>{listing.value.problems.map(problem => <li key={problem}>{problem}</li>)}</ul>
      </details>}
      {clash && <Text role="alert" type="supporting">Replaces the {clash.scope === 'project' ? 'project' : 'global'} agent “{clash.name}”.</Text>}
      {clash && current && clash.scope !== current.scope && <Text role="alert" type="supporting">
        Replacing this agent also removes the original {current.scope === 'project' ? 'project' : 'global'} definition.
      </Text>}
      <Feedback error={feedback.error ?? (conflict ? 'This definition changed on disk. Reload it before saving.' : undefined)} notice={feedback.notice} />
      {conflict && <Button label="Reload definition" size="sm" isDisabled={busy} onClick={() => void choose(selected, !!template)} />}
      <form className="preferences-fields" onSubmit={submit(() => {
        if (conflict || !choices.value) return;
        void save({kind: 'save', base, template, replace: clash ? reference(clash) : null,
          draft: {...draft, model: splitSelectors(modelText)}});
      })}>
        <fieldset disabled={busy} className="preferences-fields">
          <VStack gap={2} className="models-fields">
            <label>Name · required<input placeholder="e.g. reviewer" value={draft.name} required maxLength={64} onChange={event => update({name: event.currentTarget.value})} /></label>
            <label>Description · required<input placeholder="When to use this agent" value={draft.description} required onChange={event => update({description: event.currentTarget.value})} /></label>
            <ModelSelectors value={modelText} placeholder="OMP default, @role or provider/model" onChange={modelText => setEditor({...editor, modelText, dirty: true})} />
            <label>Thinking level<select value={draft.thinking} onChange={event => update({thinking: event.currentTarget.value})}>
              {defaultOptions(draft.thinking, choices.value?.thinking ?? [])}
            </select></label>
          </VStack>
          <label>Prompt<textarea placeholder="Instructions for this agent" rows={5} value={draft.body} onChange={event => update({body: event.currentTarget.value})} /></label>
          <Checks legend="Tools" choices={choices.value?.tools ?? []} values={draft.tools} onChange={values => update({tools: values})} />
          {choices.value?.toolNotice && <Text type="supporting">{choices.value.toolNotice}</Text>}
          <Checks legend="Allowed subagents" choices={agents.map(agent => agent.name).filter(name => name !== draft.name.trim())} values={draft.spawns} onChange={values => update({spawns: values})} />
        </fieldset>
        <HStack className="models-actions" gap={2} width="100%" wrap="wrap" vAlign="center" hAlign="end">
          {current && !conflict && !dirty && <>
            <Button label="Delete agent…" type="button" size="sm" variant="ghost" isDisabled={busy} onClick={() => void save({kind: 'delete', base: reference(current)})} />
            <Button label={current.enabled ? 'Disable agent' : 'Enable agent'} type="button" size="sm" variant="secondary" isDisabled={busy}
              onClick={() => void save({kind: 'enabled', base: reference(current), enabled: !current.enabled})} />
          </>}
          <HStack gap={2} vAlign="center" wrap="wrap">
            {dirty && <Button label="Discard agent edits" type="button" size="sm" variant="ghost" isDisabled={busy}
              onClick={() => void choose(current ?? undefined)}>Discard</Button>}
            <Button label={clash ? 'Replace agent…' : 'Save agent'} variant="primary" type="submit" isDisabled={busy || conflict || !choices.value} />
          </HStack>
        </HStack>
      </form>
      <Text type="supporting" color="secondary">Applies to new OMP sessions.</Text>
    </VStack>}
  </>;
}
