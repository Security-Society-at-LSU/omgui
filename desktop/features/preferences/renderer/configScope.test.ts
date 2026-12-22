import assert from 'node:assert/strict';
import {test} from 'node:test';
import {configEditor, configGroupsFor, configTabLabel, initialConfigTarget, sectionForTarget, type ConfigHarness} from './configScope';

test('only an explicit OMP target mounts OMP editors', () => {
  for (const harness of ['codex', 'claude-code', 'acp', 'omp2', 'unknown', '', null]) {
    for (const tab of ['Model roles', 'Agents', 'Skills'] as const) {
      assert.equal(configEditor(tab, harness), null);
      assert.equal(configTabLabel(tab), `${tab} · OMP`);
    }
    assert.equal(configEditor('Rules', harness), 'projectInstructions');
    assert.equal(configEditor('Tools & MCP', harness), 'tools');
  }
  assert.equal(configEditor('Model roles', 'omp'), 'roles');
  assert.equal(configEditor('Skills', 'omp'), 'skills');
  assert.equal(configEditor('Agents', 'omp'), 'agents');
  assert.equal(configEditor('Rules', 'omp'), 'rules');
  assert.equal(configEditor('Tools & MCP', 'omp'), 'tools');
});

test('never infer local configuration from a remote chat or substitute a draft for an unknown chat', () => {
  assert.equal(initialConfigTarget('omp', {remote: true, harness: 'omp'}), null);
  assert.equal(initialConfigTarget('omp', {remote: false}), null);
  assert.equal(initialConfigTarget('omp', {remote: false, harness: 'codex'}), 'codex');
  assert.equal(initialConfigTarget('claude-code'), 'claude-code');
  assert.equal(initialConfigTarget(''), null);
  assert.equal(initialConfigTarget(null), null);
});

const codex: ConfigHarness = {id: 'codex', label: 'Codex', appRules: true, interopRestriction: null,
  interopCallerRestriction: null, interopTargetReason: null, interopAllowUnverified: null, interopLevels: [],
  interopInject: true, interopTarget: false, interopCallerMode: false};
const omp = {...codex, id: 'omp', appRules: null, interopCallerMode: null};
const acp = {...codex, id: 'acp', interopInject: null, interopTarget: null, interopCallerMode: null};

test('the configuration menu exposes only editors supported by the target and removes empty groups', () => {
  const tabs = (harness?: ConfigHarness) => configGroupsFor(harness).flatMap(group => group.items);
  assert.deepEqual(tabs(omp), ['Model roles', 'Rules', 'Agents', 'Skills', 'Tools & MCP', 'Delegation']);
  for (const id of ['codex', 'claude-code']) {
    const harness = {...codex, id, interopInject: false};
    assert.deepEqual(tabs(harness), ['Rules', 'Tools & MCP', 'Delegation']);
    assert.deepEqual(configGroupsFor(harness).map(group => group.label), ['Files', 'Integrations']);
  }
  for (const restricted of [undefined, acp, {...acp, interopRestriction: 'Unavailable'}]) {
    assert.deepEqual(tabs(restricted), ['Rules', 'Tools & MCP']);
  }
});

test('a restricted delegation target can still act as a caller or revoke a prior opt-in', () => {
  const restricted = {...acp, interopRestriction: 'Target unavailable'};
  for (const mode of [{interopInject: true}, {interopTarget: true}, {interopAllowUnverified: true}]) {
    assert.equal(sectionForTarget('Delegation', {...restricted, ...mode}), 'Delegation');
  }
});

test('switching target retains compatible sections and replaces incompatible editors', () => {
  for (const section of ['Model roles', 'Agents', 'Skills'] as const) {
    assert.equal(sectionForTarget(section, codex), 'Rules');
    assert.equal(sectionForTarget(section, omp), section);
  }
  assert.equal(sectionForTarget('Tools & MCP', codex), 'Tools & MCP');
  assert.equal(sectionForTarget('Rules', omp), 'Rules');
  assert.equal(sectionForTarget('Delegation', acp), 'Rules');
  assert.equal(sectionForTarget('Delegation', codex), 'Delegation');
});
