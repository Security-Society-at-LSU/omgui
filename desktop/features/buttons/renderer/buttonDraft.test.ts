import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfileButton, ProfileControls} from '../../profiles/shared/api';
import {buttonProblems, changeButton, createButton} from './buttonDraft';
import {buttonShortcuts} from './buttonActions';

function button(id: string, label = id, keys: string | null = null): ProfileButton {
  return {
    id, label, icon: null, tooltip: null, keys, iconOnly: false,
    actions: [{kind: 'notify', value: 'run'}], legacy: null,
  };
}

function empty(buttons: ProfileButton[] = [], bars: ProfileControls['bars'] = []): ProfileControls {
  return {buttons, bars};
}

test('createButton adds an unplaced button when no place is given and a placed one otherwise', () => {
  const unplaced = createButton(empty(), null);
  assert.equal(unplaced.id, 'new-button');
  assert.ok(unplaced.controls.buttons.some(item => item.id === unplaced.id && item.label === 'New button'));
  assert.deepEqual(unplaced.controls.bars, []);

  const placed = createButton(unplaced.controls, 'composer');
  assert.equal(placed.id, 'new-button-2');
  assert.deepEqual(placed.controls.bars.map(bar => [bar.place, bar.buttons]), [['composer', ['new-button-2']]]);
});

test('createButton keeps ids unique against existing buttons', () => {
  const existing = empty([button('new-button')]);
  const {id, controls} = createButton(existing, 'topbar');
  assert.equal(id, 'new-button-2');
  assert.equal(controls.buttons.length, 2);
  assert.deepEqual(controls.bars.map(bar => [bar.place, bar.buttons]), [['topbar', ['new-button-2']]]);
});

test('changeButton re-derives a new button id while it still matches the label and keeps placement and order', () => {
  const controls = empty([button('first'), button('new-button', 'New button')], [{id: 'topbar', place: 'topbar', buttons: ['first', 'new-button']}]);
  const renamed = changeButton(controls, 'new-button', {label: 'Review changes!'}, true);
  assert.equal(renamed.id, 'review-changes');
  assert.deepEqual(renamed.controls.buttons.map(item => item.id), ['first', 'review-changes']);
  assert.deepEqual(renamed.controls.bars[0].buttons, ['first', 'review-changes']);

  const again = changeButton(renamed.controls, 'review-changes', {label: 'Review changes now'}, true);
  assert.equal(again.id, 'review-changes-now');
  assert.deepEqual(again.controls.bars[0].buttons, ['first', 'review-changes-now']);

  const manual = changeButton(again.controls, 'review-changes-now', {id: 'custom'}, true);
  assert.equal(manual.id, 'custom');
  const afterManual = changeButton(manual.controls, 'custom', {label: 'Different'}, true);
  assert.equal(afterManual.id, 'custom');
  assert.equal(afterManual.controls.buttons.find(item => item.id === 'custom')?.label, 'Different');
});

test('changeButton never renames a saved button and never throws on intermediate text', () => {
  const controls = empty([button('saved', 'Saved')]);
  const renamed = changeButton(controls, 'saved', {label: '   '}, false);
  assert.equal(renamed.id, 'saved');
  assert.equal(renamed.controls.buttons[0].label, '   ');

  const partial = changeButton(controls, 'saved', {label: '!!!'}, true);
  assert.equal(partial.id, 'button');
  assert.equal(partial.controls.buttons[0].label, '!!!');
  assert.equal(partial.controls.bars.length, 0);
  const emptyLabel = changeButton(partial.controls, 'button', {label: ''}, true);
  assert.equal(emptyLabel.id, 'button');
  assert.equal(emptyLabel.controls.buttons[0].label, '');
});

test('changeButton returns the controls unchanged for an unknown id', () => {
  const controls = empty([button('one')]);
  const result = changeButton(controls, 'missing', {label: 'X'}, false);
  assert.equal(result.controls, controls);
  assert.equal(result.id, 'missing');
});

test('buttonProblems reports blocking field problems and mirrors shortcut conflicts as warnings', () => {
  const clean = button('one', 'One');
  assert.deepEqual(buttonProblems(clean, empty([clean]), '', 'local'), {blocking: false});

  const legacy = {...button('old', 'Old', 'ctrl+'), actions: [], legacy: 'print(1)'};
  assert.deepEqual(buttonProblems(legacy, empty([legacy]), '', 'local'), {blocking: false});

  const missingLabel = {...button('one', 'One'), label: '  '};
  assert.match(buttonProblems(missingLabel, empty([clean]), '', 'local').label ?? '', /label/);
  assert.equal(buttonProblems(missingLabel, empty([clean]), '', 'local').blocking, true);

  const badId = {...button('one', 'One'), id: 'Bad ID'};
  assert.match(buttonProblems(badId, empty([badId]), '', 'local').id ?? '', /lowercase/);
  assert.equal(buttonProblems(badId, empty([badId]), '', 'local').blocking, true);

  const copy = button('one', 'One');
  const duplicate = buttonProblems(copy, empty([clean, copy]), '', 'local');
  assert.match(duplicate.id ?? '', /already uses/);
  assert.equal(duplicate.blocking, true);

  const invalid = button('bad', 'Bad', 'ctrl+');
  const invalidReport = buttonProblems(invalid, empty([invalid]), '', 'local');
  assert.match(invalidReport.keys ?? '', /Invalid shortcut/);
  assert.equal(invalidReport.blocking, true);

  const first = button('first', 'First', 'alt+f5');
  const second = button('second', 'Second', 'alt+f5');
  const conflict = buttonProblems(second, empty([first, second]), '', 'local');
  assert.match(conflict.keys ?? '', /already Button: First/);
  assert.equal(conflict.blocking, false);

  const builtin = button('new', 'New', 'ctrl+n');
  const builtinReport = buttonProblems(builtin, empty([builtin]), '', 'local');
  assert.match(builtinReport.keys ?? '', /already New session/);
  assert.equal(builtinReport.blocking, false);
  assert.deepEqual(buttonShortcuts([first, second], '').bindings.map(binding => binding.value.id), ['first']);

  const noActions = {...button('none', 'None'), actions: []};
  assert.match(buttonProblems(noActions, empty([noActions]), '', 'local').actions ?? '', /action/);
  assert.equal(buttonProblems(noActions, empty([noActions]), '', 'local').blocking, true);
});
