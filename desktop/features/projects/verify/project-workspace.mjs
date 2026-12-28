import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {existsSync} from 'node:fs';
import {mkdir, readFile, rename, symlink, writeFile} from 'node:fs/promises';
import {delimiter, dirname, join} from 'node:path';
import {orchard, station, standaloneProjectSmoke, repairedProjectSmoke} from '../../../../tooling/driver/fixtures/codex.mjs';

const alpha = 'Orchard';
const beta = 'Station';
const changed = {orchard: 'orchard-only.txt', station: 'station-only.txt'};
export const projectReplacement = root => join(root, 'orchard-replacement');

export async function seedProjectWorktrees(root, env) {
  const windows = process.platform === 'win32';
  const git = windows ? process.env.PATH.split(delimiter).map(dir => dir.replaceAll('"', '')).filter(Boolean)
    .map(dir => join(dir, 'git.exe')).find(existsSync) : '/usr/bin/git';
  assert.ok(git, 'git.exe not found on PATH');
  if (windows) env.PATH += `;${dirname(git)}`;
  else await symlink(git, join(root, 'bin', 'git'));
  await Promise.all([
    mkdir(join(root, 'standalone')),
    ...Object.entries(changed).map(async ([name, file]) => {
      const cwd = join(root, name);
      const run = (...args) => execFileSync(git, args, {
        cwd, env: {...env, GIT_CONFIG_NOSYSTEM: '1', LC_ALL: 'C'},
      });
      run('init', '--quiet');
      await writeFile(join(cwd, file), `Committed ${name}\n`);
      await writeFile(join(cwd, 'old name.txt'), 'Original\n');
      await writeFile(join(cwd, '.gitignore'), '.smoke-codex-thread\n');
      run('add', file, 'old name.txt', '.gitignore');
      run('-c', 'user.name=Smoke', '-c', 'user.email=smoke@example.invalid', 'commit', '--quiet', '-m', 'Fixture');
      await writeFile(join(cwd, file), `Indexed ${name}\n`);
      await writeFile(join(cwd, 'cargo.bin'), Buffer.from([0, 1]));
      run('add', file, 'cargo.bin');
      run('mv', 'old name.txt', 'new name.txt');
      await writeFile(join(cwd, file), `Changed ${name}\n`);
      await writeFile(join(cwd, 'loose file.txt'), 'Untracked\n');
    }),
  ]);
}

