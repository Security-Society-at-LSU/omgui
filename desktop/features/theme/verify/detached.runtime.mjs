import {appData} from '../../../../tooling/driver/isolation.mjs';
import {waitFor, ready, click, clickButton, selectSession, type, tileUI} from '../../../../tooling/driver/ui.mjs';
import {assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {orchard, station} from '../../../../tooling/driver/fixtures/codex.mjs';
import {exerciseAurora, exerciseTheme} from './theme.mjs';

export async function verify({fixture, journal, open, env, root}) {
  env.OMGUI_SMOKE_THEMES = '1';
  await fixture();
  await journal();
  await open();
  await assertStopped(root);
}

export async function run({window, electron: {BrowserWindow}}) {
  const contents = await ready(window);
  await selectSession(contents, orchard, station);
  await exerciseAurora(window, tileUI);
  await clickButton(contents, 'Arrange layout', {pane: 'chat'});
  await clickButton(contents, 'Split vertically', 'menu');
  await clickButton(contents, 'View', 'menu');
  await clickButton(contents, 'Chat', 'menu', {until: ({paneFor, visible}) =>
    visible(paneFor('chat#2')) && paneFor('chat#2') !== paneFor('chat')});
  const draft = 'Keep this unsent draft while editing the theme';
  const message = ({paneFor}) => paneFor('chat')?.querySelector('textarea[aria-label="Message"]');
  await click(contents, 'Message in the original Chat pane', message, {
    until: ({paneFor}) => document.activeElement === paneFor('chat')?.querySelector('textarea[aria-label="Message"]'),
  });
  await type(contents, 'the Chat draft', message, draft, {
    until: ({paneFor}, draft) => paneFor('chat')?.querySelector('textarea[aria-label="Message"]')?.value === draft,
    untilArgs: [draft],
  });
  await clickButton(contents, 'Open in a window', {pane: 'chat'});
  const detached = await waitFor(() => BrowserWindow.getAllWindows().find(other => other !== window), () => 'Missing detached Chat');
  await exerciseTheme(window, detached, appData(), draft, tileUI);
}
