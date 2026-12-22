import assert from 'node:assert/strict';
import {activityTurn, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {click, clickButton, expectPage, press, ready, selectSession, type, typeMessage} from '../../../../tooling/driver/ui.mjs';

export async function verify({root, fixture, journal, open}) {
  await fixture();
  await journal();
  await open();
  const frames = await assertStopped(root);
  const prompts = frames.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text);
  assert.deepEqual(prompts, [activityTurn.prompt], 'Enter should submit exactly once');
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
}
