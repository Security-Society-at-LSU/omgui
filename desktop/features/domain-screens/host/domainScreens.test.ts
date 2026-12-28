import assert from 'node:assert/strict';
import {mock, test} from 'node:test';
import type {BrowserWindow} from 'electron';
import type {AgentDraft, Workflow} from '../shared/api';
import {createOmguiBridge} from '../../../app/composition/bridge';
import {registerDomainScreens, type DomainScreensNative} from './domainScreens';
import {browserActions, type DesktopHandle} from '../../../app/host/api';
import {domainScreensRequests as requests} from '../shared/wiring';

const revision = 'a'.repeat(64);
const agent = {id: 'b'.repeat(64), revision};
const draft: AgentDraft = {name: 'scout', description: 'Checks sources', model: ['@smol', 'test/model'], thinking: 'low', tools: ['read'], spawns: [], body: 'Check sources.'};

function fixture(native: Partial<DomainScreensNative>, approve = false) {
  const window = {isDestroyed: () => false, webContents: {mainFrame: {}, isDestroyed: () => false}} as unknown as BrowserWindow;
  const methods = new Map<string, (...args: unknown[]) => Promise<unknown>>();
  const handle: DesktopHandle = (request, run) => {
    methods.set(request.channel, async (...args) => run(window, ...request.parse(args)));
  };
  registerDomainScreens(handle, native as DomainScreensNative, '/workspace', (_, token) => {
    if (token !== '12345678-1234-1234-1234-123456789abc') throw new Error('Choose the project folder again');
    return '/authorized-project';
  }, async () => ({response: approve ? 1 : 0, checkboxChecked: false}));
  return createOmguiBridge({invoke: async (channel, ...args) => {
    const method = methods.get(channel);
    assert.ok(method, `unregistered channel ${channel}`);
    return method(...args);
  }, sendSync: () => assert.fail('Unexpected synchronous IPC')}, () => true);
}

test('structured agent edits use a folder grant rather than a path, and reject a forged capability', async () => {
  const api = fixture({agentDefinitionEdit: async (workspace, folder, input) => {
    assert.equal(workspace, '/workspace');
    assert.equal(folder, '/authorized-project');
    const change = JSON.parse(input);
    assert.deepEqual(change.draft.model, ['@smol', 'test/model']);
    assert.equal(change.draft.body, 'Check sources.');
    return JSON.stringify({listing: {agents: [{...agent, name: draft.name, scope: 'project', enabled: true}], problems: []}, selected: agent.id, draft});
  }});
  const edit = {kind: 'save', base: agent, template: null, replace: null, draft} as const;
  await assert.rejects(api.agentDefinitionEdit({session: null, projectToken: '/arbitrary/path'}, edit), /Invalid/);
  await assert.rejects(api.agentDefinitionEdit({session: null, projectToken: '12345678-1234-1234-1234-123456789abd'}, edit), /Choose the project folder/);
  const saved = await api.agentDefinitionEdit({session: null, projectToken: '12345678-1234-1234-1234-123456789abc'}, edit);
  assert.equal(saved?.listing.agents[0]?.scope, 'project');
  assert.deepEqual(saved?.draft, draft);
});

test('routing follows the protected session folder, not an editor grant or its disabled namesake', async () => {
  const api = fixture({
    sessionProjectRoot: async (_, session, protect) => {
      assert.equal(protect, true);
      if (session === 'unknown') throw Error('No registered folder');
      return '/session-project';
    },
    agentDefinitions: async (_, folder) => {
      assert.equal(folder, '/authorized-project');
      return JSON.stringify({agents: [{...agent, name: draft.name, scope: 'project', enabled: false}], problems: []});
    },
    agentDefinitionDraft: async (_, folder, ref) => {
      assert.equal(folder, '/authorized-project');
      assert.deepEqual(JSON.parse(ref), agent);
      return JSON.stringify(draft);
    },
    workflowAgents: async (_, folder) => JSON.stringify({agents: folder ? [{name: 'scout', enabled: true}] : [], stamp: revision}),
  });
  const target = {session: null, projectToken: '12345678-1234-1234-1234-123456789abc'};
  const editor = await api.agentDefinitions(target);
  assert.deepEqual(await api.agentDefinitionDraft(target, agent), draft);
  await assert.rejects(api.agentDefinitionDraft(target, {...agent, id: '/arbitrary/path'}), /Invalid/);
  await assert.rejects(api.agentDefinitionDraft({...target, projectToken: '12345678-1234-1234-1234-123456789abd'}, agent), /Choose the project folder/);
  assert.equal(editor.agents[0].enabled, false);
  assert.deepEqual((await api.workflowAgents('active', null))?.agents, [{name: 'scout', enabled: true}]);
  assert.deepEqual((await api.workflowAgents('unknown', revision))?.agents, []);
  await assert.rejects(api.workflowAgents('/arbitrary/path', null), /Invalid session/);
  await assert.rejects(api.workflowAgents('active', 'forged'), /Invalid/);
});

