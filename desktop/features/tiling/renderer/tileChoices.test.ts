import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {Tile} from '../shared/api';
import {tileCategory} from './catalog';
import {tileChoices} from './model';

const first = 'user:clock:12345678-1234-1234-1234-123456789abc';
const second = 'user:clock:12345678-1234-1234-1234-123456789def';
const choices = [
  {value: 'chat#2'}, {value: 'files'}, {value: 'session'},
  {value: {id: 'clock'}}, {value: {id: 'chat'}},
] as const;

test('Hide open removes all copies of open kinds and distinguishes user tiles from built-ins', () => {
  const docked: Tile[] = ['chat', 'files#3'];
  const detached: Tile[] = [first, 'chat'];
  const hidden: Tile[] = [second];
  const placed = new Set([...docked, ...detached, ...hidden]);
  assert.deepEqual(tileChoices(choices, placed, 'chat', true), [{choice: choices[2]}, {choice: choices[4]}]);
  placed.delete(first);
  assert.equal(tileChoices(choices, placed, 'chat', true).length, 2);
  placed.delete(second);
  assert.equal(tileChoices(choices, placed, 'chat', true)[1].choice, choices[3]);
});

test('showing open kinds again restores quick switching between copies without changing catalog order', () => {
  const placed = new Set<Tile>(['chat', 'chat#3', first, second]);
  const visible = tileChoices(choices, placed, 'chat', false);
  assert.deepEqual(visible.map(({choice}) => choice), choices);
  assert.equal(visible[0].target, 'chat#3');
  assert.equal(visible[3].target, first);
  assert.equal(tileChoices(choices, placed, 'chat#3', false)[0].target, 'chat');
  assert.equal(tileChoices(choices, placed, first, false)[3].target, second);
});

test('the picker groups copies by kind and keeps custom views distinct from built-ins', () => {
  assert.equal(tileCategory('session#2'), 'View');
  assert.equal(tileCategory('peers'), 'Manage');
  assert.equal(tileCategory('process-manager#3'), 'Manage');
  assert.equal(tileCategory('profiles#2'), 'Configuration');
  assert.equal(tileCategory('screen.models'), 'Configuration');
  assert.equal(tileCategory({id: 'profiles'}), 'View');
});
