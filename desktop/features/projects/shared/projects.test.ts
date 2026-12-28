import assert from 'node:assert/strict';
import {test} from 'node:test';
import {parseProjectOverview, parseProjectSummaries} from './projects';
import {projectsRequests} from './api';

test('project request parsers validate names, settings edits, new projects and context toggles', () => {
  assert.deepEqual(projectsRequests.listProjects.parse([]), []);
  assert.throws(() => projectsRequests.listProjects.parse(['extra']), /expects 0 arguments/);

  assert.deepEqual(projectsRequests.projectOverview.parse(['Orchard']), ['Orchard']);
  assert.throws(() => projectsRequests.projectOverview.parse(['']), /Invalid project name/);
  assert.deepEqual(projectsRequests.projectWorkspace.parse(['Orchard']), ['Orchard']);
  assert.throws(() => projectsRequests.projectWorkspace.parse(['Orchard', '/tmp/other']), /expects 1 arguments/);

  assert.deepEqual(projectsRequests.chooseProjectFolder.parse([]), []);
  assert.deepEqual(projectsRequests.setProjectFolder.parse(['Orchard']), ['Orchard']);
  assert.throws(() => projectsRequests.setProjectFolder.parse(['Orchard', '/tmp/other']), /expects 1 arguments/);

  const token = '0123456789abcdef0123456789abcdef';
  const project = {name: 'Orchard', token, instructions: 'Keep tests deterministic.'};
  assert.deepEqual(projectsRequests.createProject.parse([{...project, name: '  Orchard  '}]), [project]);
  for (const input of [
    {name: project.name, folder: '/work/orchard', instructions: 'ok'},
    {...project, instructions: 'ok', extra: true},
  ]) {
    assert.throws(() => projectsRequests.createProject.parse([input]), /Invalid new project input/);
  }
  assert.throws(() => projectsRequests.createProject.parse([{...project, name: 'Orchard\n', instructions: ''}]),
    /Invalid project name/);
  assert.throws(() => projectsRequests.createProject.parse([{...project, token: 'bad-token', instructions: ''}]),
    /Invalid project folder selection/);

  const revision = 'a'.repeat(64);
  const settings = {instructions: '', pinned: [], digestModel: null};
  assert.throws(() => projectsRequests.saveProjectSettings.parse(['Orchard', settings]), /Invalid project settings/);
  assert.throws(() => projectsRequests.saveProjectSettings.parse(['Orchard', {...settings, revision: 'bad'}]), /revision/);
  const edit = {revision, instructions: 'Rule 1', pinned: [], digestModel: null};
  assert.deepEqual(projectsRequests.saveProjectSettings.parse(['Orchard', {
    ...edit,
    pinned: [{path: ' README.md ', note: ' Start here '}, {path: 'Cargo.toml'}],
    digestModel: '  @smol  ',
  }]), ['Orchard', {
    ...edit,
    pinned: [{path: 'README.md', note: 'Start here'}, {path: 'Cargo.toml'}],
    digestModel: '@smol',
  }]);
  assert.throws(() => projectsRequests.saveProjectSettings.parse(['Orchard', {...edit, pinned: [{path: '   '}]}]),
    /Invalid pinned file path/);
  assert.throws(() => projectsRequests.saveProjectSettings.parse(['Orchard', {...edit, digestModel: '@smol\n'}]),
    /Invalid digest model/);

  assert.deepEqual(projectsRequests.setProjectSessionIncluded.parse(['s-1', false]), ['s-1', false]);
  assert.throws(() => projectsRequests.setProjectSessionIncluded.parse(['../s-1', true]), /Invalid session ID/);
  assert.throws(() => projectsRequests.setProjectSessionIncluded.parse(['s-1', 'yes']), /Invalid session context flag/);
});

test('project response parsers accept valid summaries and overviews and reject malformed JSON', () => {
  const summaries = [
    {name: 'Orchard', cwd: '/work/orchard', sessions: 2, lastActive: 1_700_000_000_000},
    {name: 'Scratch', cwd: null, sessions: 0, lastActive: 0},
  ];
  assert.deepEqual(parseProjectSummaries(JSON.stringify(summaries)), summaries);
  assert.throws(() => parseProjectSummaries('{}'), /Expected a project summary array/);
  assert.throws(() => parseProjectSummaries(JSON.stringify([{name: 'Orchard', cwd: null, sessions: -1, lastActive: 0}])),
    /Invalid project summary at index 0/);

  const overview = parseProjectOverview(JSON.stringify({
    name: 'Orchard',
    revision: 'a'.repeat(64),
    cwd: '/work/orchard',
    instructions: 'Use Astryx.',
    pinned: [{path: 'AGENTS.md', note: null}, {path: 'README.md', note: 'Overview'}],
    digestModel: '@smol',
    sessions: [{
      id: 's1',
      title: 'Initial setup',
      harness: 'omp',
      created: 100,
      lastActive: 200,
      turns: 4,
      excluded: false,
      digestState: 'fresh',
      digestModel: 'smol',
      digestSummary: 'Scaffolded project.',
      digestDecisions: ['Keep Astryx tokens'],
    }],
  }));
  assert.equal(overview.name, 'Orchard');
  assert.throws(() => parseProjectOverview(JSON.stringify({...overview, revision: null})), /revision/);
  assert.deepEqual(overview.pinned, [{path: 'AGENTS.md'}, {path: 'README.md', note: 'Overview'}]);
  assert.equal(overview.sessions[0].digestState, 'fresh');

  assert.throws(() => parseProjectOverview(JSON.stringify({
    name: 'Orchard',
    revision: 'a'.repeat(64),
    cwd: null,
    instructions: '',
    pinned: [],
    digestModel: null,
    sessions: [{
      id: 's1',
      title: null,
      harness: null,
      created: 0,
      lastActive: 0,
      turns: 0,
      excluded: false,
      digestState: 'unknown',
      digestModel: null,
      digestSummary: null,
      digestDecisions: [],
    }],
  })), /Invalid project session digest state/);

  const session = overview.sessions[0];
  for (const change of [
    {turns: -1}, {lastActive: Number.MAX_SAFE_INTEGER + 1}, {digestDecisions: ['ok', false]}, {excluded: null},
  ]) {
    assert.throws(() => parseProjectOverview(JSON.stringify({...overview, sessions: [{...session, ...change}]})),
      /Invalid project session at index 0/);
  }
  assert.deepEqual(parseProjectOverview(JSON.stringify({
    ...overview, internal: true, sessions: [{...session, rawTranscript: 'private'}],
  })), overview);
});
