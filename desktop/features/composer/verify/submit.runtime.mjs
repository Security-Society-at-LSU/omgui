import assert from 'node:assert/strict';
import {activityTurn, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {click, clickButton, expectPage, press, ready, selectSession, type, typeMessage} from '../../../../tooling/driver/ui.mjs';

let pending;

export function before({ipcMain}) {
  const handle = ipcMain.handle.bind(ipcMain);
  ipcMain.handle = (channel, listener) => {
    if (channel !== 'omgui:send' && channel !== 'omgui:transcript') return handle(channel, listener);
    return handle(channel, async (...args) => {
      if (pending) await pending.promise;
      return listener(...args);
    });
  };
}

export async function verify({root, fixture, journal, open}) {
  await fixture();
  await journal();
  await open();
  const frames = await assertStopped(root);
  const prompts = frames.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text);
  assert.deepEqual(prompts, [activityTurn.prompt, station.prompt], 'Each Enter should submit exactly once');
}

export async function run({window}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station);
  await typeMessage(contents, activityTurn.prompt);
  await press(contents, 'Enter', {in: ({composer}) => composer});
  await expectPage(contents, 'one reply, a cleared composer and keyboard focus after submission',
    ({composer, ready, transcript, hasMessage}, {prompt, reply}) => ready(composer) && composer.value === '' &&
      document.activeElement === composer && hasMessage(prompt) && transcript.innerText.split(reply).length === 2, activityTurn);

  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Split vertically', 'menu');
  await clickButton(contents, 'View', 'menu');
  await clickButton(contents, 'Chat', 'menu');
  const editor = ({paneFor}, tile) => paneFor(tile)?.querySelector('textarea[aria-label="Message"]');
  const bothShow = ({paneFor, ready}, text) => ['chat', 'chat#2'].every(tile => {
    const input = paneFor(tile)?.querySelector('textarea[aria-label="Message"]');
    return ready(input) && input.value === text;
  });
  const draft = 'Check the newly planted trees';
  await click(contents, 'the second composer', editor, {args: ['chat#2']});
  await type(contents, 'the shared draft', editor, draft, {args: ['chat#2'], until: bothShow, untilArgs: [draft]});
  await click(contents, 'the original composer', editor, {args: ['chat']});
  await press(contents, 'A', {in: editor, args: ['chat'], modifiers: ['control']});
  await press(contents, 'Backspace', {in: editor, args: ['chat'], until: bothShow, untilArgs: ['']});
  await click(contents, 'the second composer', editor, {args: ['chat#2']});
  await type(contents, 'the second message', editor, station.prompt, {args: ['chat#2'], until: bothShow, untilArgs: [station.prompt]});
  pending = Promise.withResolvers();
  try {
    await press(contents, 'Enter', {in: editor, args: ['chat#2'], until: ({paneFor}, prompt) =>
      ['chat', 'chat#2'].every(tile => {
        const pane = paneFor(tile);
        const rows = pane.querySelectorAll('.queued-bubble');
        return rows.length === 1 && rows[0].innerText.includes(prompt) && pane.querySelector('textarea[aria-label="Message"]').value === '';
      }), untilArgs: [station.prompt]});
  } finally {
    pending.resolve();
    pending = undefined;
  }
  await expectPage(contents, 'one confirmed message and reply in both chat tiles', ({paneFor}, {prompt, reply}) =>
    ['chat', 'chat#2'].every(tile => {
      const log = paneFor(tile)?.querySelector('[aria-label="Transcript"]');
      return log && !log.querySelector('.queued-bubble') && [prompt, reply].every(text => log.innerText.split(text).length === 2);
    }), station);
}
