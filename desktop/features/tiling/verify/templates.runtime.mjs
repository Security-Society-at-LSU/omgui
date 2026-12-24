import assert from 'node:assert/strict';
import {once} from 'node:events';
import {readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {appData} from '../../../../tooling/driver/isolation.mjs';
import {readyWorkbench, click, clickButton, clickTab, evaluate, expectPage, press, screenshot, resizeBetween, chooseFromPicker} from '../../../../tooling/driver/ui.mjs';

async function exerciseLayoutTemplates(window) {
  const contents = await readyWorkbench(window);
  const arrange = async (pane, action) => {
    await clickButton(contents, 'Arrange layout', {pane});
    await clickButton(contents, action, 'menu');
  };
  const development = ({paneIds, paneRect}) => {
    if (document.querySelector('dialog[aria-label="Layout templates"]')) return false;
    const files = paneRect('files'), chat = paneRect('chat'), terminal = paneRect('terminal');
    return paneIds().length === 3 && files && chat && terminal && files.right <= chat.left &&
      terminal.left === chat.left && chat.bottom <= terminal.top && Math.abs(files.width / innerWidth - .25) < .01 &&
      Math.abs(chat.height / files.height - 2 / 3) < .01 && files.width;
  };

  const template = ({point}, name) => {
    const cards = document.querySelectorAll('dialog[open][aria-label="Layout templates"] .astryx-clickable-card');
    return point([...cards].find(card => card.innerText.includes(name)));
  };
  const applyTemplate = (name, until) => click(contents, `the ${name} preview`, template, {args: [name], until});
  await arrange('chat', 'Layout templates');
  await expectPage(contents, 'three labeled layout previews', ({visible}) => {
    const previews = document.querySelectorAll('dialog[open][aria-label="Layout templates"] [role="img"][aria-label]');
    return previews.length === 3 && [...previews].every(visible);
  });
  const captureDialog = async (title, variant) => {
    if (!process.env.OMGUI_SCREENSHOT) return;
    await evaluate(contents, async (_, title) => {
      const dialog = document.querySelector(`dialog[open][aria-label="${title}"]`);
      await Promise.all(dialog.getAnimations({subtree: true}).map(animation => animation.finished));
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    }, title);
    await screenshot(contents, variant);
  };
  await captureDialog('Layout templates', 'templates');
  const width = await applyTemplate('Development', development);
  if (process.env.OMGUI_SCREENSHOT) {
    await contents.executeJavaScript('new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))');
    await screenshot(contents, 'development');
  }
  await resizeBetween(contents, 'files', 'chat', {x: 80, y: 0});
  await expectPage(contents, 'a resized Files pane', ({paneRect}, width) => paneRect('files').width > width + 50, width);
  await arrange('terminal', 'Replace tile');
  await clickButton(contents, 'View', 'menu');
  await clickButton(contents, 'Session', 'menu');
  await arrange('session', 'Move tile here');
  await clickButton(contents, 'Chat', 'menu');
  const customized = ({paneIds, paneFor, paneRect}, width) =>
    paneIds().length === 2 && paneRect('files')?.width > width + 50 && paneFor('chat') === paneFor('session') &&
    paneFor('chat') && !paneFor('terminal');
  await expectPage(contents, 'the edited two-pane layout', customized, width);
  const reloaded = once(contents, 'did-finish-load');
  contents.reload();
  await reloaded;
  await expectPage(contents, 'the pending arrangement after reload', customized, width);
  await arrange('chat', 'Layout templates');
  await applyTemplate('Development', development);

  await clickTab(contents, 'chat');
  await expectPage(contents, 'keyboard focus on Chat after applying the template', ({tabFor}) =>
    document.activeElement === tabFor('chat'));
  await press(contents, 'K', {
    in: ({tabFor}) => tabFor('chat'), modifiers: ['control'],
    until: ({commandPalette}) => commandPalette?.querySelector('input') === document.activeElement,
  });
  await chooseFromPicker(contents, 'commandPalette', 'layout templates', 'Layout templates');
  await applyTemplate('Code review', ({paneIds, paneRect}) => {
    const chat = paneRect('chat'), diff = paneRect('files');
    if (!document.querySelector('[role="tabpanel"][aria-label="Diff"]')) return false;
    return paneIds().length === 2 && chat && diff && chat.right <= diff.left && Math.abs(chat.width / innerWidth - 1 / 3) < .01;
  });
  await arrange('chat', 'Layout templates');
  await applyTemplate('Blank', ({button, ready}) => ready(button('Choose a tile')));
  await clickButton(contents, 'Choose a tile');
  await chooseFromPicker(contents, 'tileCatalog', 'workspace manager', 'Workspace manager');
  await expectPage(contents, 'Workspace manager replacing the blank pane', ({paneIds, paneFor, button}) =>
    paneIds().length === 1 && !paneFor('blank') && button('Layout templates', paneFor('profiles')) !== undefined);
  await clickButton(contents, 'Layout templates', {pane: 'profiles'});
  await expectPage(contents, 'the Development preview', template, 'Development');
  await press(contents, 'Escape', {
    in: () => document.querySelector('dialog[open][aria-label="Layout templates"] :focus, dialog[open][aria-label="Layout templates"]:focus'),
    until: () => !document.querySelector('dialog[open][aria-label="Layout templates"]'),
  });
  const path = join(appData(), 'profiles', 'blank', 'profile.toml');
  const original = await readFile(path);
  const broken = 'invalid [';
  const switchBack = async () => {
    await clickButton(contents, 'Switch profile', {pane: 'profiles'});
    await click(contents, 'Switch back to Development', ({visible}) =>
      [...document.querySelectorAll('[role="menuitemradio"]')].find(row => visible(row) && row.textContent.includes('development')),
      {until: () => !!document.querySelector('dialog[open][aria-label="Switch without saving?"]')});
  };
  try {
    await writeFile(path, broken);
    await switchBack();
    await captureDialog('Switch without saving?', 'profile-recovery');
    await clickButton(contents, 'Cancel', undefined, {until: ({paneFor}) =>
      !!paneFor('profiles') && !document.querySelector('dialog[open][aria-label="Switch without saving?"]')});
    assert.equal(await readFile(path, 'utf8'), broken);
    await switchBack();
    await clickButton(contents, 'Discard layout and switch', undefined, {until: customized, untilArgs: [width]});
    assert.equal(await readFile(path, 'utf8'), broken);
  } finally {
    await writeFile(path, original);
  }
  console.log('Layout templates passed: previews, geometry, edits, reuse, blank start and return to a saved profile');
}

export async function run({window}) {
  return exerciseLayoutTemplates(window);
}
