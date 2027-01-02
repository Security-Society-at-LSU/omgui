import assert from 'node:assert/strict';
import {once} from 'node:events';
import {writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {renderer, shellQuote} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, ready, chooseByKeyboard, clickAndType, clickButton, clickInDialog, clickTab, expectPage, focusWindow, hover, press, screenshot, focusButtonByKeyboard, chooseFromPicker} from '../../../../tooling/driver/ui.mjs';
import {protocolFrames} from '../../../../tooling/driver/fixtures/journal.mjs';
import {protocolLog} from '../../../../tooling/driver/fixtures/codex.mjs';

async function exercisePaneSplitMenu(window, BrowserWindow) {
  const contents = window.webContents;
  await once(contents, 'did-finish-load');
  assert.equal(contents.getURL(), renderer.href);
  await focusWindow(window);
  window.setContentSize(1280, 800);

  const initial = await expectPage(contents, 'the Chat pane in the empty workspace', ({paneFor, paneIds, tabFor, visible}) => {
    const chat = tabFor('chat');
    return innerWidth === 1280 && innerHeight === 800 && visible(chat) && chat.getAttribute('aria-selected') === 'true' &&
      {chat: paneFor('chat').dataset.pane, panes: paneIds()};
  });
  await expectPage(contents, 'tile actions clear of the native window controls', () => {
    const overlay = navigator.windowControlsOverlay;
    if (!overlay?.visible) return false;
    const safe = overlay.getTitlebarAreaRect();
    return [...document.querySelectorAll('.tile-bar')].every(bar => {
      const rect = bar.getBoundingClientRect();
      return rect.top === 0 && rect.left >= safe.left && rect.right <= safe.right && rect.bottom >= safe.bottom;
    });
  });
  window.setContentSize(360, 600);
  await expectPage(contents, 'compact navigation clear of the window buttons at minimum width', ({button, visible}) => {
    const safe = navigator.windowControlsOverlay.getTitlebarAreaRect();
    return innerWidth === 360 && ['Sessions', 'Manage tiles'].every(label => {
      const control = button(label);
      if (!visible(control)) return false;
      const rect = control.getBoundingClientRect();
      return rect.left >= safe.left && rect.right <= safe.right && rect.top < safe.bottom;
    });
  });
  window.setContentSize(1280, 800);
  await expectPage(contents, 'Chat tab after leaving compact mode', ({tabFor, visible}) => visible(tabFor('chat')));
  const expectChoice = (pane, title, added) => expectPage(contents, `the ${title} choice in the open ${pane} split menu`,
    ({button, menu, paneFor, paneIds, ready, visible}, pane, title, count) =>
      visible(menu) && menu.closest('[data-pane]') === paneFor(pane) && ready(button(title, menu)) && paneIds().length === count,
    pane, title, initial.panes.length + added);
  const expectNeighbor = (pane, paneId, tile, side, added) => expectPage(contents, `a new ${tile} pane ${side} of ${pane}`,
    ({menu, paneFor, paneIds, paneRect, tabFor}, pane, paneId, tile, side, count) => {
      const source = paneRect(pane);
      const neighbor = paneRect(tile);
      const id = paneFor(tile)?.dataset.pane;
      if (menu || paneIds().length !== count || paneFor(pane)?.dataset.pane !== paneId || !id || id === paneId ||
          !source || !neighbor?.width || !neighbor.height || tabFor(tile).getAttribute('aria-selected') !== 'true') return null;
      const aligned = (a, b) => Math.abs(a - b) <= 1;
      const placed = side === 'right'
        ? source.right <= neighbor.left + 1 && aligned(source.top, neighbor.top) && aligned(source.bottom, neighbor.bottom)
        : source.bottom <= neighbor.top + 1 && aligned(source.left, neighbor.left) && aligned(source.right, neighbor.right);
      return placed && id;
    }, pane, paneId, tile, side, initial.panes.length + added);

  await clickButton(contents, 'Add tile', {pane: 'chat'});
  const labels = await expectPage(contents, 'the opened Chat Plus menu', ({menu, paneFor, visible}) =>
    visible(menu) && menu.closest('[data-pane]') === paneFor('chat') && menu.innerText.split('\n').map(line => line.trim()));
  for (const label of ['Split right', 'Split down', 'Create tile', 'Manage tiles', 'Composer', 'Peers screen', 'Diff']) {
    assert.ok(!labels.includes(label), label + ' should not be listed in the Add tile menu');
  }
  assert.ok(labels.includes('Hide open') && !labels.includes('Session'));
  for (const category of ['View', 'Manage', 'Configuration']) assert.ok(labels.includes(category));
  await expectPage(contents, 'three collapsed categories', ({menu}) => menu.querySelectorAll('.tile-category[aria-expanded="false"]').length === 3);
  await screenshot(contents, 'pane-split-menu');
  await clickButton(contents, 'View', 'menu');
  await clickButton(contents, 'Session', 'menu');
  await expectPage(contents, 'Session selected as a second Chat pane tab with no extra pane',
    ({menu, paneFor, paneIds, tabFor, visible}, {chat, panes}) => {
      const session = tabFor('session');
      const ids = paneIds();
      return !menu && visible(session) && session.getAttribute('aria-selected') === 'true' &&
        tabFor('chat')?.getAttribute('aria-selected') === 'false' && paneFor('chat')?.dataset.pane === chat &&
        paneFor('session')?.dataset.pane === chat && ids.length === panes.length && ids.every((id, index) => id === panes[index]);
    }, initial);
  await expectPage(contents, 'one selected tab background around its title and close button', ({tabFor, button, ready}) => {
    const tab = tabFor('session');
    const group = tab.closest('.tile-tab-group');
    const close = button('Close Session', group);
    return ready(close) && getComputedStyle(group).backgroundColor !== 'rgba(0, 0, 0, 0)' &&
      getComputedStyle(tab).backgroundColor === 'rgba(0, 0, 0, 0)' &&
      group.getBoundingClientRect().right >= close.getBoundingClientRect().right;
  });
  await screenshot(contents, 'tab-close');
  await clickTab(contents, 'chat');

  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Split horizontally', 'menu');
  await clickButton(contents, 'Configuration', 'menu');
  await expectChoice('chat', 'Workspace manager', 0);
  await clickButton(contents, 'Workspace manager', 'menu');
  const profilesPane = await expectNeighbor('chat', initial.chat, 'profiles', 'right', 1);

  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Split vertically', 'menu');
  await chooseByKeyboard(contents, 'View');
  await expectChoice('chat', 'Terminal', 1);
  await chooseByKeyboard(contents, 'Terminal');
  await expectNeighbor('chat', initial.chat, 'terminal', 'below', 2);

  for (const orientation of ['vertical', 'horizontal']) {
    for (const [fraction, distance] of [[0.25, -20], [0.75, 20], [0.99, 0], [0.55, 40]]) {
      await hover(contents, `the ${orientation} divider at ${fraction}`, ({point}, orientation, fraction, distance) => {
        const divider = document.querySelector(`.tile-separator[aria-orientation="${orientation}"]`);
        return point(divider.parentElement, () => {
          const {left, top, width, height} = divider.getBoundingClientRect();
          return {
            x: left + (orientation === 'vertical' ? width / 2 + distance : width * fraction),
            y: top + (orientation === 'vertical' ? height * fraction : height / 2 + distance),
          };
        });
      }, {
        args: [orientation, fraction, distance],
        until: (_, orientation, fraction, distance) => {
          const divider = document.querySelector(`.tile-separator[aria-orientation="${orientation}"]`);
          if (distance && divider.matches(':hover')) return false;
          const grip = getComputedStyle(divider, '::after');
          if (distance === 40) return grip.content === 'none';
          const vertical = orientation === 'vertical';
          const length = vertical ? divider.clientHeight : divider.clientWidth;
          const size = parseFloat(vertical ? grip.height : grip.width);
          const start = parseFloat(vertical ? grip.top : grip.left);
          return size > 0 && Math.abs(start - Math.min(length - size, length * fraction - size / 2)) <= 1;
        },
      });
    }
  }
  await expectPage(contents, 'one profile editor with theme, layout and custom buttons', ({paneFor, button, visible}) => {
    const editor = paneFor('profiles').querySelector('.workspace-manager');
    return visible(editor) && button('Save', editor) && visible(editor.querySelector('[aria-label="Workspace preview"]')) &&
      editor.innerText.includes('Unsaved changes: layout');
  });
  await clickButton(contents, 'Save', {pane: 'profiles'});
  await expectPage(contents, 'the active profile saves the workspace', ({paneFor}) => paneFor('profiles')?.innerText.includes('All changes saved'));
  await clickButton(contents, 'Add button to composer', {pane: 'profiles'});
  await expectPage(contents, 'custom button fields in the same workspace editor', ({paneFor, visible}) =>
    visible(paneFor('profiles').querySelector('[data-workspace-field="buttons"] input')) &&
      paneFor('profiles').innerText.includes('Unsaved changes: buttons'));
  await screenshot(contents, 'workspace-manager');
  await clickButton(contents, 'Discard', {pane: 'profiles'});
  await clickInDialog(contents, 'Discard changes?', 'Discard');
  await expectPage(contents, 'the discarded button is gone', ({paneFor}) => paneFor('profiles')?.innerText.includes('All changes saved'));
  await clickButton(contents, 'Arrange layout', {pane: 'profiles'});
  await clickButton(contents, 'Split vertically', 'menu');
  await clickButton(contents, 'View', 'menu');
  await expectChoice('profiles', 'Session', 2);
  await clickButton(contents, 'Session', 'menu');
  await expectNeighbor('profiles', profilesPane, 'session#2', 'below', 3);
  await clickButton(contents, 'Add tile', {pane: 'session#2'});
  await clickButton(contents, 'View', 'menu');
  await clickButton(contents, 'Switch to Session', 'menu');
  await expectPage(contents, 'the switch icon reveals the first Session without creating another copy',
    ({tabFor, paneFor}) => tabFor('session')?.getAttribute('aria-selected') === 'true' &&
      paneFor('session') === paneFor('chat') && paneFor('session#2') !== paneFor('chat') && !tabFor('session#3'));
  await clickTab(contents, 'chat');
  const chatTab = ({tabFor}) => tabFor('chat');
  const returnButton = ({button}) => button('Return to workspace');
  const openPalette = (target, locate) => press(target, 'K', {
    in: locate, modifiers: ['control'],
    until: ({commandPalette}) => commandPalette?.querySelector('input') === document.activeElement,
  });
  const openCatalog = (target, locate) => press(target, 'P', {
    in: locate, modifiers: ['control', 'shift'],
    until: ({tileCatalog}) => tileCatalog?.querySelector('input') === document.activeElement,
  });
  await openPalette(contents, chatTab);
  await press(contents, 'K', {
    in: ({commandPalette}) => commandPalette?.querySelector('input'), modifiers: ['control'],
    until: ({commandPalette, tabFor}) => !commandPalette && document.activeElement === tabFor('chat'),
  });
  await openPalette(contents, chatTab);
  await chooseFromPicker(contents, 'commandPalette', 'keyboard shortcuts', 'Keyboard shortcuts');
  await expectPage(contents, 'the working Keyboard shortcuts command', ({commandPalette, visible}) =>
    !commandPalette && visible(document.querySelector('dialog[open][aria-label="Keyboard shortcuts"]')));
  await clickButton(contents, 'Close');
  await clickTab(contents, 'chat');
  await openCatalog(contents, chatTab);
  await chooseFromPicker(contents, 'tileCatalog', 'files', 'Files');
  await expectPage(contents, 'Files added to the focused Chat pane', ({paneFor, tabFor}) =>
    paneFor('files') === paneFor('chat') && tabFor('files')?.getAttribute('aria-selected') === 'true');
  await clickButton(contents, 'Close Files', {pane: 'chat'});

  await clickButton(contents, 'Open in a window', {pane: 'profiles'});
  const detached = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
    () => 'Workspace manager did not open in a native Electron window');
  const child = detached.webContents;
  await focusWindow(detached);
  assert.equal(await child.executeJavaScript('navigator.windowControlsOverlay?.visible ?? false'), false,
    'detached tiles retain their native title bar');
  await focusButtonByKeyboard(child, 'Return to workspace');
  await openPalette(child, returnButton);
  await chooseFromPicker(child, 'commandPalette', 'open tile catalog', 'Open tile catalog');
  await expectPage(child, 'the Tile catalog opened by the command from the detached window', ({tileCatalog, commandPalette}) =>
    !commandPalette && tileCatalog?.querySelector('input') === document.activeElement);
  await press(child, 'Escape', {
    in: ({tileCatalog}) => tileCatalog?.querySelector('input'),
    until: ({button, tileCatalog}) => !tileCatalog && document.activeElement === button('Return to workspace'),
  });

  await focusWindow(window);
  await clickTab(contents, 'chat');
  await focusWindow(detached);
  await focusButtonByKeyboard(child, 'Return to workspace');
  await openCatalog(child, returnButton);
  await chooseFromPicker(child, 'tileCatalog', 'files', 'Files');
  await expectPage(contents, 'the detached catalog added Files to Workspace manager’s pane', ({paneFor, tabFor}) =>
    paneFor('files') === paneFor('profiles') && tabFor('files')?.getAttribute('aria-selected') === 'true');
  await focusWindow(window);
  await clickButton(contents, 'Close Files', {pane: 'profiles'});
  await focusWindow(detached);
  await chooseByKeyboard(child, 'Return to workspace', null, {closesWindow: true});
  await waitFor(() => detached.isDestroyed(), () => 'Workspace manager did not return to the workspace');
  await focusWindow(window);
  await clickTab(contents, 'session');
  await screenshot(contents, 'pane-split-layout');
  await clickTab(contents, 'chat');
  await openCatalog(contents, chatTab);
  await chooseFromPicker(contents, 'tileCatalog', 'omp editor', 'OMP editor');
  await expectPage(contents, 'the OMP editor opened from the tile catalog', ({button, tabFor, visible}) =>
    tabFor('screen.models')?.getAttribute('aria-selected') === 'true' &&
    visible(document.querySelector('[role="region"][aria-label="OMP editor"]')) && !!button('Model settings'));
  await clickButton(contents, 'Maximize pane', {pane: 'screen.models'});
  await clickButton(contents, 'Agent definitions', {pane: 'screen.models'});
  await expectPage(contents, 'the Agent definitions section of the OMP editor',
    ({button, paneFor}) => !!button('Choose project folder…', paneFor('screen.models')));
  const agentName = '[aria-label="OMP editor"] input[placeholder="e.g. reviewer"]';
  await clickAndType(contents, agentName, '.invalid');
  await clickAndType(contents, '[aria-label="OMP editor"] input[placeholder="When to use this agent"]', 'Review changes');
  await clickButton(contents, 'Save agent', {pane: 'screen.models'}, {until: ({button, ready, visible}, selector) =>
    document.querySelector(selector)?.value === '.invalid' && ready(button('Save agent')) &&
    [...document.querySelectorAll('[aria-label="OMP editor"] [role="alert"]')].some(alert =>
      visible(alert) && alert.innerText.includes('name must not start')), untilArgs: [agentName]});
  await clickButton(contents, 'Discard agent edits', {pane: 'screen.models'}, {until: ({visible}, selector) =>
    document.querySelector(selector)?.value === '' &&
    ![...document.querySelectorAll('[aria-label="OMP editor"] [role="alert"]')].some(visible), untilArgs: [agentName]});
  await clickButton(contents, 'Providers', {pane: 'screen.models'});
  await clickButton(contents, 'Add provider', {pane: 'screen.models'});
  await expectPage(contents, 'visible provider controls on the tile surface', ({visible}) => {
    const fields = [...document.querySelectorAll('.models-editor input, .models-editor select')].filter(visible);
    return fields.length >= 5 && fields.every(field =>
      getComputedStyle(field).backgroundColor !== getComputedStyle(field.closest('.tile-viewport')).backgroundColor);
  });
  await screenshot(contents, 'provider-fields');
  await clickAndType(contents, '[aria-label="OMP editor"] .models-editor input[name="providerId"]', 'retain-provider');
  await clickAndType(contents, '.models-editor input[name="modelIds"]', 'local-a');
  await press(contents, 'Enter', {in: () => document.querySelector('.models-editor input[name="modelIds"]'),
    until: ({button}) => !!button('Remove local-a')});
  await clickButton(contents, 'Remove local-a', {pane: 'screen.models'});
  await clickButton(contents, 'Restore pane', {pane: 'screen.models'});
  await clickTab(contents, 'chat');
  await expectPage(contents, 'Chat selected before returning to the OMP editor', ({tabFor}) =>
    tabFor('chat')?.getAttribute('aria-selected') === 'true');
  await clickTab(contents, 'screen.models');
  await expectPage(contents, 'the provider draft survives switching tabs', () =>
    document.querySelector('[aria-label="OMP editor"] .models-editor input[name="providerId"]')?.value === 'retain-provider');
  await clickButton(contents, 'Workflows', {pane: 'screen.models'});
  await expectPage(contents, 'workflow controls inside the editor', ({button}) =>
    !!button('New workflow', document.querySelector('[aria-label="OMP editor"]')));
  await screenshot(contents, 'domain-screens');
  const loaded = once(contents, 'did-finish-load');
  contents.reload();
  await loaded;
  await expectPage(contents, 'OMP editor and both Session copies persist across reload', ({tabFor, visible}) =>
    ['screen.models', 'session', 'session#2'].every(tile => visible(tabFor(tile))) &&
    tabFor('screen.models')?.getAttribute('aria-selected') === 'true');
  await clickTab(contents, 'screen.models');
  await clickButton(contents, 'Open in a window', {pane: 'screen.models'});
  const modelsWindow = await waitFor(() => BrowserWindow.getAllWindows().find(candidate => candidate !== window),
    () => 'OMP editor did not open in a detached window');
  await expectPage(modelsWindow.webContents, 'the OMP editor in its detached window', ({button, visible}) =>
    visible(document.querySelector('[role="region"][aria-label="OMP editor"]')) && !!button('Model settings'));
  await focusWindow(modelsWindow);
  await chooseByKeyboard(modelsWindow.webContents, 'Return to workspace', null, {closesWindow: true});
  await waitFor(() => modelsWindow.isDestroyed(), () => 'OMP editor did not return to the workspace');
}

export async function verify({open, env, root, fixture}) {
  await fixture('omp', new URL('../../../../tooling/driver/fixtures/omp.mjs', import.meta.url));
  const guard = `#!/bin/sh\nif [ "$#" -ne 1 ] || [ "$1" != --version ]; then\n  printf '%s\\n' '{"event":"harness-launch"}' >> ${shellQuote(protocolLog(root))}\nfi\nexit 127\n`;
  await writeFile(join(env.PATH, 'codex'), guard, {mode: 0o700});
  await writeFile(protocolLog(root), '');
  await open();
  assert.deepEqual(await protocolFrames(root), [], 'Using layout commands must not launch or contact a harness');
}

export async function run({window, electron: {BrowserWindow}}) {
  return exercisePaneSplitMenu(window, BrowserWindow);
}
