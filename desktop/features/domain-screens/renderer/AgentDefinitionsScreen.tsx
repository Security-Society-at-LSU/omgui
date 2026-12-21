import {useFormAction, type SaveFeedback} from '../../../ui/useFormAction';
import {client} from './client';
import {useDomainResource, type PollTarget} from '../../../ui/useDomainResource';
import {useCallback, useLayoutEffect, useRef, useState} from 'react';
import {Button, HStack, Icon, Text, VStack} from '@astryxdesign/core';
import type {AgentChange, AgentDraft, AgentRef} from '../shared/api';
import {splitSelectors, type PreferencesProject} from '../../preferences/shared/api';
import {FolderIcon} from 'lucide-react';
import {defaultSelect, action, ghostAction, Feedback, ModelSelectors, resourceStatus, submit, useEditor} from './domainScreenControls';

const blank: AgentDraft = {name: '', description: '', model: [], thinking: '', tools: [], spawns: [], body: ''};
const reference = ({id, revision}: AgentRef): AgentRef => ({id, revision});
function selection(agent?: AgentRef, draft: AgentDraft = blank, copy = false) {
  return {base: copy ? null : agent ?? null, template: copy ? agent ?? null : null,
    dirty: copy, draft: {...draft, model: draft.model.join(', '),
      name: copy ? `${draft.name.slice(0, 59)}-copy` : draft.name}};
}

function Checks({legend, choices, values, onChange}: {legend: string; choices: string[]; values: string[]; onChange: (values: string[]) => void}) {
  const options = [...new Set([...choices, ...values])];
  if (!options.length) return null;
  return <details className="models-section">
    <summary>{legend} · {values.length || (legend === 'Tools' ? 'OMP defaults' : 'None')}</summary>
    <VStack className="models-checks" gap={1}>{options.map(name => <label key={name}>
      <input type="checkbox" checked={values.includes(name)} onChange={event => onChange(event.currentTarget.checked
        ? [...values, name] : values.filter(value => value !== name))} /><Text type="inherit">{name}</Text>
    </label>)}</VStack>
  </details>;
}

export function AgentDefinitionsScreen({session, sessionProject}: {session: string | null; sessionProject?: string | null}) {
  const actions = useRef<HTMLElement>(null);
  const [scope, setScope] = useState<'session' | 'user' | PreferencesProject>('session');
  const project = typeof scope === 'object' ? scope : null;
  const picker = useFormAction();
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
      {(project || session && scope === 'session') && ghostAction('Show user agents only', () => setScope('user'), disabled, 'User only')}
      {session && scope !== 'session' && ghostAction('Use current session project', () => setScope('session'), disabled, 'Follow chat')}
    </HStack>
    <Feedback {...picker.feedback} />
    <Definitions key={project ? `folder:${project.token}` : listingSession ? `session:${listingSession}` : 'user'}
      actions={actions} session={listingSession} projectToken={project?.token ?? null} onDirtyChange={dirtyChanged}
      changedChat={changedChat} pickerBusy={picker.busy} />
  </>;
}

export function AgentDraftStatus({changedChat, pickerBusy, editor, onDiscard}: {
  changedChat: boolean; pickerBusy: boolean; editor: {busy: boolean; feedback: SaveFeedback}; onDiscard: () => void;
}) {
  return <>
    <Text as="p" type="supporting" role="status">{changedChat
      ? 'This draft belongs to the previous selection.'
      : 'Save or discard edits to switch agents or folders.'}</Text>
    {changedChat && action('Discard draft and follow chat', onDiscard, pickerBusy || editor.busy)}
    <Feedback {...editor.feedback} />
  </>;
}

