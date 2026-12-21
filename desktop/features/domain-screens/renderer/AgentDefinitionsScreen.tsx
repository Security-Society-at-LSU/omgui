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
import {Feedback, ModelSelectors, ResourceStatus, Screen} from './domainScreenControls';

const blank: AgentDraft = {name: '', description: '', model: [], thinking: '', tools: [], spawns: [], body: ''};
const reference = ({id, revision}: AgentRef): AgentRef => ({id, revision});
function selection(agent?: AgentRef, draft: AgentDraft = blank, copy = false) {
  return {base: copy ? null : agent ?? null, template: copy ? agent ?? null : null,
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

export function AgentDefinitionsScreen({session, sessionProject, embedded, inEditor, onDirtyChange}: {
  session: string | null; sessionProject?: string | null; embedded?: boolean; inEditor?: boolean; onDirtyChange?: (dirty: boolean) => void;
}) {
  const actions = useRef<HTMLElement>(null);
  const [project, setProject] = useState<PreferencesProject | null>(null);
  const [picking, setPicking] = useState(false);
  const [error, setError] = useState<string>();
  const [scope, setScope] = useState<'session' | 'user'>('session');
  const [draftTarget, setDraftTarget] = useState<{session: string | null; project?: string | null}>();
  const origin = draftTarget ?? {session, project: sessionProject};
  const followsChat = !project && scope === 'session';
  const listingSession = followsChat ? origin.session : null;
  const folder = project?.label ?? (listingSession ? origin.project : null);
  const changedChat = followsChat && origin.session !== session;
  const dirtyChanged = useCallback((dirty: boolean) => {
    setDraftTarget(previous => dirty ? previous ?? {session, project: sessionProject} : undefined);
    onDirtyChange?.(dirty);
  }, [session, sessionProject, onDirtyChange]);
  async function chooseProject() {
    setPicking(true);
    setError(undefined);
    try {
      const answer = await client().preferencesChooseProject();
      if (answer) setProject(answer);
    } catch (cause) { setError(String(cause)); }
    finally { setPicking(false); }
  }
  const content = <>
    <HStack ref={actions} gap={1} vAlign="center" wrap="wrap">
      {client().host === 'desktop' ? <Button label={project ? 'Change project folder…' : 'Choose project folder…'} icon={<Icon icon={FolderIcon} />} tooltip={folder ?? undefined}
        variant="ghost" size="sm" isDisabled={picking || !!draftTarget} onClick={() => void chooseProject()}>
        {folder || 'Choose project…'}
      </Button> : folder && <Text type="supporting">{folder}</Text>}
      {(project || session && scope === 'session') && <Button label="Show user agents only" size="sm" variant="ghost" isDisabled={picking || !!draftTarget}
        onClick={() => {setProject(null); setScope('user');}}>User only</Button>}
      {session && (project || scope === 'user') && <Button label="Use current session project" size="sm" variant="ghost" isDisabled={picking || !!draftTarget}
        onClick={() => {setProject(null); setScope('session');}}>Follow chat</Button>}
    </HStack>
    {draftTarget && <Text as="p" type="supporting" role="status">{changedChat
      ? 'This draft belongs to the previous selection.'
      : 'Save or discard edits to switch agents or folders.'}</Text>}
    {changedChat && <Button label="Discard draft and follow chat" size="sm" isDisabled={picking} onClick={() => dirtyChanged(false)} />}
    <Feedback error={error} />
    <Definitions key={project ? `folder:${project.token}` : listingSession ? `session:${listingSession}` : 'user'}
      actions={actions} session={listingSession} projectToken={project?.token ?? null} onDirtyChange={dirtyChanged} />
  </>;
  return inEditor ? content : <Screen title="Agent Definitions" embedded={embedded}>{content}</Screen>;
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
  const [dirty, setDirty] = useState(false);
  useLayoutEffect(() => onDirtyChange(dirty), [dirty, onDirtyChange]);
  const [modelText, setModelText] = useState('');
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{error?: string; notice?: string}>({});
  const agents = listing.value?.agents ?? [];
  const source = editor.base ?? editor.template;
  const selected = agents.find(agent => agent.id === source?.id);
  const current = editor.base && selected;
  const draft = editor.draft;
  const conflict = source !== null && selected?.revision !== source.revision;
  const clash = agents.find(agent => agent.id !== editor.base?.id && agent.name === draft.name.trim());
  const update = (changes: Partial<AgentDraft>) => setEditor({...editor, draft: {...draft, ...changes}});
  function show(next: typeof editor) {
    setEditor(next);
    setDirty(!!next.template);
    setModelText(next.draft.model.join(', '));
    setFeedback({});
  }
  async function choose(agent?: AgentRef, copy = false) {
    if (busy) return;
    if (!agent) return show(selection());
    const ref = reference(agent);
    setBusy(true);
    try {
      show(selection(ref, await client().agentDefinitionDraft(target, ref), copy));
    } catch (cause) { setFeedback({error: String(cause)}); }
    finally { setBusy(false); }
  }
  async function save(change: AgentChange) {
    if (busy) return;
    setBusy(true);
    setFeedback({});
    try {
      const saved = await client().agentDefinitionEdit(target, change);
      if (!saved) return;
      listing.setValue(saved.listing);
      const row = saved.listing.agents.find(agent => agent.id === saved.selected);
      show(row && saved.draft ? selection(reference(row), saved.draft) : selection());
      setFeedback({notice: change.kind === 'delete' ? 'Agent deleted.' : change.kind === 'enabled'
        ? change.enabled ? 'Agent enabled.' : 'Agent disabled.' : 'Agent definition saved.'});
    } catch (cause) { setFeedback({error: String(cause)}); }
    finally { setBusy(false); }
  }
  return <>
    <ResourceStatus error={listing.error ?? choices.error} loading={!listing.value || !choices.value} reload={() => {
      if (listing.error) listing.reload();
      if (choices.error) choices.reload();
    }} />
    {listing.value && <VStack gap={2}>
      <HStack className="preferences-fields models-agent-picker" gap={2} wrap="wrap" vAlign="end">
        <label>Agent definition<select aria-label="Agent definition" disabled={busy || dirty} value={editor.base?.id ?? ''}
          onChange={event => void choose(agents.find(agent => agent.id === event.currentTarget.value))}>
          <option value="">New global agent</option>
          {editor.base && !current && <option value={editor.base.id}>{draft.name} · Missing</option>}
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
      {conflict && <Button label="Reload definition" size="sm" isDisabled={busy} onClick={() => void choose(selected, !!editor.template)} />}
      <form className="preferences-fields" onChangeCapture={() => setDirty(true)} onSubmit={event => {
        event.preventDefault();
        if (conflict || !choices.value) return;
        void save({kind: 'save', base: editor.base, template: editor.template, replace: clash ? reference(clash) : null,
          draft: {...draft, model: splitSelectors(modelText)}});
      }}>
        <fieldset disabled={busy} className="preferences-fields">
          <VStack gap={2} className="models-fields">
            <label>Name · required<input placeholder="e.g. reviewer" value={draft.name} required maxLength={64} onChange={event => update({name: event.currentTarget.value})} /></label>
            <label>Description · required<input placeholder="When to use this agent" value={draft.description} required onChange={event => update({description: event.currentTarget.value})} /></label>
            <ModelSelectors value={modelText} placeholder="OMP default, @role or provider/model" onChange={setModelText} />
            <label>Thinking level<select value={draft.thinking} onChange={event => update({thinking: event.currentTarget.value})}>
              <option value="">Default</option>
              {draft.thinking && !choices.value?.thinking.includes(draft.thinking) && <option>{draft.thinking}</option>}
              {choices.value?.thinking.map(level => <option key={level}>{level}</option>)}
            </select></label>
          </VStack>
          <label>Prompt<textarea placeholder="Instructions for this agent" rows={5} value={draft.body} onChange={event => update({body: event.currentTarget.value})} /></label>
          <Checks legend="Tools" choices={choices.value?.tools ?? []} values={draft.tools} onChange={values => update({tools: values})} />
          {choices.value?.toolNotice && <Text type="supporting">{choices.value.toolNotice}</Text>}
          <Checks legend="Allowed subagents" choices={agents.map(agent => agent.name).filter(name => name !== draft.name.trim())} values={draft.spawns} onChange={values => update({spawns: values})} />
        </fieldset>
        <HStack className="models-actions" gap={2} width="100%" wrap="wrap" vAlign="center" hAlign="end">
          {current && !conflict && !dirty && editor.base && <>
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
