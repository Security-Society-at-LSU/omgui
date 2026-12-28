import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {clickButton, expectPage, press, ready, selectSession, type, typeMessage, wheel} from '../../../../tooling/driver/ui.mjs';
import {verifyJournal} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {longChatTurn, orchardHistory} from '../../../../tooling/driver/fixtures/chat.mjs';

export async function seedOrchard({native, data, orchardId, expectReply}) {
  const sample = fileURLToPath(new URL('../../../../crates/omgui-harness/fixtures/codex/rollout-basic.jsonl', import.meta.url));
  for (const {prompt, reply} of orchardHistory) {
    const archived = await native.importSession(data, sample);
    await native.renameSession(data, archived, prompt);
    await native.send({dataDir: data, id: orchardId, text: prompt});
    await expectReply(orchardId, reply, false);
  }
}

export async function verify(context) {
  await verifyJournal(context, 25_000);
}

function atBottom({transcript}) {
  const chat = transcript?.closest('.chat-layout');
  return chat?.scrollTop > 0 && chat.scrollHeight - chat.clientHeight - chat.scrollTop < 1 && chat.scrollHeight;
}

export async function run({window, root}) {
  const contents = await ready(window);
  const editor = ({composer}) => composer;
  const openOrchard = expected => clickButton(contents, orchard.prompt, 'nav', {
    until: ({composer, headingIs, hasMessage}, title, expected) =>
      headingIs(title) && hasMessage(expected) && document.activeElement === composer,
    untilArgs: [orchard.prompt, expected],
  });
  await expectPage(contents, 'the archived sessions in the sidebar', ({nav, name}, titles) => {
    const sessions = new Set(Array.from(nav?.querySelectorAll('button.session-row') ?? [], name));
    return titles.every(title => sessions.has(title));
  }, [station, orchard, ...orchardHistory].map(entry => entry.prompt));
  await openOrchard(orchardHistory.at(-1).prompt);
  await expectPage(contents, 'formatted history with tool calls', ({transcript}) =>
    !!transcript.querySelector('table') && !!transcript.querySelector('pre') && !!transcript.querySelector('.transcript-activity'));
  await expectPage(contents, 'the latest irrigation log', atBottom);
  await typeMessage(contents, longChatTurn.prompt);
  await press(contents, 'Enter', {in: editor, until: ({button, composer, ready}) => !composer.value && ready(button('Interrupt'))});

  const advance = step => writeFile(join(root, `stream-${step}`), '');
  const draft = 'Compare both lines';
  const {chunks, notes} = longChatTurn;
  let typed = 0;
  let section = 0;
  for (const [index, chunk] of chunks.entries()) {
    await advance(index);
    const end = Math.floor((index + 1) * draft.length / chunks.length);
    if (end > typed) await type(contents, 'a follow-up during streaming', editor, draft.slice(typed, end));
    typed = end;
    if (chunk.includes(notes[section])) {
      await expectPage(contents, notes[section], ({hasMessage, transcript}, note, first, last) => {
        if (transcript.getAttribute('aria-busy') !== 'true' || !hasMessage(note)) return false;
        if (first || last) {
          const reply = [...transcript.querySelectorAll('[data-transcript-message]')].at(-1);
          const fence = reply?.querySelector('pre');
          if (!fence) return false;
          if (first) globalThis.firstReportFence = fence;
          if (last) {
            if (reply.querySelectorAll('[role="document"]').length < 2) return false;
            if (fence !== globalThis.firstReportFence) throw new Error('Streaming replaced the first report code block');
            delete globalThis.firstReportFence;
          }
        }
        return true;
      }, notes[section], section === 0, section === notes.length - 1);
      section++;
    }
  }
  await advance('finish');
  await expectPage(contents, 'the complete report and the draft typed during it', ({button, composer, transcript}, notes, draft) => {
    const reply = [...transcript.querySelectorAll('[data-transcript-message]')].at(-1);
    return !button('Interrupt') && composer.value === draft && reply?.querySelectorAll('table').length === notes.length &&
      notes.every(note => reply.textContent.includes(note));
  }, notes, draft);
  const height = await expectPage(contents, 'following the end of the report', atBottom);
  const scrollBack = (until, ...untilArgs) => wheel(contents, 'back through the irrigation logs', ({point, transcript}) =>
    point(transcript.closest('.chat-layout'), ({x, y, width, height}) => ({x: x + width / 2, y: y + height / 3})),
    {deltaY: -height * 2}, {until, untilArgs});
  const reached = ({hasMessage}, prompt) => hasMessage(prompt);
  await scrollBack(reached, orchardHistory[11].prompt);
  await scrollBack(reached, orchard.prompt);
  await scrollBack(({transcript}) => transcript.closest('.chat-layout').scrollTop === 0);
  await selectSession(contents, station, orchard);
  await openOrchard(longChatTurn.prompt);
  await expectPage(contents, 'the saved draft and first irrigation log after switching back', ({composer, hasMessage}, draft, prompt) =>
    composer.value === draft && hasMessage(prompt), draft, orchard.prompt);
}
