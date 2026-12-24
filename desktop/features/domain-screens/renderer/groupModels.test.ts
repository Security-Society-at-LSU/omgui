import assert from 'node:assert/strict';
import {test} from 'node:test';
import {filterGroups, groupModels} from './groupModels';

test('model groups hide only the provider prefix and retain exact toggle IDs', () => {
  const models = ['lab/team/model', 'other/team/model', 'lab/tiny', 'legacy'].map(selector => ({selector, enabled: true}));
  const providers = [{id: 'lab', name: 'Home server', enabled: true}];
  const groups = groupModels(models, providers);
  assert.equal(filterGroups(groups, '  '), groups);
  assert.equal(groups.length, 3);
  assert.deepEqual(groups.find(group => group.id === 'lab')?.models.map(model => model.label), ['team/model', 'tiny']);
  assert.equal(groups.find(group => group.id === '')?.models[0].label, 'legacy');
  const matches = filterGroups(groups, 'SERVER  team')[0].models;
  assert.deepEqual(matches, [{...models[0], label: 'team/model', search: 'home server lab/team/model'}]);
  assert.equal(filterGroups(groups, 'other/team')[0].models[0].selector, 'other/team/model');
  assert.deepEqual(filterGroups(groups, 'missing'), []);
});
