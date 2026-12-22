import assert from 'node:assert/strict';
import {once} from 'node:events';
import {readFile} from 'node:fs/promises';
import {join} from 'node:path';
import {appData, renderer} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, chooseByKeyboard, click, clickButton, clickTab, expectPage, focusWindow, screenshot, selectSession, typeMessage, resizeBetween, viewport} from '../../../../tooling/driver/ui.mjs';
import {approvalTurn, orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';

function lockedGeometry({paneFor, paneRect}) {
  const sidebar = paneRect('sidebar');
  const chat = paneRect('chat');
  const files = paneRect('files');
  if (!document.querySelector('.tile-workbench[data-locked="true"]') ||
      !sidebar || !chat || !files || paneFor('session') !== paneFor('chat')) return null;
  const tabs = [...paneFor('chat').querySelectorAll('.tile-bar [role="tab"]')]
    .map(tab => [tab.dataset.tile, tab.getAttribute('aria-selected')]);
  return {sidebar, chat, files, tabs};
}

export async function exerciseTiling(window, BrowserWindow) {
  const contents = window.webContents;
  const reply = approvalTurn.remainder.trim();
  const draft = 'An unsent orchard draft across pane changes';
  const expectWork = () => expectPage(contents, 'the orchard chat and retained draft',
    ({composer, hasMessage, headingIs}, title, reply, draft) => headingIs(title) && hasMessage(reply) &&
      composer?.value === draft, orchard.prompt, reply, draft);
  const expectSplitChat = () => expectPage(contents, 'one editor per Chat with the same draft and only the original transcript',
    ({paneFor, visible}, draft) => {
      const original = paneFor('chat');
      const copy = paneFor('chat#2');
      if (!original || !copy || original === copy) return false;
      return [original, copy].every(pane => {
        const editors = [...pane.querySelectorAll('textarea[aria-label="Message"]')].filter(visible);
        return editors.length === 1 && editors[0].value === draft;
      }) && visible(original.querySelector('[aria-label="Transcript"]')) && !visible(copy.querySelector('[aria-label="Transcript"]'));
    }, draft);
  const expectSession = () => expectPage(contents, 'a selected Session tab with its own content instead of chat',
    ({tabFor, transcript, visible}) => tabFor('session')?.getAttribute('aria-selected') === 'true' &&
      visible(document.querySelector('[aria-label="Pending decisions"]')) && !visible(transcript));
  const split = async (pane, direction, tileName) => {
    await clickButton(contents, 'Arrange layout', {pane});
    await clickButton(contents, `Split ${direction}`, 'menu');
    await clickButton(contents, 'View', 'menu');
    await clickButton(contents, tileName, 'menu');
  };

  await click(contents, 'the Message composer', ({composer}) => composer, {
    until: ({composer}) => document.activeElement === composer,
  });
  await typeMessage(contents, draft);
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'View', 'menu');
  await clickButton(contents, 'Session', 'menu');
  await expectSession();
  await clickTab(contents, 'chat');
  await expectWork();
  await clickButton(contents, 'Close Session', {pane: 'chat'});

  await split('chat', 'vertically', 'Chat');
  await clickButton(contents, 'Composer only', {pane: 'chat#2'});
  await expectSplitChat();
  await expectPage(contents, 'the composer in a new pane below chat', ({paneRect}) => {
    const chat = paneRect('chat');
    const composer = paneRect('chat#2');
    return chat && composer && chat.bottom <= composer.top + 1 && Math.abs(chat.left - composer.left) <= 1;
  });
  await split('chat#2', 'horizontally', 'Session');
  const widthBefore = await expectPage(contents, 'two lower panes nested below chat and beside Sessions', ({paneRect}) => {
    const sidebar = paneRect('sidebar');
    const chat = paneRect('chat');
    const composer = paneRect('chat#2');
    const session = paneRect('session');
    return sidebar && chat && composer && session && sidebar.right <= chat.left + 1 &&
      chat.bottom <= composer.top + 1 && Math.abs(composer.top - session.top) <= 1 &&
      composer.right <= session.left + 1 && composer.width;
  });
  await resizeBetween(contents, 'chat#2', 'session', {x: 64, y: 0});
  await expectPage(contents, 'a wider Composer pane after dragging its divider',
    ({paneRect}, width) => paneRect('chat#2')?.width > width + 30, widthBefore);

  await clickButton(contents, 'Maximize pane', {pane: 'chat#2'});
  await expectPage(contents, 'Composer maximized with its draft and the other panes hidden',
    ({composer, paneRect}, draft) => composer?.value === draft && paneRect('chat#2')?.width > innerWidth * 0.9 &&
      !paneRect('chat') && !paneRect('sidebar') && !paneRect('session'), draft);
  await clickButton(contents, 'Restore pane', {pane: 'chat#2'});
  await expectWork();

  await clickButton(contents, 'Open in a window', {pane: 'chat#2'});
  const detached = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
    () => 'Composer did not open in a native Electron window');
  await expectPage(detached.webContents, 'the same draft in the detached Composer',
    ({composer, visible}, draft) => visible(document.querySelector('[data-detached-tile="chat#2"]')) &&
      composer?.value === draft, draft);
  assert.deepEqual(await detached.webContents.executeJavaScript(`({
    ownBridge: Object.hasOwn(window, 'omgui'),
    bridge: typeof window.omgui,
    require: typeof window.require,
    process: typeof window.process,
    noOpener: window.opener === null,
  })`), {ownBridge: false, bridge: 'undefined', require: 'undefined', process: 'undefined', noOpener: true},
    'The detached document must not receive the trusted renderer bridge, Node globals, or an opener');
  await expectPage(contents, 'chat and a dock placeholder without a duplicate Composer',
    ({button, composer, hasMessage, paneFor, ready}, reply) => paneFor('chat')?.contains(composer) && hasMessage(reply) &&
      !paneFor('chat#2')?.querySelector('textarea[aria-label="Message"]') &&
      ready(button('Show window', paneFor('chat#2') ?? null)), reply);
  await focusWindow(detached);
  await clickButton(detached.webContents, 'Return to workspace', undefined, {closesWindow: true});
  await waitFor(() => detached.isDestroyed(), () => 'Returning Composer did not close its native window');
  await focusWindow(window);
  await expectWork();
  await expectSplitChat();

  await clickButton(contents, 'Show conversation', {pane: 'chat#2'});
  await expectPage(contents, 'the second Chat restores its transcript', ({paneFor, visible}) =>
    visible(paneFor('chat#2')?.querySelector('[aria-label="Transcript"]')));
  await clickButton(contents, 'Composer only', {pane: 'chat#2'});
  await viewport(window, 620, 740, true);
  await selectSession(contents, station, orchard, {compact: true});
  await selectSession(contents, orchard, station, {compact: true, expected: reply});
  await viewport(window, 620, 740, true);
  await expectWork();
  await screenshot(contents, 'compact');
  await viewport(window, 1280, 800, false);
  await expectWork();
  await expectSplitChat();
  await screenshot(contents);

  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await chooseByKeyboard(contents, 'Move tile here');
  await chooseByKeyboard(contents, 'Session');
  await expectPage(contents, 'Session moved into the Chat stack and no longer has its own pane',
    ({paneFor, paneRect}) => paneFor('chat') && paneFor('chat') === paneFor('session') &&
      Math.abs(paneRect('chat#2')?.right - paneRect('chat')?.right) <= 1);
  await clickTab(contents, 'chat');
  const heightBefore = await expectPage(contents, 'the height of chat above the Composer pane',
    ({paneRect}) => paneRect('chat#2') && paneRect('chat')?.height);
  await clickButton(contents, 'Close Chat 2', {pane: 'chat#2'});
  await expectPage(contents, 'closing Composer collapsed the empty pane and made Chat taller',
    ({composer, paneRect, tabFor}, height, draft) => !tabFor('chat#2') &&
      paneRect('chat')?.height > height + 30 && composer?.value === draft, heightBefore, draft);

  await split('chat', 'vertically', 'Files');
  const beforeResize = await expectPage(contents, 'the new horizontal divider below chat',
    ({paneRect}) => paneRect('files') && paneRect('chat')?.height);
  await resizeBetween(contents, 'chat', 'files', {x: 0, y: 56});
  await expectPage(contents, 'a taller Chat after dragging the horizontal divider',
    ({paneRect}, height) => paneRect('chat')?.height > height + 30, beforeResize);
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Lock layout', 'menu');
  await expectPage(contents, 'locked panes without add, close, detach, maximize, or resize controls', ({button, visible}) =>
    document.querySelector('.tile-workbench[data-locked="true"]') &&
      !button('Add tile') && !button('Close Files') && !button('Open in a window') && !button('Maximize pane') &&
      ![...document.querySelectorAll('[role="separator"]')].some(element => visible(element) && element.tabIndex >= 0));

  const expectSavedTab = active => waitFor(async () => {
    const raw = await readFile(join(appData(), 'electron-layout.json'), 'utf8').catch(error => {
      if (error.code === 'ENOENT') return null;
      throw error;
    });
    const layout = raw && JSON.parse(raw);
    return layout?.locked && layout.root.second?.second?.tabs?.includes('files') &&
      layout.root.second?.first?.active === active && layout.root.second.first.tabs.includes('session');
  }, () => `The host did not persist ${active} as the active tab in the locked layout`);

  await clickTab(contents, 'session');
  await expectSession();
  await expectSavedTab('session');
  await clickTab(contents, 'chat');
  await expectWork();
  const geometry = await expectPage(contents, 'a locked rearranged layout with a Chat/Session stack', lockedGeometry);
  assert.deepEqual(geometry.tabs, [['chat', 'true'], ['session', 'false']]);
  await expectSavedTab('chat');
  const loaded = once(contents, 'did-finish-load');
  contents.reload();
  await loaded;
  assert.equal(contents.getURL(), renderer.href);
  const restored = await expectPage(contents, 'the persisted pane layout after renderer reload', lockedGeometry);
  assert.deepEqual(restored, geometry, 'Reload must restore the tab stack, its selection and the resized split bounds');
  await selectSession(contents, orchard, station, {expected: reply});
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Unlock layout', 'menu');
  await expectPage(contents, 'unlocked edit controls restored', ({button, ready}) => ready(button('Add tile')));
}
