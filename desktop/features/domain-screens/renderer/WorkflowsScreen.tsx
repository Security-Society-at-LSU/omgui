import {useFormAction, useFormSubmission, type SaveFeedback} from '../../../ui/useFormAction';
import {client} from './client';
import {useDomainResource} from '../../../ui/useDomainResource';
import {useMemo, useRef, useState, type ReactNode} from 'react';
import {Button, Heading, Text, VStack} from '@astryxdesign/core';
import type {ManagedRules, Workflow, WorkflowChange} from '../shared/api';
import {splitSelectors} from '../../preferences/shared/api';
import {action, ghostAction, Feedback, ModelSelectors, resourceStatus, textFields, useEditor} from './domainScreenControls';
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

function rows<T>(legend: string, name: string, items: T[], empty: T, update: (items: T[]) => void,
  render: (item: T, number: number, edit: (value: T) => void) => ReactNode, movable = false) {
  function move(from: number, to: number) {
    const next = [...items];
    [next[from], next[to]] = [next[to], next[from]];
    update(next);
  }
  return <fieldset>
    <legend>{legend}</legend>
    <VStack gap={2}>{items.map((item, index) => <VStack key={index} gap={1}>
      {render(item, index + 1, value => update(items.map((old, at) => at === index ? value : old)))}
      <VStack className="preferences-actions" gap={2}>
        {movable && ghostAction(`Move ${name} ${index + 1} up`, () => move(index, index - 1), index === 0)}
        {movable && ghostAction(`Move ${name} ${index + 1} down`, () => move(index, index + 1), index + 1 === items.length)}
        {ghostAction(`Remove ${name} ${index + 1}`, () => update(items.filter((_, at) => at !== index)))}
      </VStack>
    </VStack>)}</VStack>
    {action(`Add ${name}`, () => update([...items, empty]))}
  </fieldset>;
}

function ManagedFields({rules, loadAgents, update}: {
  rules: ManagedRules;
  loadAgents: ReturnType<typeof routingReader>;
  update: (value: ManagedRules) => void;
}) {
  const field = textFields(rules, update);
  const routing = useRef<HTMLFieldSetElement>(null);
  const agents = useDomainResource(loadAgents, routing);
  const accessByName = new Map<string, string>();
  if (agents.value) for (const name of agents.value.enabled.keys()) accessByName.set(name, '');
  for (const name of rules.allowed) accessByName.set(name, 'allow');
  for (const name of rules.disallowed) if (!accessByName.get(name)) accessByName.set(name, 'disallow');
  const notes = new Map<string, string>();
  for (const {agent, note} of rules.routing) if (!notes.has(agent)) notes.set(agent, note);
  const without = (agent: string) => rules.routing.filter(row => row.agent !== agent);
  function setAccess(agent: string, access: string) {
    if (access !== 'allow' && access !== 'disallow' && access !== '') return;
    const list = (values: string[], include: boolean) => values.filter(name => name !== agent).concat(include ? [agent] : []);
    update({...rules, allowed: list(rules.allowed, access === 'allow'), disallowed: list(rules.disallowed, access === 'disallow'),
      routing: access === 'allow' ? rules.routing : without(agent)});
  }
  return <>
    {resourceStatus(agents)}
    <label>Name<input required {...field('name')} /></label>
    <label>Description<input {...field('description')} /></label>
    <fieldset ref={routing}>
      <legend>Agent routing</legend>
      {!accessByName.size && <Text type="supporting">No agent definitions to route to.</Text>}
      <VStack gap={2}>{Array.from(accessByName, ([agent, access]) =>
        <VStack gap={1} key={agent}>
          <label>{agent}{!agents.value?.enabled.get(agent) && ' (disabled or unavailable)'}
            <select value={access} onChange={event => setAccess(agent, event.currentTarget.value)}>
              <option value="">Not set</option><option value="allow">Allow</option><option value="disallow">Disallow</option>
            </select></label>
          {access === 'allow' && <label>Routing note for {agent}<input value={notes.get(agent) ?? ''} placeholder="When to use this agent" onChange={event => {
            const value = event.currentTarget.value;
            const routing = without(agent);
            if (value.trim()) routing.push({agent, note: value});
            update({...rules, routing});
          }} /></label>}
        </VStack>
      )}</VStack>
    </fieldset>
    {rows('Steps', 'step', rules.steps, '', steps => update({...rules, steps}), (step, number, edit) =>
      <label>Step {number}<input value={step} onChange={event => edit(event.currentTarget.value)} /></label>, true)}
    {rows('Rule blocks', 'block', rules.blocks, {heading: '', text: ''}, blocks => update({...rules, blocks}), (block, number, edit) => {
      const blockField = textFields(block, edit);
      return <>
        <label>Block {number} heading<input {...blockField('heading')} /></label>
        <label>Block {number} Markdown<textarea {...blockField('text')} /></label>
      </>;
    })}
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
  const {draft, revision, previousRole, select, update, field, stale: conflict, submit} = useEditor({
    draft: emptyWorkflow, revision: data?.revision, previousRole: null as string | null,
  }, {busy});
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
