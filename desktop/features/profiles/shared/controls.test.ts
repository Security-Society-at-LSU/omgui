import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  addBar, moveBar, putButton, removeBar, removeButton,
  type ProfileBar, type ProfileButton, type ProfileControls,
} from './api';

function button(id: string): ProfileButton {
  return {
    id, label: id, icon: null, tooltip: null, keys: null, iconOnly: false,
    actions: [{kind: 'notify', value: id}], legacy: null,
  };
}

function bar(id: string, place: ProfileBar['place'], buttons: string[]): ProfileBar {
  return {id, place, buttons};
}

function controls(): ProfileControls {
  return {
    buttons: [button('a'), button('b')],
    bars: [bar('top', 'topbar', ['a', 'b']), bar('side', 'tile', ['a'])],
  };
}

test('putting a new button appends it and adds it to the checked bars', () => {
  const next = putButton(controls(), null, button('c'), ['side']);
  assert.deepEqual(next.buttons.map(item => item.id), ['a', 'b', 'c']);
  assert.deepEqual(next.bars, [bar('top', 'topbar', ['a', 'b']), bar('side', 'tile', ['a', 'c'])]);
  const original = controls();
  putButton(original, null, button('c'), ['side']);
  assert.deepEqual(original.bars, [bar('top', 'topbar', ['a', 'b']), bar('side', 'tile', ['a'])]);
});

test('a rename keeps its slot in each bar and unchecked bars drop it', () => {
  const renamed = putButton(controls(), 'a', button('alpha'), ['top', 'side']);
  assert.deepEqual(renamed.buttons.map(item => item.id), ['alpha', 'b']);
  assert.deepEqual(renamed.bars, [bar('top', 'topbar', ['alpha', 'b']), bar('side', 'tile', ['alpha'])]);

  const unchecked = putButton(controls(), 'a', button('alpha'), ['top']);
  assert.deepEqual(unchecked.bars, [bar('top', 'topbar', ['alpha', 'b']), bar('side', 'tile', [])]);
});

test('duplicate slots collapse and a renamed button enters each checked bar once', () => {
  const base: ProfileControls = {buttons: [button('a')], bars: [bar('top', 'topbar', ['a', 'a'])]};
  assert.deepEqual(putButton(base, 'a', button('alpha'), ['top']).bars, [bar('top', 'topbar', ['alpha'])]);
  assert.deepEqual(putButton(base, 'a', button('alpha'), []).bars, [bar('top', 'topbar', [])]);

  const repeated = {buttons: [button('old')], bars: [bar('top', 'topbar', ['fresh', 'fresh'])]};
  assert.deepEqual(putButton(repeated, null, button('fresh'), ['top']).bars, [bar('top', 'topbar', ['fresh'])]);
});

test('putButton rejects a missing previous button, a duplicate ID and unknown bars', () => {
  const base = controls();
  assert.throws(() => putButton(base, 'gone', button('x'), []), /Button `gone` does not exist/);
  assert.throws(() => putButton(base, null, button('a'), []), /Duplicate button ID `a`/);
  assert.throws(() => putButton(base, 'a', button('b'), []), /Duplicate button ID `b`/);
  assert.throws(() => putButton(base, null, button('x'), ['nope']), /Unknown button bar `nope`/);
  assert.deepEqual(base, controls());
});

test('removeButton drops the button and its slots from every bar', () => {
  const next = removeButton(controls(), 'b');
  assert.deepEqual(next.buttons.map(item => item.id), ['a']);
  assert.deepEqual(next.bars, [bar('top', 'topbar', ['a']), bar('side', 'tile', ['a'])]);
  assert.deepEqual(removeButton(controls(), 'missing'), controls());
});

test('bars are added at the end, moved in place and removed by id', () => {
  const base = controls();
  const added = addBar(base, 'bottom', 'composer');
  assert.deepEqual(added.bars, [
    bar('top', 'topbar', ['a', 'b']), bar('side', 'tile', ['a']), bar('bottom', 'composer', []),
  ]);
  assert.throws(() => addBar(base, 'top', 'tile'), /A bar with ID `top` already exists/);

  const moved = moveBar(base, 'top', 'composer');
  assert.deepEqual(moved.bars, [bar('top', 'composer', ['a', 'b']), bar('side', 'tile', ['a'])]);
  assert.throws(() => moveBar(base, 'gone', 'tile'), /Button bar `gone` does not exist/);

  const removed = removeBar(base, 'top');
  assert.deepEqual(removed.bars, [bar('side', 'tile', ['a'])]);
  assert.throws(() => removeBar(base, 'gone'), /Button bar `gone` does not exist/);
  assert.deepEqual(base, controls());
});
