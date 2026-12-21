import assert from 'node:assert/strict';
import {test} from 'node:test';
import {groupModels} from './groupModels';

test('model groups hide only the provider prefix and retain exact toggle IDs', () => {
  const models = ['lab/team/model', 'other/team/model', 'lab/tiny', 'legacy'].map(selector => ({selector, enabled: true}));
  const providers = [{id: 'lab', name: 'Home server', enabled: true}];
  const groups = groupModels(models, providers, '');
  assert.equal(groups.length, 3);
  assert.deepEqual(groups.find(group => group.id === 'lab')?.models.map(model => model.label), ['team/model', 'tiny']);
  assert.equal(groups.find(group => group.id === '')?.models[0].label, 'legacy');
  assert.deepEqual(groupModels(models, providers, 'SERVER team')[0].models, [{...models[0], label: 'team/model'}]);
  assert.equal(groupModels(models, providers, 'other/team')[0].models[0].selector, 'other/team/model');
  assert.deepEqual(groupModels(models, providers, 'missing'), []);
});
