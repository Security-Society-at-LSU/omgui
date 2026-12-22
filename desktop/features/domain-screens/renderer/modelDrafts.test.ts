import assert from 'node:assert/strict';
import {test} from 'node:test';
import {harnessUnchanged, overrideUnchanged} from './modelDrafts';

test('an override draft can resume after another settings edit only if the original selector and fields still match', () => {
  const selector = 'lab/small';
  const fields = {contextWindow: 4096, reasoning: false};
  const original = {selector, fields};
  assert.equal(overrideUnchanged(original, {selector, fields: {reasoning: false, contextWindow: 4096}}), true);
  assert.equal(overrideUnchanged(original, {selector: 'lab/other', fields}), false);
  assert.equal(overrideUnchanged(original, {selector, fields: {...fields, reasoning: true}}), false);
  assert.equal(overrideUnchanged(original, {selector, fields: {...fields, maxTokens: 2048}}), false);
  assert.equal(overrideUnchanged(original, {selector, fields: {contextWindow: 4096}}), false);
  assert.equal(overrideUnchanged(original, undefined), false);
});

test('an Add draft can resume only while the selector is still free', () => {
  assert.equal(overrideUnchanged(undefined, undefined), true);
  assert.equal(overrideUnchanged(undefined, {selector: 'lab/small', fields: {}}), false);
});

test('an unrelated settings edit allows resuming a harness draft while a different target or changed defaults block it', () => {
  const original = {harness: 'omp', name: 'OMP', configPath: '/agent/config.yml', model: 'lab/small', effort: 'low', efforts: ['low', 'high']};
  assert.equal(harnessUnchanged(original, {...original}), true);
  for (const change of [{harness: 'codex'}, {configPath: '/other/config.yml'}, {model: 'lab/large'}, {effort: 'high'}]) {
    assert.equal(harnessUnchanged(original, {...original, ...change}), false);
  }
});
