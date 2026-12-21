import {useFormAction, useFormSubmission, type SaveFeedback} from '../../../ui/useFormAction';
import {client} from './client';
import {useDomainResource} from '../../../ui/useDomainResource';
import {useMemo, useRef, useState} from 'react';
import {Button, Heading, Text, VStack} from '@astryxdesign/core';
import type {ManagedRules, Workflow, WorkflowChange} from '../shared/api';
import {splitSelectors} from '../../preferences/shared/api';
import {action, ghostAction, Feedback, ModelSelectors, resourceStatus, submit, textFields, useEditor} from './domainScreenControls';
import {useSlots} from './slots';

const loadWorkflows = (_isCurrent: () => boolean, revision: string | null) => client().workflowDefinitions(revision);
const emptyRules: ManagedRules = {kind: 'managed', name: '', description: '', allowed: [], disallowed: [], notes: '', routing: [], steps: [], blocks: []};
type WorkflowDraft = Omit<Workflow, 'models'> & {models: string};
const emptyWorkflow: WorkflowDraft = {role: '', models: '', rules: emptyRules};

function routingReader(session: string | null, pending: Set<string | null>) {
  let recheck = 0;
  async function read(revision: string | null) {
    const listing = await client().workflowAgents(session, performance.now() < recheck ? revision : null);
    if (!listing) return null;
    recheck = performance.now() + 30_000;
    const enabled = new Map<string, boolean>();
    for (const agent of listing.agents) enabled.set(agent.name, !!enabled.get(agent.name) || agent.enabled);
    return {revision: listing.stamp, enabled};
  }
  return (_isCurrent: () => boolean, revision: string | null) => {
    if (pending.has(session)) return;
    pending.add(session);
    return read(revision).finally(() => pending.delete(session));
  };
}

type Access = 'allow' | 'disallow' | '';
function ManagedFields({rules, loadAgents, update}: {
  rules: ManagedRules;
  loadAgents: ReturnType<typeof routingReader>;
  update: (value: ManagedRules) => void;
}) {
  const field = textFields(rules, update);
  const routing = useRef<HTMLFieldSetElement>(null);
  const agents = useDomainResource(loadAgents, routing);
  const rows = useMemo(() => {
    const access = new Map<string, Access>();
    if (agents.value) for (const name of agents.value.enabled.keys()) access.set(name, '');
    for (const name of rules.allowed) access.set(name, 'allow');
    for (const name of rules.disallowed) if (access.get(name) !== 'allow') access.set(name, 'disallow');
    const notes = new Map<string, string>();
    for (const {agent, note} of rules.routing) if (!notes.has(agent)) notes.set(agent, note);
    return Array.from(access, ([agent, value]) => ({agent, access: value, note: notes.get(agent) ?? ''}));
  }, [agents.value, rules.allowed, rules.disallowed, rules.routing]);
  function setAccess(agent: string, access: string) {
    if (access !== 'allow' && access !== 'disallow' && access !== '') return;
    const allowed = rules.allowed.filter(name => name !== agent);
    const disallowed = rules.disallowed.filter(name => name !== agent);
    if (access === 'allow') allowed.push(agent);
    if (access === 'disallow') disallowed.push(agent);
    update({...rules, allowed, disallowed, routing: access === 'allow' ? rules.routing : rules.routing.filter(note => note.agent !== agent)});
  }
  function moveStep(index: number, to: number) {
    const steps = [...rules.steps];
    [steps[index], steps[to]] = [steps[to], steps[index]];
    update({...rules, steps});
  }
  return <>
    {resourceStatus(agents)}
    <label>Name<input required {...field('name')} /></label>
    <label>Description<input {...field('description')} /></label>
    <fieldset ref={routing}>
      <legend>Agent routing</legend>
      {!rows.length && <Text type="supporting">No agent definitions to route to.</Text>}
      <VStack gap={2}>{rows.map(({agent, access, note}) =>
        <VStack gap={1} key={agent}>
          <label>{agent}{!agents.value?.enabled.get(agent) && ' (disabled or unavailable)'}
            <select value={access} onChange={event => setAccess(agent, event.currentTarget.value)}>
              <option value="">Not set</option><option value="allow">Allow</option><option value="disallow">Disallow</option>
            </select></label>
          {access === 'allow' && <label>Routing note for {agent}<input value={note} placeholder="When to use this agent" onChange={event => {
            const value = event.currentTarget.value;
            const routing = rules.routing.filter(row => row.agent !== agent);
            if (value.trim()) routing.push({agent, note: value});
            update({...rules, routing});
          }} /></label>}
        </VStack>
      )}</VStack>
    </fieldset>
    <fieldset>
      <legend>Steps</legend>
      <VStack gap={2}>{rules.steps.map((step, index) => <VStack key={index} gap={1}>
        <label>Step {index + 1}<input value={step} onChange={event => update({...rules, steps: rules.steps.map((value, at) => at === index ? event.currentTarget.value : value)})} /></label>
        <VStack className="preferences-actions" gap={2}>
          {ghostAction(`Move step ${index + 1} up`, () => moveStep(index, index - 1), index === 0)}
          {ghostAction(`Move step ${index + 1} down`, () => moveStep(index, index + 1), index + 1 === rules.steps.length)}
          {ghostAction(`Remove step ${index + 1}`, () => update({...rules, steps: rules.steps.filter((_, at) => at !== index)}))}
        </VStack>
      </VStack>)}</VStack>
      {action('Add step', () => update({...rules, steps: [...rules.steps, '']}))}
    </fieldset>
    <fieldset>
      <legend>Rule blocks</legend>
      <VStack gap={2}>{rules.blocks.map((block, index) => {
        const blockField = textFields(block, next => update({...rules,
          blocks: rules.blocks.map((row, at) => at === index ? next : row)}));
        return <VStack key={index} gap={1}>
          <label>Block {index + 1} heading<input {...blockField('heading')} /></label>
          <label>Block {index + 1} Markdown<textarea {...blockField('text')} /></label>
          {ghostAction(`Remove block ${index + 1}`, () => update({...rules, blocks: rules.blocks.filter((_, at) => index !== at)}))}
        </VStack>;
      })}</VStack>
      {action('Add block', () => update({...rules, blocks: [...rules.blocks, {heading: '', text: ''}]}))}
    </fieldset>
    <label>Notes<textarea {...field('notes')} /></label>
  </>;
}

