import assert from 'node:assert/strict';
import {readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {appData} from '../../../../tooling/driver/isolation.mjs';
import {
  chooseFromPicker, click, clickButton, clickInDialog, clickTab, evaluate, expectPage, focusWindow, press, readyWorkbench, screenshot, type, waitFor,
} from '../../../../tooling/driver/ui.mjs';

export const platforms = ['linux', 'win32'];
const scope = {pane: 'profiles'};
const phase = name => process.argv.includes('--editor-' + name);

export function before({nativeTheme}) {
  nativeTheme.themeSource = phase('dark') ? 'dark' : 'light';
}

export async function verify({open}) {
  await open();
  await open({flags: ['--editor-restart']});
  await open({flags: ['--editor-restart', '--editor-dark']});
}

const manifest = slug => join(appData(), 'profiles', slug, 'profile.toml');
const status = (contents, text) => expectPage(contents, text, ({paneFor}, text) => paneFor('profiles')?.innerText.includes(text), text);
const editorField = (contents, label) => evaluate(contents, (_, label) => {
  const field = [...document.querySelectorAll('[data-workspace-field] input')].find(input => input.labels?.[0]?.innerText === label);
  field?.setAttribute('data-editor-field', label);
  return !!field;
}, label);

async function typeIn(contents, label, text) {
  assert.ok(await editorField(contents, label), `the ${label} field`);
  const field = (_, label) => document.querySelector(`[data-editor-field="${label}"]`);
  await click(contents, label, ({point}, label) => point(document.querySelector(`[data-editor-field="${label}"]`)), {args: [label]});
  await evaluate(contents, (_, label) => document.querySelector(`[data-editor-field="${label}"]`).select(), label);
  await type(contents, label, field, text, {args: [label],
    until: (_, label, text) => document.querySelector(`[data-editor-field="${label}"]`)?.value === text, untilArgs: [label, text]});
}

async function openManager(contents) {
  await clickTab(contents, 'chat');
  await press(contents, 'P', {
    in: ({tabFor}) => tabFor('chat'), modifiers: ['control', 'shift'],
    until: ({tileCatalog}) => tileCatalog?.querySelector('input') === document.activeElement,
  });
  await chooseFromPicker(contents, 'tileCatalog', 'workspace manager', 'Workspace manager');
  await expectPage(contents, 'the editor preview', ({paneFor, visible}) =>
    visible(paneFor('profiles')?.querySelector('[aria-label="Workspace preview"]')));
}

async function edit(contents) {
  await status(contents, 'All changes saved');
  await clickButton(contents, 'Add button to composer', scope);
  await status(contents, 'Unsaved changes: buttons');
  await typeIn(contents, 'Label', 'Station');
  await expectPage(contents, 'the renamed button in the preview composer', ({paneFor}) =>
    [...paneFor('profiles').querySelectorAll('.profile-chat-composer button')].some(button => button.innerText.includes('Station')));
  await clickButton(contents, 'pin', scope);
  await clickButton(contents, 'Station', scope);
  await clickButton(contents, 'Station', scope);
  await typeIn(contents, 'Tooltip', 'Go');
  await expectPage(contents, 'focus to stay in the field after typing', () => document.activeElement?.getAttribute('data-editor-field') === 'Tooltip');
  assert.equal(await evaluate(contents, () => document.querySelectorAll('.astryx-toast').length), 0, 'selecting never runs the button');
}

const accents = contents => evaluate(contents, () => [document.documentElement, document.querySelector('.profile-canvas')]
  .map(element => getComputedStyle(element).getPropertyValue('--color-background-body')));

const chooseTemplate = (contents, name) => click(contents, `the ${name} template`, ({paneFor, visible}, name) =>
  [...paneFor('profiles').querySelectorAll('.astryx-clickable-card')].find(card => visible(card) && card.textContent.includes(name)), {args: [name]});

async function arrange(contents) {
  const before = await accents(contents);
  await clickButton(contents, 'Appearance', scope);
  await click(contents, 'the theme selector', ({paneFor}) =>
    [...paneFor('profiles').querySelectorAll('label')].find(label => label.textContent.trim() === 'Theme')?.control);
  await click(contents, 'the Aurora theme', ({visible}) =>
    [...document.querySelectorAll('[role="option"]')].find(option => visible(option) && option.textContent.includes('Aurora')));
  await status(contents, 'Unsaved changes: appearance');
  const drafted = await accents(contents);
  assert.equal(drafted[0], before[0], 'the real app keeps its theme until Save');
  assert.notEqual(drafted[1], before[1], 'the preview shows the new theme');

  await clickButton(contents, 'Layout', scope);
  await chooseTemplate(contents, 'Development');
  await status(contents, 'Unsaved changes: layout, appearance');
  await expectPage(contents, 'the Terminal pane only in the preview', ({paneFor}) =>
    !!paneFor('profiles').querySelector('.layout-preview [aria-label="Terminal pane"]') && !paneFor('terminal'));
  await screenshot(contents, 'editor-draft');
  await click(contents, 'the Terminal pane in the preview', ({paneFor}) =>
    paneFor('profiles').querySelector('.layout-preview-strip[aria-label="Terminal pane"]'), {
    until: ({paneFor}) => paneFor('profiles').querySelector('[aria-label="Pane tabs"]')?.innerText.includes('Terminal'),
  });
  await press(contents, 'Up', {
    in: () => document.activeElement,
    until: ({paneFor}) => document.activeElement?.getAttribute('aria-label') === 'Chat pane' &&
      paneFor('profiles').querySelector('[aria-label="Pane tabs"]')?.innerText.includes('Chat'),
  });
  await screenshot(contents, 'editor-pane');
  await clickButton(contents, 'Discard', scope);
  await clickInDialog(contents, 'Discard changes?', 'Discard');
  await status(contents, 'All changes saved');
  assert.deepEqual(await accents(contents), before);

  await chooseTemplate(contents, 'Development');
  await status(contents, 'Unsaved changes: layout');
  await clickButton(contents, 'Save', scope);
  await status(contents, 'All changes saved');
  await expectPage(contents, 'the saved Terminal pane', ({paneFor}) => !!paneFor('terminal'));
}

export async function run({window, electron: {BrowserWindow}}) {
  const contents = await readyWorkbench(window);
  if (phase('restart')) {
    await clickTab(contents, 'chat');
    await expectPage(contents, 'the saved button in the real composer', ({button, paneFor}) => !!button('Station', paneFor('chat')));
    await clickTab(contents, 'profiles');
    await status(contents, 'Default copy');
    await status(contents, 'All changes saved');
    if (!phase('dark')) await arrange(contents);
    const look = phase('dark') ? 'dark' : 'light';
    await screenshot(contents, `editor-docked-${look}`);
    await clickButton(contents, 'Open in a window', scope);
    const popout = await waitFor(() => BrowserWindow.getAllWindows().find(other => other !== window), () => 'Missing detached Workspace manager');
    const detached = popout.webContents;
    await focusWindow(popout);
    const sizes = [[1280, 800, 'wide'], [480, 900, 'tall'], [1100, 420, 'shallow'], [700, 700, 'square']];
    for (const [width, height, name] of sizes) {
      popout.setContentSize(width, height);
      await expectPage(detached, `the editor at ${name}`, (_, width) => {
        const editor = document.querySelector('.workspace-manager');
        return Math.abs(innerWidth - width) < 2 && editor && editor.scrollWidth <= editor.clientWidth + 1 &&
          editor.querySelector('.profile-canvas')?.getBoundingClientRect().width > 200;
      }, width);
      await screenshot(detached, `editor-${name}-${look}`);
    }
    await clickButton(detached, 'Station');
    await expectPage(detached, 'the button editor', () => !!document.querySelector('[data-workspace-field="buttons"]'));
    await typeIn(detached, 'Label', 'Shared');
    await focusWindow(window);
    await openManager(contents);
    await status(contents, 'Unsaved changes: buttons');
    await expectPage(contents, 'the edit from the other window', ({paneFor}) => paneFor('profiles').innerText.includes('Shared'));
    await clickButton(contents, 'Discard', scope);
    await clickInDialog(contents, 'Discard changes?', 'Discard');
    await expectPage(detached, 'the discarded edit in the other window', () => document.body.innerText.includes('All changes saved'));
    return;
  }

  await openManager(contents);
  await edit(contents);

  await clickButton(contents, 'Discard', scope);
  await clickInDialog(contents, 'Discard changes?', 'Discard');
  await status(contents, 'All changes saved');
  await edit(contents);

  await clickButton(contents, 'Save as…', scope);
  await clickInDialog(contents, 'Save as a new profile', 'Save');
  await status(contents, 'All changes saved');
  assert.doesNotMatch(await readFile(manifest('default'), 'utf8'), /Station/, 'the original profile is unchanged');
  const copy = (await readFile(join(appData(), 'config.toml'), 'utf8')).match(/profile = "([^"]+)"/)[1];
  assert.match(await readFile(manifest(copy), 'utf8'), /label = "Station"/);

  await clickButton(contents, 'Station', scope);
  await typeIn(contents, 'Label', 'Mine');
  await status(contents, 'Unsaved changes: buttons');
  const saved = await readFile(manifest(copy), 'utf8');
  await writeFile(manifest(copy), saved.replace('label = "Station"', 'label = "Theirs"'));
  await clickButton(contents, 'Save', scope);
  await status(contents, 'changed somewhere else while you were editing');
  assert.match(await readFile(manifest(copy), 'utf8'), /label = "Theirs"/, 'nothing was overwritten');
  await clickButton(contents, 'Load the saved version', scope);
  await status(contents, 'All changes saved');
  await clickButton(contents, 'Theirs', scope);
  await typeIn(contents, 'Label', 'Station');
  await clickButton(contents, 'Save', scope);
  await status(contents, 'All changes saved');

  await typeIn(contents, 'Label', 'Kept');
  await status(contents, 'Unsaved changes: buttons');
  await clickButton(contents, 'Close Workspace manager', scope);
  await openManager(contents);
  await status(contents, 'Unsaved changes: buttons');
  await clickButton(contents, 'Switch profile', scope);
  await click(contents, 'the original profile', ({visible}) =>
    [...document.querySelectorAll('[role="menuitemradio"]')].find(row => visible(row) && row.textContent.includes('default')),
    {until: () => !!document.querySelector('dialog[open][aria-label="Unsaved profile changes"]')});
  await screenshot(contents, 'editor-leave');
  await clickInDialog(contents, 'Unsaved profile changes', 'Cancel');
  await status(contents, 'Unsaved changes: buttons');
  await clickButton(contents, 'Discard', scope);
  await clickInDialog(contents, 'Discard changes?', 'Discard');
  await status(contents, 'All changes saved');
}
