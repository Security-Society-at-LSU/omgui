import assert from 'node:assert/strict';
import {join} from 'node:path';
import {focusWindow, ready, selectSession, tileUI, waitFor} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseLocalImages, localImageTurn, seedLocalImages, webLink} from './image.mjs';

export async function seedOrchard({native, data, orchardId, root, expectReply}) {
  const images = await seedLocalImages(join(root, 'orchard'));
  await native.send({dataDir: data, id: orchardId, text: localImageTurn.prompt});
  await expectReply(orchardId, localImageTurn.heading, false);
  await native.send({dataDir: data, id: orchardId, text: '', images});
  await waitFor(async () => {
    const {working, messages} = JSON.parse(await native.transcript(data, orchardId));
    return !working && messages.some(message => message.role === 'user' && message.images?.[0]?.key);
  }, () => 'Native transcript did not retain the sent PNG');
}

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  assert.deepEqual(await protocolFrames(root), [], 'Inspecting saved local images must not launch or contact a harness');
}

async function openDetached(contents, pane, window, BrowserWindow) {
  await tileUI.clickButton(contents, 'Open in a window', {pane});
  const detached = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
    () => `The ${pane} tile did not open in a native Electron window`);
  await focusWindow(detached);
  return detached.webContents;
}

async function exerciseWebLink(contents, shell, window, BrowserWindow) {
  const {openExternal} = shell;
  const opened = [];
  shell.openExternal = async url => { opened.push(url); };
  const link = (_, href) => document.querySelector(`[role="log"][aria-label="Transcript"] a[href="${href}"]`);
  const page = contents.getURL();
  try {
    await tileUI.click(contents, 'the web link', link, {args: [webLink]});
    await waitFor(() => opened.length === 1, () => `Clicking the link opened ${JSON.stringify(opened)}`);
    await tileUI.press(contents, 'Enter', {in: link, description: 'the web link', args: [webLink]});
    await waitFor(() => opened.length === 2, () => `Pressing Enter on the link opened ${JSON.stringify(opened)}`);
    const detached = await openDetached(contents, 'chat', window, BrowserWindow);
    await tileUI.focusElement(detached, 'the detached web link', link, {args: [webLink]});
    await tileUI.press(detached, 'Enter', {in: link, description: 'the detached web link', args: [webLink]});
    await waitFor(() => opened.length === 3, () => `Pressing Enter in the detached chat opened ${JSON.stringify(opened)}`);
    await tileUI.clickButton(detached, 'Return to workspace', undefined, {closesWindow: true});
    await focusWindow(window);
  } finally {
    shell.openExternal = openExternal;
  }
  assert.deepEqual(opened, [webLink, webLink, webLink]);
  assert.equal(contents.getURL(), page, 'A web link must not navigate the app window');
}

export async function run({window, root, electron: {BrowserWindow, nativeTheme, shell}}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station, {expected: localImageTurn.heading});
  await exerciseWebLink(contents, shell, window, BrowserWindow);
  return exerciseLocalImages(contents, join(root, 'orchard'), theme => { nativeTheme.themeSource = theme; }, {
    ...tileUI,
    window,
    async resize(width, height) {
      window.setContentSize(width, height);
      await focusWindow(window);
    },
    detachSidebar: () => openDetached(contents, 'sidebar', window, BrowserWindow),
  });
}
