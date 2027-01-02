import assert from 'node:assert/strict';
import {test} from 'node:test';
import {
  MAX_CONTROL_ID, idsInPlace, moveInPlace, removeButton, setPlacement, uniqueButtonId,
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

test('removeButton drops the button and its slots from every bar', () => {
  const next = removeButton(controls(), 'b');
  assert.deepEqual(next.buttons.map(item => item.id), ['a']);
  assert.deepEqual(next.bars, [bar('top', 'topbar', ['a']), bar('side', 'tile', ['a'])]);
  assert.deepEqual(removeButton(controls(), 'missing'), controls());
});

test('a new button ID follows its label, avoids other buttons and stays within the limit', () => {
  const base = controls();
  assert.equal(uniqueButtonId(base, 'Ship it!'), 'ship-it');
  assert.equal(uniqueButtonId(base, '★'), 'button');
  assert.equal(uniqueButtonId(base, 'A'), 'a-2');
  assert.equal(uniqueButtonId(base, 'A', 'a'), 'a');
  const long = 'x'.repeat(MAX_CONTROL_ID + 20);
  const taken = {...base, buttons: [button('x'.repeat(MAX_CONTROL_ID))]};
  const id = uniqueButtonId(taken, long);
  assert.ok(id.length <= MAX_CONTROL_ID && id.endsWith('-2'));
});

test('showing a button in a place reuses its bar or makes one, and hiding it clears every bar there', () => {
  const split: ProfileControls = {...controls(), bars: [bar('one', 'topbar', ['a']), bar('two', 'topbar', ['a']), bar('topbar', 'tile', [])]};
  const shown = setPlacement(split, 'b', 'topbar', true);
  assert.deepEqual(shown.bars.slice(0, 2), [bar('one', 'topbar', ['a']), bar('two', 'topbar', ['a', 'b'])]);
  assert.equal(setPlacement(shown, 'b', 'topbar', true), shown);
  assert.deepEqual(setPlacement(shown, 'a', 'topbar', false).bars.slice(0, 2), [bar('one', 'topbar', []), bar('two', 'topbar', ['b'])]);
  const fresh = setPlacement({buttons: split.buttons, bars: [bar('topbar', 'tile', [])]}, 'a', 'topbar', true);
  assert.deepEqual(fresh.bars.at(-1), bar('topbar-2', 'topbar', ['a']));
});

test('moving a button reorders across the bars in one place and leaves other places alone', () => {
  const base: ProfileControls = {
    buttons: ['a', 'b', 'c'].map(button),
    bars: [bar('one', 'topbar', ['a', 'b']), bar('side', 'tile', ['b', 'a']), bar('two', 'topbar', ['c'])],
  };
  const moved = moveInPlace(base, 'c', 'topbar', 0);
  assert.deepEqual(moved.bars, [bar('one', 'topbar', ['c', 'a']), bar('side', 'tile', ['b', 'a']), bar('two', 'topbar', ['b'])]);
  assert.deepEqual(idsInPlace(moveInPlace(base, 'a', 'topbar', 99).bars, 'topbar'), ['b', 'c', 'a']);
  assert.equal(moveInPlace(base, 'a', 'topbar', -1), base);
  assert.equal(moveInPlace(base, 'missing', 'topbar', 1), base);
});