export async function exerciseProjectWorkspace(window, dialog, consent, ui, root, restart) {
  const {chooseByKeyboard, click, type, clickButton, expectPage, focusButtonByKeyboard, hover, press, protocolFrames, screenshot, typeMessage, waitFor} = ui;
  const contents = window.webContents;
  const original = join(root, 'orchard');
  const stationFolder = join(root, 'station');
  const standalone = join(root, 'standalone');
  const replacement = projectReplacement(root);
  let nextFolder;
  dialog.showOpenDialog = async (parent, {title, properties}) => {
    assert.equal(parent, window);
    assert.deepEqual(properties, ['openDirectory']);
    assert.equal(title, nextFolder?.title, 'A project must not use the standalone chooser');
    const folder = nextFolder.folder;
    nextFolder = undefined;
    return {canceled: folder === null, filePaths: folder === null ? [] : [folder]};
  };

  const contextIs = ({visible}, cwd) =>
    [...document.querySelectorAll('[aria-label="Session context"], .composer-project')].some(context =>
      visible(context) && (context.innerText.includes(cwd) || context.getAttribute('aria-description')?.endsWith(cwd)));
  const expectContext = path => expectPage(contents, `working folder ${path}`, contextIs, path);
  const editor = ({composer}) => composer;
  const submit = entry => press(contents, 'Enter', {in: editor,
    until: ({hasMessage}, reply) => hasMessage(reply), untilArgs: [entry.reply]});
  const send = async entry => {
    await click(contents, 'the ready chat composer', ({composer, harness, ready}) =>
      ready(harness) && composer);
    await typeMessage(contents, entry.prompt);
    await submit(entry);
  };
  const rowAction = async (kind, label, action, options) => {
    await focusButtonByKeyboard(contents, label, 'nav');
    const name = `${kind} actions: ${label}`;
    const toggle = await expectPage(contents, 'inline or overflow row actions', ({button, nav, point}, name, action) => {
      if (point(button(action, nav))) return 'open';
      return point(button(name, nav)) && 'closed';
    }, name, action);
    if (toggle === 'closed') await clickButton(contents, name, 'nav', {
      until: ({button, nav, ready}, action) => ready(button(action, nav)), untilArgs: [action],
    });
    await clickButton(contents, action, 'nav', options);
  };
  const selectChat = async (entry, group) => {
    if (group !== 'Recents') {
      if (await expectPage(contents, `the ${group} project group`, ({button, nav}, name) =>
        button(name, nav)?.getAttribute('aria-expanded'), group) === 'false') {
        await chooseByKeyboard(contents, group, 'nav', {until: ({button, nav}, name) =>
          button(name, nav)?.getAttribute('aria-expanded') === 'true'});
      }
      await expectPage(contents, `the expanded ${group} project group`, ({button, nav}, name) =>
        button(name, nav)?.getAttribute('aria-expanded') === 'true', group);
    }
    await expectPage(contents, `the ${entry.prompt} chat in ${group}`, ({button, nav, ready}, title, group) =>
      ready(button(title, nav?.querySelector(`section[aria-label="${group}"]`) ?? null)), entry.prompt, group);
    await chooseByKeyboard(contents, entry.prompt, 'nav', {until: ({button, nav}, title, group) =>
      button(title, nav?.querySelector(`section[aria-label="${group}"]`) ?? null)?.getAttribute('aria-current') === 'true',
    untilArgs: [entry.prompt, group]});
  };
  const fileView = (label, options) => click(contents, label + ' in Files', ({paneFor}, label) =>
    [...paneFor('files').querySelectorAll('[role="tab"]')].find(tab => tab.innerText.trim() === label), {...options, args: [label]});
  const toolsShow = ({visible}, correct, wrong, diff = false) => {
    const panel = document.querySelector(`[aria-label="${diff ? 'Changed files' : 'Project folder'}"]`);
    return visible(panel) && panel.innerText.includes(correct) && !panel.innerText.includes(wrong);
  };
  const tools = (correct, wrong, diff = false) => expectPage(contents, `${correct} but not ${wrong} in ${diff ? 'Diff' : 'Files'}`,
    toolsShow, correct, wrong, diff);
  const recordedStarts = async () => (await protocolFrames(root)).filter(frame => frame.method === 'thread/start').map(frame => frame.params.cwd);

  if (!restart) {
    window.setContentSize(720, 800);
    await expectPage(contents, 'first-run project picker and compact navigation', ({button, main, ready}) =>
      ready(button('Sessions', main)) && button('Projects', main)?.innerText.trim() === 'No project' &&
      !main.querySelector('.session-context') && !button('Start session', main));
    const create = async (name, folder, entry, scope) => {
      nextFolder = {title: 'Choose a project folder', folder};
      await chooseByKeyboard(contents, 'New project', scope, {until: (_, name) => {
        const input = document.querySelector('dialog[open][aria-label="New project"] input');
        return input && document.activeElement === input && input.value === name.toLowerCase() &&
          input.selectionStart === 0 && input.selectionEnd === input.value.length;
      }, untilArgs: [name]});
      const field = () => document.querySelector('dialog[open][aria-label="New project"] input');
      await type(contents, 'the suggested project name', field, name, {until: (_, name) =>
        document.querySelector('dialog[open][aria-label="New project"] input')?.value === name, untilArgs: [name]});
      const created = ({composer, projectDialog, projectPicker}) => !projectDialog && !projectPicker &&
        !document.querySelector('dialog[open][aria-label="New project"]') && document.activeElement === composer;
      if (scope === 'main') await press(contents, 'Enter', {in: field, until: created});
      else await clickButton(contents, 'Create project', null, {until: created});
      await expectContext(folder);
      await send(entry);
    };
    await create(alpha, original, orchard, 'main');
    window.setContentSize(1280, 800);
    await expectPage(contents, 'a single Projects button in the navigation header', ({nav, button, ready}) => {
      const header = nav?.querySelector('.sidebar-top');
      return header && ready(button('Manage projects', header)) && !button('New project', header);
    });
    await hover(contents, 'the Projects heading', ({button, nav}) => button('Projects', nav), {
      until: ({button, nav}) => {
        const toggle = button('Projects', nav);
        const row = toggle.closest('.sidebar-project-actions');
        return toggle.matches(':hover') && toggle.offsetWidth < row.offsetWidth / 2 &&
          [row, toggle].every(element => getComputedStyle(element).backgroundColor === 'rgba(0, 0, 0, 0)');
      },
    });
    await clickButton(contents, 'Projects', 'nav', {until: ({nav, button, ready}) =>
      button('Projects', nav)?.getAttribute('aria-expanded') === 'false' &&
      !nav.querySelector('.project-group') && ready(button('New project', nav.querySelector('.sidebar-project-actions')))});
    await clickButton(contents, 'Projects', 'nav', {until: ({nav, button}) =>
      button('Projects', nav)?.getAttribute('aria-expanded') === 'true' && !!nav.querySelector('.project-group')});
    await clickButton(contents, 'Projects', 'main', {until: ({projectDialog, projectPicker, visible}) =>
      visible(projectPicker) && !projectDialog});
    await screenshot(contents, 'project-picker');
    await create(beta, stationFolder, station, 'projectPicker');

    await clickButton(contents, 'New session', 'nav');
    nextFolder = {title: 'Choose a working folder for this chat', folder: standalone};
    await send(standaloneProjectSmoke);
    assert.deepEqual(await recordedStarts(), [original, stationFolder, standalone]);
    const stationSnapshot = () => Promise.all(['.git/index', changed.station, 'new name.txt', 'cargo.bin', 'loose file.txt']
      .map(file => readFile(join(stationFolder, file))));
    const before = await stationSnapshot();
    await selectChat(station, beta);
    await clickButton(contents, 'Session actions', 'main',
      {until: () => [...document.querySelectorAll('[role="menuitem"]')].some(item => item.innerText === 'Rename')});
    await screenshot(contents, 'session-title');
    await click(contents, 'rename from the session actions menu', () =>
      [...document.querySelectorAll('[role="menuitem"]')].find(item => item.innerText === 'Rename'),
      {until: () => !!document.querySelector('dialog[open][aria-label="Rename session"]')});
    await clickButton(contents, 'Cancel', null, {until: () => !document.querySelector('dialog[open][aria-label="Rename session"]')});
    await clickButton(contents, 'Arrange layout', {pane: 'chat'});
    await clickButton(contents, 'Split horizontally', 'menu');
    await clickButton(contents, 'View', 'menu');
    await clickButton(contents, 'Files', 'menu', {until: toolsShow, untilArgs: [changed.station, changed.orchard]});
    await selectChat(orchard, alpha);
    await tools(changed.orchard, changed.station);
    await expectContext(original);

    await fileView('Diff', {until: toolsShow, untilArgs: [changed.orchard, changed.station, true]});
    await selectChat(station, beta);
    await tools(changed.station, changed.orchard, true);
    await expectContext(stationFolder);
    await expectPage(contents, 'separate index and worktree comparisons, rename, binary and untracked paths', () => {
      const group = label => document.querySelector(`[aria-label="Changed files"] [aria-label="${label}"]`)?.textContent ?? '';
      const staged = group('Staged'), unstaged = group('Unstaged');
      return staged.includes('Committed station') && staged.includes('Indexed station') && !staged.includes('Changed station') &&
        staged.includes('Renamed: old name.txt → new name.txt') && staged.includes('Binary file') &&
        unstaged.includes('Indexed station') && unstaged.includes('Changed station') && !unstaged.includes('Committed station') &&
        group('Untracked').includes('loose file.txt');
    });
    await screenshot(contents, 'project-workspace-diff');
    assert.deepEqual(await stationSnapshot(), before);
    const metadata = join(stationFolder, '.git');
    const saved = join(root, 'station-metadata');
    await rename(metadata, saved);
    await clickButton(contents, 'Refresh diff', null, {until: ({paneFor}) =>
      paneFor('files')?.innerText.includes('not a Git repository')});
    await rename(saved, metadata);
    const git = (...args) => execFileSync('git', args, {cwd: stationFolder,
      env: {...process.env, GIT_CONFIG_NOSYSTEM: '1'}});
    git('add', changed.station, 'loose file.txt');
    git('-c', 'user.name=Smoke', '-c', 'user.email=smoke@example.invalid', 'commit', '--quiet', '-m', 'Clean fixture');
    await clickButton(contents, 'Refresh diff', null, {until: ({paneFor}) =>
      paneFor('files')?.innerText.includes('Working tree is clean.')});

    await fileView('Browse', {until: toolsShow, untilArgs: [changed.station, changed.orchard]});
    await fileView('Diff', {until: ({paneFor}) => paneFor('files')?.innerText.includes('Working tree is clean.')});
    const renamed = join(stationFolder, 'after-switch.txt');
    const originalFile = join(stationFolder, changed.station);
    await rename(originalFile, renamed);
    await fileView('Browse', {until: toolsShow, untilArgs: ['after-switch.txt', changed.station]});
    await fileView('Diff', {until: ({paneFor}) => paneFor('files')?.innerText.includes('after-switch.txt')});
    await rename(renamed, originalFile);
    await fileView('Browse', {until: toolsShow, untilArgs: [changed.station, 'after-switch.txt']});
    await fileView('Diff', {until: ({paneFor}) => paneFor('files')?.innerText.includes('Working tree is clean.')});

    await selectChat(standaloneProjectSmoke, 'Recents');
    await expectContext(standalone);
    await expectPage(contents, 'Diff no longer shows the previous project for a standalone recent', ({paneFor, visible}) => {
      const diff = paneFor('files');
      return visible(diff) && /registered|not available/i.test(diff.innerText) && !diff.querySelector('[aria-label="Changed files"]');
    });
    await fileView('Browse', {until: ({paneFor, visible}) => {
      const files = paneFor('files');
      return visible(files) && /registered|not available/i.test(files.innerText) && !files.querySelector('[aria-label="Project folder"]');
    }});
    await selectChat(station, beta);
    await tools(changed.station, changed.orchard);
    const move = destination => ui.dragTo(contents, 'the Station session',
      ({button, nav}, title) => button(title, nav),
      ({button, nav}, _, name) => name === 'Recents' ? nav.querySelector('[aria-label="Recents"] .rail-caption') : button(name, nav), {
        args: [station.prompt, destination],
        beforeDrop: async (point, start) => {
          await expectPage(contents, 'one solid row anchored at the grab point', (_, title, point, start) => {
            const pills = document.querySelectorAll('.session-drag-pill');
            const source = document.querySelector('[data-session-dragging] .row-label');
            if (pills.length !== 1 || !source || getComputedStyle(source).visibility !== 'hidden') return false;
            const pill = pills[0];
            if (!pill || pill.textContent !== title || !document.querySelector('[data-drop-target]')) return false;
            const original = source.closest('.session-entry').getBoundingClientRect();
            const box = pill.getBoundingClientRect();
            const css = getComputedStyle(pill);
            return css.pointerEvents === 'none' && css.visibility === 'visible' && css.opacity === '1' &&
              css.backgroundColor !== 'rgba(0, 0, 0, 0)' && parseFloat(css.borderRadius) > 0 &&
              Math.abs(box.width - original.width) < 1 && Math.abs(box.height - original.height) < 1 &&
              Math.abs(box.left - original.left - (point.x - start.x)) < 1 &&
              Math.abs(box.top - original.top - (point.y - start.y)) < 1;
          }, station.prompt, point, start);
          if (destination === alpha) await screenshot(contents, 'session-drag');
        },
        until: ({button, nav}, title, name) => button(title, nav.querySelector(`section[aria-label="${name}"]`))
          ?.getAttribute('aria-current') === 'true' && !nav.querySelector('[data-moving]') && !document.querySelector('.session-drag-pill'),
      });
    await expectPage(contents, 'a session using pointer movement without native drag or a move button', ({button, nav}, title) =>
      button(title, nav)?.draggable === false && !button(`Move to project: ${title}`, nav), station.prompt);
    await move('Recents');
    await move(alpha);
    await expectPage(contents, 'Files refuses the moved chat’s mismatched cwd', ({paneFor}) =>
      paneFor('files')?.innerText.includes('Project folder is unavailable') && !paneFor('files').querySelector('[aria-label="Project folder"]'));
    await fileView('Diff', {until: ({paneFor}) =>
      paneFor('files')?.innerText.includes('no longer matches') && !paneFor('files').querySelector('[aria-label="Changed files"]')});
    await move(beta);
    await expectPage(contents, 'original clean checkout after moving back', ({paneFor}) =>
      paneFor('files')?.innerText.includes('Working tree is clean.'));
    await fileView('Browse', {until: toolsShow, untilArgs: [changed.station, changed.orchard]});
    return;
  }

  await selectChat(station, beta);
  await rowAction('Project', alpha, `New session in project: ${alpha}`, {until: contextIs, untilArgs: [original]});
  await click(contents, 'the composer for the unavailable project', editor);
  const {prompt} = repairedProjectSmoke;
  await typeMessage(contents, prompt, {until: ({button, composer, ready}) =>
    document.activeElement === composer && ready(button('Send'))});

  const assertDraft = repaired => expectPage(contents, 'the retained draft and the result of the missing-folder prompt',
    ({composer, button, ready}, text, result) =>
      composer?.value === text && document.activeElement === composer && ready(button('Send')) &&
      composer?.closest('.composer-area')?.innerText.includes(result),
    prompt, repaired ? 'Review the new folder' : 'Your message remains in the draft');
  for (const [response, folder] of [[0, undefined], [1, null], [1, replacement]]) {
    if (response) nextFolder = {title: 'Choose a replacement project folder', folder};
    const i = consent.arm();
    await press(contents, 'Enter', {in: editor});
    const warning = await waitFor(() => consent.prompts[i], () => 'The missing configured folder did not prompt for repair');
    assert.equal(warning.options.title, 'Project folder unavailable');
    assert.ok(warning.options.message.includes(alpha));
    assert.ok(warning.options.detail.includes(original));
    assert.deepEqual(warning.options.buttons, ['Cancel', 'Choose replacement…']);
    warning.respond(response);
    if (response) await waitFor(() => nextFolder === undefined, () => 'Replacement folder picker did not open');
    if (folder === replacement) await expectContext(replacement);
    await assertDraft(folder === replacement);
    assert.deepEqual(await recordedStarts(), [original, stationFolder, standalone], 'Cancel or repair must not start a process');
  }
  await screenshot(contents, 'project-workspace-repair');
  await submit(repairedProjectSmoke);
  await expectContext(replacement);
  assert.deepEqual(await recordedStarts(), [original, stationFolder, standalone, replacement]);
  await fileView('Diff', {until: toolsShow, untilArgs: [changed.orchard, changed.station, true]});
  await fileView('Browse', {until: toolsShow, untilArgs: [changed.orchard, changed.station]});
  await selectChat(orchard, alpha);
  await expectContext(original);
  await expectPage(contents, 'the old chat does not acquire the replacement Files root', ({paneFor}) =>
    !!paneFor('files')?.querySelector('[role="alert"]') && !paneFor('files')?.querySelector('[aria-label="Project folder"]'));
  await fileView('Diff', {until: ({paneFor}) =>
    !!paneFor('files')?.querySelector('[role="alert"]') && !paneFor('files')?.querySelector('[aria-label="Changed files"]')});
}