test('canceling a destructive action leaves the stored definition or workflow alone', async () => {
  const api = fixture({agentDefinitionEdit: async () => assert.fail('Agent mutation on cancel'),
    workflowEdit: async () => assert.fail('Workflow mutation on cancel'), modelsEdit: async () => assert.fail('Provider mutation on cancel')});
  assert.equal(await api.agentDefinitionEdit({session: null, projectToken: null}, {kind: 'delete', base: agent}), null);
  assert.equal(await api.workflowEdit(revision, {kind: 'delete', role: 'RESEARCH'}), null);
  assert.equal(await api.modelsEdit(revision, {kind: 'removeCustomProvider', id: 'local'}), null);
});

test('managed routing is sent along with the saved-file revision and malformed rules cannot overwrite it', async () => {
  const workflow: Workflow = {role: 'RESEARCH', models: ['test/model:high'], rules: {kind: 'managed', name: 'Research', description: 'Investigate',
    allowed: ['scout'], disallowed: ['writer'], notes: 'Cite sources.', routing: [{agent: 'scout', note: 'Gather evidence.'}],
    steps: ['Gather evidence.', 'Summarize.'], blocks: [{heading: 'Scope', text: 'Read only.'}]}};
  const api = fixture({workflowEdit: async (_, before, input) => {
    if (before !== revision) throw new Error('Changed on disk');
    return JSON.stringify({revision: 'c'.repeat(64), workflows: [JSON.parse(input).workflow]});
  }});
  const edit = {kind: 'save', previousRole: null, workflow} as const;
  await assert.rejects(api.workflowDefinitions('forged'), /Invalid/);
  await assert.rejects(api.workflowEdit('d'.repeat(64), edit), /Changed on disk/);
  const malformed = {...workflow, rules: {...workflow.rules, allowed: 'scout'}} as unknown as Workflow;
  await assert.rejects(api.workflowEdit(revision, {...edit, workflow: malformed}), /Invalid/);
  assert.deepEqual((await api.workflowEdit(revision, edit))?.workflows[0]?.rules, workflow.rules);
});

test('desktop-only configuration edits are rejected before confirmation or native access', async () => {
  const unexpected = () => assert.fail('Unexpected workspace effect');
  const actions = browserActions(() => ({} as BrowserWindow), unexpected, unexpected);
  const edit = mock.fn(async () => 'null');
  const confirm = mock.fn(async () => { throw new Error('Unexpected prompt'); });
  registerDomainScreens(actions.share, {modelsEdit: edit} as never, '/data', () => null, confirm);
  const revision = 'a'.repeat(64);
  const target = {session: null, projectToken: null};
  const base = {id: revision, revision};
  const draft = {name: 'demo', description: '', model: [], thinking: '', tools: [], spawns: [], body: ''};
  await assert.rejects(actions.invoke({}, requests.modelsEdit.channel, [revision, {kind: 'removeCustomProvider', id: 'gw'}]), /desktop computer/);
  await assert.rejects(actions.invoke({}, requests.agentDefinitionEdit.channel, [target, {kind: 'delete', base}]), /desktop computer/);
  await assert.rejects(actions.invoke({}, requests.agentDefinitionEdit.channel,
    [target, {kind: 'save', base: null, template: null, replace: base, draft}]), /desktop computer/);
  await assert.rejects(actions.invoke({}, requests.workflowEdit.channel, [revision, {kind: 'delete', role: 'review'}]), /desktop computer/);
  await assert.rejects(actions.invoke({}, requests.modelsRefresh.channel, []), /requires the desktop app/);
  assert.equal(confirm.mock.callCount(), 0);
  assert.equal(edit.mock.callCount(), 0);
  await actions.invoke({}, requests.modelsEdit.channel, [revision, {kind: 'provider', id: 'gw', enabled: false}]);
  assert.equal(edit.mock.callCount(), 1);
});