function Definitions({actions, session, projectToken, onDirtyChange, changedChat, pickerBusy}: {
  changedChat: boolean; pickerBusy: boolean;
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
  const {base, template, draft, dirty, select, update, field, reset} = useEditor(selection());
  useLayoutEffect(() => onDirtyChange(dirty), [dirty, onDirtyChange]);
  const editor = useFormAction();
  const {busy, feedback, clear, run} = editor;
  const agents = listing.value?.agents ?? [];
  const source = base ?? template;
  const selected = agents.find(agent => agent.id === source?.id);
  const current = base && selected;
  const conflict = source !== null && selected?.revision !== source.revision;
  const clash = agents.find(agent => agent.id !== base?.id && agent.name === draft.name.trim());
  function choose(agent?: AgentRef, copy = false) {
    if (busy) return;
    if (!agent) {
      clear();
      return reset();
    }
    const ref = reference(agent);
    return run(async () => select(selection(ref, await client().agentDefinitionDraft(target, ref), copy)));
  }
  const save = (change: AgentChange) => run(async () => {
    const saved = await client().agentDefinitionEdit(target, change);
    if (!saved) return;
    listing.setValue(saved.listing);
    const row = saved.listing.agents.find(agent => agent.id === saved.selected);
    select(row && saved.draft ? selection(reference(row), saved.draft) : selection());
    return change.kind === 'delete' ? 'Agent deleted.' : change.kind === 'enabled'
      ? change.enabled ? 'Agent enabled.' : 'Agent disabled.' : 'Agent definition saved.';
  });
  return <>
    {dirty && <AgentDraftStatus changedChat={changedChat} pickerBusy={pickerBusy} editor={editor} onDiscard={() => onDirtyChange(false)} />}
    {resourceStatus(listing, choices)}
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
        {current && !dirty && action('New agent', () => void choose(), busy)}
        {current && !conflict && !dirty && action('Duplicate agent', () => void choose(current, true), busy, 'Duplicate')}
        {!listing.error && ghostAction('Refresh agent list', listing.reload, busy, 'Reload')}
      </HStack>
      {listing.value.problems.length > 0 && <details><summary>Unreadable agent definitions ({listing.value.problems.length})</summary>
        <ul>{listing.value.problems.map(problem => <li key={problem}>{problem}</li>)}</ul>
      </details>}
      {clash && <Text role="alert" type="supporting">Replaces the {clash.scope === 'project' ? 'project' : 'global'} agent “{clash.name}”.</Text>}
      {clash && current && clash.scope !== current.scope && <Text role="alert" type="supporting">
        Replacing this agent also removes the original {current.scope === 'project' ? 'project' : 'global'} definition.
      </Text>}
      {!dirty && <Feedback {...feedback} />}
      {conflict && !feedback.error && <Feedback error="This definition changed on disk. Reload it before saving." />}
      {conflict && action('Reload definition', () => void choose(selected, !!template), busy)}
      <form className="preferences-fields" onSubmit={submit(() => {
        if (conflict || !choices.value) return;
        void save({kind: 'save', base, template, replace: clash ? reference(clash) : null,
          draft: {...draft, model: splitSelectors(draft.model)}});
      })}>
        <fieldset disabled={busy} className="preferences-fields">
          <VStack gap={2} className="models-fields">
            <label>Name · required<input placeholder="e.g. reviewer" required maxLength={64} {...field('name')} /></label>
            <label>Description · required<input placeholder="When to use this agent" required {...field('description')} /></label>
            <ModelSelectors placeholder="OMP default, @role or provider/model" {...field('model')} />
            {defaultSelect('Thinking level', field('thinking'), choices.value?.thinking ?? [])}
          </VStack>
          <label>Prompt<textarea placeholder="Instructions for this agent" rows={5} {...field('body')} /></label>
          <Checks legend="Tools" choices={choices.value?.tools ?? []} values={draft.tools} onChange={tools => update({tools})} />
          {choices.value?.toolNotice && <Text type="supporting">{choices.value.toolNotice}</Text>}
          <Checks legend="Allowed subagents" choices={agents.map(agent => agent.name).filter(name => name !== draft.name.trim())} values={draft.spawns} onChange={spawns => update({spawns})} />
        </fieldset>
        <HStack className="models-actions" gap={2} width="100%" wrap="wrap" vAlign="center" hAlign="end">
          {current && !conflict && !dirty && <>
            {ghostAction('Delete agent…', () => void save({kind: 'delete', base: reference(current)}), busy)}
            {action(current.enabled ? 'Disable agent' : 'Enable agent', () => void save({kind: 'enabled', base: reference(current), enabled: !current.enabled}), busy)}
          </>}
          <HStack gap={2} vAlign="center" wrap="wrap">
            {dirty && ghostAction('Discard agent edits', () => void choose(current ?? undefined), busy, 'Discard')}
            <Button label={clash ? 'Replace agent…' : 'Save agent'} variant="primary" type="submit" isDisabled={busy || conflict || !choices.value} />
          </HStack>
        </HStack>
      </form>
      <Text type="supporting">Applies to new OMP sessions.</Text>
    </VStack>}
  </>;
}