function copyWorkflow({rules, models, role}: Workflow): Workflow {
  const source = rules.kind === 'managed' ? rules : {...emptyRules, name: role, notes: 'text' in rules ? rules.text : ''};
  return {role: '', models, rules: {...source, name: `${source.name} copy`}};
}

type RoleTarget = {session: string | null; harness: string | null; project: string | null};
type RoleResult = {target: RoleTarget; feedback: SaveFeedback};

export function RoleFeedback({target, result}: {target: RoleTarget; result?: RoleResult}) {
  return result?.target === target ? <Feedback {...result.feedback} /> : null;
}

export function WorkflowsScreen({session, harness, project = null}: {
  session: string | null; harness: string | null; project?: string | null;
}) {
  const screen = useRef<HTMLElement>(null);
  const definitions = useDomainResource(loadWorkflows, screen);
  const [pendingAgents] = useState(() => new Set<string | null>());
  const loadAgents = useMemo(() => routingReader(session, pendingAgents), [session, pendingAgents]);
  const {applyModelChoice} = useSlots();
  const target = useMemo(() => ({session, harness, project}), [session, harness, project]);
  const [result, setResult] = useState<RoleResult>();
  const apply = useFormSubmission(feedback => setResult({target, feedback}));
  const applyRole = (value: string) => apply.run(async () => {
    if (harness !== 'omp') return;
    const warning = await applyModelChoice({session, harness, project}, {kind: 'role', value});
    return warning ?? (session ? `Selected ${value} for the current session.` : `Selected ${value} for the next omp session.`);
  });
  const {busy, feedback, clear, run} = useFormAction();
  const data = definitions.value;
  const {draft, revision, previousRole, select, update, field} = useEditor({
    draft: emptyWorkflow, revision: data?.revision, previousRole: null as string | null,
  });
  const conflict = data?.revision !== revision;
  const {rules} = draft;
  function choose(workflow?: Workflow, copy = false, baseline = data?.revision) {
    const next = workflow && copy ? copyWorkflow(workflow) : workflow;
    const draft = next ? {...next, models: next.models.join(', ')} : emptyWorkflow;
    clear();
    select(baseline ? {revision: baseline, previousRole: copy ? null : workflow?.role ?? null, draft} : undefined);
  }
  function save(change: WorkflowChange) {
    if (!data || !revision || conflict) return;
    return run(async () => {
      const saved = await client().workflowEdit(revision, change);
      if (!saved) return;
      definitions.setValue(saved);
      let selected;
      if (change.kind === 'save') {
        const name = change.workflow.role.trim();
        selected = saved.workflows.find(row => row.role === name || !name && !data.workflows.some(old => old.role === row.role));
      }
      choose(selected, false, saved.revision);
      return change.kind === 'delete' ? 'Workflow deleted.' : 'Workflow saved.';
    });
  }
  return <VStack role="region" aria-label="Workflows" ref={screen} gap={3}>
    <Text type="supporting">Global OMP roles and RULES.md. {harness === 'omp'
      ? session ? 'Use role changes the current OMP chat.' : 'Use role sets the role for your next OMP chat.'
      : 'Select an OMP chat to use a role.'}</Text>
    {resourceStatus(definitions)}
    {data && <>
      <VStack className="preferences-actions" gap={2}>
        {action('New workflow', () => choose(), busy)}
        {ghostAction('Refresh workflows', definitions.reload, busy)}
      </VStack>
      <ul className="preferences-list" aria-label="Workflows">{data.workflows.map(workflow => <li key={workflow.role}>
        <VStack gap={0}><Text as="p">{workflow.role}{workflow.rules.kind === 'managed' && ` · ${workflow.rules.name}`}</Text>
          <Text type="supporting">{workflow.models.join(', ') || 'No model selectors'}</Text></VStack>
        <VStack className="preferences-actions" gap={2}>
          <Button label={`Edit ${workflow.role}`} size="sm" aria-pressed={previousRole === workflow.role} isDisabled={busy} onClick={() => choose(workflow)} />
          {workflow.rules.kind !== 'none' && ghostAction(`Copy ${workflow.role}`, () => choose(workflow, true), busy)}
          {harness === 'omp' && ghostAction(`Use role ${workflow.role}`, () => void applyRole(workflow.role), apply.busy)}
        </VStack>
      </li>)}</ul>
      <RoleFeedback target={target} result={result} />
      <Heading level={3}>{previousRole ? `Edit ${previousRole}` : 'New workflow'}</Heading>
      <Feedback error={feedback.error ?? (conflict ? 'Workflow files changed on disk. Reload the saved workflow before saving.' : undefined)} notice={feedback.notice} />
      {conflict && action('Reload saved workflow', () => choose(data.workflows.find(row => row.role === previousRole)))}
      <form className="preferences-fields" onSubmit={submit(() =>
        save({kind: 'save', previousRole, workflow: {...draft, models: splitSelectors(draft.models)}}))}>
        <fieldset disabled={busy} className="preferences-fields">
          <label>Role<input {...field('role')} maxLength={128} readOnly={rules.kind === 'external'}
            placeholder={previousRole ? '' : 'Generated from the workflow name if blank'} /></label>
          {rules.kind === 'external' && <Text type="supporting">This workflow was edited outside Oh My GUI and cannot be renamed here.</Text>}
          <ModelSelectors placeholder="provider/model, @default" {...field('models')} />
          {rules.kind === 'managed' ?
            <ManagedFields rules={rules} loadAgents={loadAgents} update={rules => update({rules})} />
            : rules.kind === 'none' ? <Text type="supporting">No RULES.md section for this role.</Text>
            : <label>Rules Markdown<textarea rows={8} value={rules.text}
              onChange={event => update({rules: {...rules, text: event.currentTarget.value}})} /></label>}
        </fieldset>
        <VStack className="preferences-actions" gap={2}>
          <Button label="Save workflow" type="submit" isDisabled={busy || conflict || previousRole === 'default'} />
          {previousRole && previousRole !== 'default' && action('Delete workflow…', () => void save({kind: 'delete', role: previousRole}), busy || conflict)}
        </VStack>
      </form>
    </>}
  </VStack>;
}
