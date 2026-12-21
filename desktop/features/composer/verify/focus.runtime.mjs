import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {focusButtonByKeyboard, press, selectSession} from '../../../../tooling/driver/ui.mjs';

export const group = 'saved-sessions';

export async function run({window: {webContents: contents}}) {
  await selectSession(contents, orchard, station);
  await focusButtonByKeyboard(contents, 'Model: Offline Smoke', 'main');
  await press(contents, 'Tab', {modifiers: ['shift'], in: ({button, main}) => button('Model: Offline Smoke', main),
    until: ({button, main}) => document.activeElement === button('Local', main)});
  await press(contents, 'Enter', {in: ({button, main}) => button('Local', main),
    until: ({visible}) => ['Manage peers', 'New local session'].every(name =>
      [...document.querySelectorAll('[role="menuitem"]')].some(row => visible(row) && row.innerText === name))});
  await press(contents, 'Escape', {in: () => document.activeElement,
    until: ({button, main}) => document.activeElement === button('Local', main)});
  await press(contents, 'Tab', {modifiers: ['shift'], in: ({button, main}) => button('Local', main),
    until: ({button, main}) => document.activeElement === button('Projects', main)});
  await press(contents, 'Tab', {in: ({button, main}) => button('Projects', main),
    until: ({button, main}) => document.activeElement === button('Local', main)});
  await press(contents, 'Tab', {in: ({button, main}) => button('Local', main),
    until: ({button, main}) => document.activeElement === button('Model: Offline Smoke', main)});
  await selectSession(contents, station, orchard);
}
