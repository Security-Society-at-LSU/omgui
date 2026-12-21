import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {waitFor, click, clickButton, clickTab, evaluate, expectPage, press, ready, screenshot, selectSession, typeMessage} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames, assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station, steeringTurn} from '../../../../tooling/driver/fixtures/codex.mjs';

async function exerciseSteer(window) {
  const contents = await ready(window);
  const editor = ({composer}) => composer;
  await selectSession(contents, orchard, station);
  assert.deepEqual(await protocolFrames(), [], 'Viewing the seeded conversation must not resume the harness');

  await clickButton(contents, 'Settings', 'nav', {until: ({settings}) => Boolean(settings)});
  await click(contents, 'the Steer preference', ({settings}) =>
    [...settings.querySelectorAll('button')].find(button => button.textContent.trim() === 'Steer'),
    {until: async () => (await window.omgui.preferencesSettings()).busyMessageMode === 'steer'});
  await press(contents, 'Escape', {in: ({settings}) => settings?.contains(document.activeElement) && document.activeElement,
    until: ({settings}) => !settings});
  await click(contents, 'the composer with Steer saved as its busy default', ({composer}) => {
    const help = composer && document.getElementById(composer.getAttribute('aria-describedby'));
    return help?.textContent.includes('Enter to steer;') && composer;
  });

  await typeMessage(contents, steeringTurn.prompt);
  await press(contents, 'Enter', {in: editor, until: ({main}, tool) => {
    const status = main.querySelector('.composer-status[data-phase="working"]');
    return status?.innerText.toLowerCase().includes(tool);
  }, untilArgs: [steeringTurn.tool]});
  await typeMessage(contents, station.prompt);
  await press(contents, 'Enter', {in: editor, modifiers: ['control'], until: ({composer, transcript}, followUp) =>
    composer.value === '' && transcript.querySelector('.queued-bubble')?.innerText.includes(followUp), untilArgs: [station.prompt]});

  const instruction = `Focus on: ${steeringTurn.focus}`;
  await typeMessage(contents, instruction);
  await expectPage(contents, 'the running turn clock and indicator', ({main}) =>
    Boolean(main.querySelector('.composer-elapsed') && main.querySelector('.composer-activity')));
  await evaluate(contents, ({composer}) => { window.retainedEditor = composer; });
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'View', 'menu');
  await clickButton(contents, 'Session', 'menu');
  await expectPage(contents, 'the retained editor without the hidden turn clock or indicator', ({tabFor}) => {
    const editor = window.retainedEditor;
    const area = editor.closest('.composer-area');
    return tabFor('session')?.getAttribute('aria-selected') === 'true' && !editor.isConnected &&
      area && !area.querySelector('.composer-elapsed, .composer-activity, .composer-status');
  });
  await clickTab(contents, 'chat', {until: ({composer, main}, draft) =>
    composer === window.retainedEditor && composer.value === draft &&
    Boolean(main.querySelector('.composer-elapsed') && main.querySelector('.composer-activity')), untilArgs: [instruction]});
  await evaluate(contents, () => { delete window.retainedEditor; });
  const stationDraft = 'Keep the platform notes for later';
  await selectSession(contents, station, orchard, {
    until: ({composer, transcript}) => composer.value === '' && !transcript.querySelector('.queued-bubble'),
  });
  await typeMessage(contents, stationDraft);
  await selectSession(contents, orchard, station, {
    until: ({button, composer, main, ready, transcript}, draft, followUp) => {
      const queued = transcript.querySelectorAll('.queued-bubble');
      return composer.value === draft && ready(button('Interrupt', main)) && queued.length === 1 &&
        queued[0].innerText.includes(followUp) && ready(button('Edit queued message', queued[0])) &&
        ready(button('Cancel queued message', queued[0]));
    },
    untilArgs: [instruction, station.prompt],
  });
  await press(contents, 'Enter', {in: editor, until: ({composer}) => composer.value === ''});
  const steer = await waitFor(async () => (await protocolFrames()).find(frame => frame.method === 'turn/steer'),
    () => 'Enter did not send a steer to the active turn');
  assert.equal(steer.params.input[0].text, instruction);
  assert.equal((await protocolFrames()).filter(frame => frame.method === 'turn/start').length, 1,
    'Only the original turn may start while the tool runs');
  const release = name => writeFile(join(process.env.OMGUI_SMOKE_ROOT, name), '');
  await release(steeringTurn.releaseTool);

  await expectPage(contents, 'the next model step following the steer while the turn is still running',
    ({composer, hasMessage, main, transcript}, reply, instruction, followUp) => {
      const sent = [...transcript.querySelectorAll('.user-bubble:not(.queued-bubble)')];
      return composer.value === '' && hasMessage(reply) && sent.some(bubble => bubble.innerText.includes(instruction)) &&
        main.querySelector('.composer-status[data-phase="working"]') &&
        transcript.querySelector('.queued-bubble')?.innerText.includes(followUp) &&
        !sent.some(bubble => bubble.innerText.includes(followUp));
    }, steeringTurn.nextReply(steeringTurn.focus), instruction, station.prompt);
  await screenshot(contents, 'steer');
  await release(steeringTurn.releaseTurn);

  await expectPage(contents, 'one steer and one answered follow-up after the original turn ends',
    ({hasMessage, main, transcript}, reply, instruction, followUp) => {
      const sent = [...transcript.querySelectorAll('.user-bubble')];
      return hasMessage(reply) && !transcript.querySelector('.queued-bubble') &&
        !main.querySelector('.composer-status[data-phase="working"]') &&
        [instruction, followUp].every(text => sent.filter(bubble => bubble.innerText.includes(text)).length === 1);
    }, station.reply, instruction, station.prompt);
  await selectSession(contents, station, orchard, {
    until: ({composer, transcript}, draft) => composer.value === draft && !transcript.querySelector('.queued-bubble'),
    untilArgs: [stationDraft],
  });
  const frames = await protocolFrames();
  const timeline = frames.filter(({method, event}) =>
    ['turn/start', 'turn/steer', 'turn/interrupt'].includes(method) || event?.startsWith('watering-'));
  assert.deepEqual(timeline.map(({method, event}) => method ?? event), [
    'turn/start', 'turn/steer', 'watering-tool-completed', 'watering-model-step', 'watering-turn-completed', 'turn/start',
  ]);
  assert.deepEqual(timeline.filter(frame => frame.method === 'turn/start').map(frame => frame.params.input[0].text),
    [steeringTurn.prompt, station.prompt]);
  assert.equal(timeline.at(-1).params.threadId, steer.params.threadId, 'The follow-up must stay on the steered thread');
  assert.ok(timeline.slice(2, 5).every(frame => frame.turnId === steer.params.expectedTurnId),
    'Tool completion and the next model step must belong to the steered turn');
  assert.equal(timeline[3].focus, steeringTurn.focus);
}

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  await assertStopped(root);
}

export async function run({window}) {
  return exerciseSteer(window);
}
