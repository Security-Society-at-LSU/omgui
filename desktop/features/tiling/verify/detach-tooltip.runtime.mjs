import assert from 'node:assert/strict';
import {assertStopped} from '../../../../tooling/driver/fixtures/journal.mjs';
import {keys} from '../../../../tooling/driver/interactive-ui.mjs';
import {evaluate, expectPage, focusElement, readyWorkbench, waitFor} from '../../../../tooling/driver/ui.mjs';

export async function verify({fixture, journal, open, root}) {
  await fixture();
  await journal();
  await open();
  await assertStopped(root);
}

export async function run({window, electron: {app, BrowserWindow}}) {
  const contents = await readyWorkbench(window);
  const errors = [];
  const watch = target => target.on('console-message', event => {
    if (event.level === 'error') errors.push(event.message);
  });
  watch(contents);
  app.on('web-contents-created', (_event, created) => watch(created));
  await keys(contents, ['Ctrl+N']);
  await focusElement(contents, 'the project picker', ({paneFor}) => paneFor('chat')?.querySelector('button[aria-label="Projects"]'));
  await expectPage(contents, 'the project picker tooltip', ({paneFor}) =>
    Boolean(paneFor('chat')?.querySelector('.astryx-tooltip:popover-open')));
  await evaluate(contents, ({paneFor}) => {
    const open = window.open;
    window.open = (...args) => {
      window.open = open;
      const popup = open(...args);
      const {prototype} = popup.Element;
      const {append} = prototype;
      prototype.append = function(...nodes) {
        const tooltip = nodes[0].querySelector?.('.astryx-tooltip');
        append.apply(this, nodes);
        if (!tooltip) return;
        prototype.append = append;
        requestAnimationFrame(() => {
          for (const button of nodes[0].querySelectorAll('button')) button.style.minWidth = '260px';
          requestAnimationFrame(() => requestAnimationFrame(() => { document.documentElement.dataset.tooltipMoved = ''; }));
        });
      };
      return popup;
    };
    paneFor('chat').querySelector('button[aria-label="Open in a window"]').click();
  });
  await waitFor(() => BrowserWindow.getAllWindows().find(other => other !== window), () => 'Missing detached Chat');
  await expectPage(contents, 'the tooltip to move with its tile', () => 'tooltipMoved' in document.documentElement.dataset);
  assert.deepEqual(errors, []);
}
