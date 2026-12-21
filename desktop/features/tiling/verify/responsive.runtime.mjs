import {mkdir, readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {appData} from '../../../../tooling/driver/isolation.mjs';
import {click, press, waitFor, clickAndType, clickButton, clickTab, resizeBetween, rightClick, evaluate, expectPage, readyWorkbench, screenshot} from '../../../../tooling/driver/ui.mjs';
import {tilePages as pages} from '../../../../tooling/driver/fixtures/workspace.mjs';

export function before({nativeTheme}) {
  nativeTheme.themeSource = process.argv.includes('--dark') ? 'dark' : 'light';
}

export async function verify({open, env, fixture}) {
  await fixture('omp', new URL('../../../../tooling/driver/fixtures/omp.mjs', import.meta.url));
  const panes = pages[0].map((active, index) => ({
    type: 'pane', id: 'cell-' + index, tabs: pages.map(page => page[index]), active,
  }));
  const row = index => ({
    type: 'split', id: 'row-' + index, axis: 'row', ratio: 1 / 3, first: panes[index],
    second: {type: 'split', id: 'pair-' + index, axis: 'row', ratio: 0.5, first: panes[index + 1], second: panes[index + 2]},
  });
  const root = {type: 'split', id: 'grid', axis: 'column', ratio: 0.5, first: row(0), second: row(3)};
  const data = appData(env);
  await mkdir(data, {recursive: true});
  await writeFile(join(data, 'electron-layout.json'), JSON.stringify({root, focus: 'cell-1', locked: false, maximized: null}));
  await open();
}

export async function run({window}) {
  const contents = await readyWorkbench(window);
  for (const [index, page] of pages.entries()) {
    window.setContentSize(1280, 800);
    if (index) for (const tile of page) await clickTab(contents, tile);
    for (const [shape, width, height] of [['tall', 960, 1140], ['flat', 1500, 400], ['square', 1080, 790]]) {
      window.setContentSize(width, height);
      await evaluate(contents, () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))));
      await expectPage(contents, shape + ' tiles remain in their panes', ({tabFor, paneFor, visible}, tiles, w, h) =>
        innerWidth === w && innerHeight === h && tiles.every(tile => {
          const pane = paneFor(tile);
          const mount = pane?.querySelector('.tile-mount');
          return tabFor(tile)?.getAttribute('aria-selected') === 'true' && visible(mount) &&
            mount.clientWidth > w / 4 && mount.clientHeight > 0 && mount.clientWidth <= pane.clientWidth + 1 &&
            mount.clientHeight <= pane.clientHeight + 1 && mount.scrollWidth <= mount.clientWidth + 1;
        }), page, width, height);
      await screenshot(contents, shape + '-' + index);
    }
  }

  window.setContentSize(1280, 800);
  await clickTab(contents, 'chat');
  await clickTab(contents, 'files');
  const projectTab = ({paneFor}, name) => paneFor('files').querySelector('.tile-view-tabs [data-value="' + name + '"]');
  await click(contents, 'Browse tab', projectTab, {args: ['files']});
  await press(contents, 'Right', {in: projectTab, args: ['files'], until: () =>
    document.activeElement?.matches('[role="tab"][aria-selected="true"][data-value="diff"]')});
  await press(contents, 'Home', {in: projectTab, args: ['diff'], until: () =>
    document.activeElement?.matches('[role="tab"][aria-selected="true"][data-value="files"]')});
  const edit = () => rightClick(contents, 'Chat tab', ({tabFor}) => tabFor('chat'), {
    until: ({visible}) => visible(document.querySelector('dialog:modal input[name="tileMinWidth"]')),
  });
  await edit();
  await clickAndType(contents, 'input[name="tileMinWidth"]', '550');
  await clickAndType(contents, 'input[name="tileMinHeight"]', '470');
  const constrained = ({paneRect}) => paneRect('chat')?.width >= 549 && paneRect('chat')?.height >= 469;
  await clickButton(contents, 'Apply', undefined, {until: constrained});
  await waitFor(async () => {
    const saved = JSON.parse(await readFile(join(appData(), 'electron-layout.json'), 'utf8')).minimums?.chat;
    return saved?.width === 550 && saved?.height === 470;
  }, () => 'The host did not save the Chat minimum size');
  await resizeBetween(contents, 'chat', pages[2][2], {x: -140, y: 0});
  await resizeBetween(contents, 'chat', 'chat#2', {x: 0, y: -110});
  await expectPage(contents, 'Chat stays above its set minimums after dragging both dividers', constrained);
  await edit();
  await screenshot(contents, 'minimum');
  await clickButton(contents, 'Reset');
  await clickButton(contents, 'Apply');
  await resizeBetween(contents, 'chat', pages[2][2], {x: -100, y: 0});
  await expectPage(contents, 'reset makes Chat resizable again', ({paneRect}) => paneRect('chat')?.width < 540);
}
