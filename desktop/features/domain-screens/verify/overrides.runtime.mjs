import assert from 'node:assert/strict';
import {readFile, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {click, clickAndType, clickButton, expectPage, ready} from '../../../../tooling/driver/ui.mjs';

export async function verify({open, fixture, env}) {
  await fixture('omp', new URL('../../../../tooling/driver/fixtures/omp.mjs', import.meta.url));
  const path = join(env.HOME, 'models.yml');
  await writeFile(path, `providers:
  fixture:
    modelOverrides:
      orchard:
        contextWindow: 32768
        maxTokens: 4096
        cost:
          input: 7
`);
  await open();
  const saved = await readFile(path, 'utf8');
  assert.match(saved, /input: 7/);
  assert.doesNotMatch(saved, /contextWindow|maxTokens|Renamed/);
}

async function exerciseRoleDraft(contents, scope) {
  const selector = `${scope} textarea[placeholder^="e.g. provider/model"]`;
  await clickAndType(contents, selector, 'fixture/orchard');
  await expectPage(contents, 'role selectors stay pinned until discarded', ({button, ready}, selector) => {
    const field = document.querySelector(selector);
    const form = field.form;
    return field.value === 'fixture/orchard' && form.querySelector('select').disabled &&
      !!button('New role', form) && !ready(button('New role', form)) && !button('Refresh', form) &&
      ready(button('Discard role edits', form));
  }, selector);
  await clickButton(contents, 'Discard role edits', undefined, {until: ({button, ready}, selector) => {
    const field = document.querySelector(selector);
    return field?.value === '' && ready(field.form.querySelector('select')) && ready(button('New role', field.form));
  }, untilArgs: [selector]});
}

export async function run({window}) {
  const contents = await ready(window);
  await expectPage(contents, 'OMP selected', ({harness, ready}) => ready(harness) && /omp/i.test(harness.innerText));
  await clickButton(contents, 'Configs', 'nav');
  const configs = 'dialog[open][aria-label="Configs"]';
  await exerciseRoleDraft(contents, configs);
  await clickButton(contents, 'New role');
  await clickAndType(contents, `${configs} input[placeholder="e.g. reviewer"]`, 'reviewer');
  await expectPage(contents, 'a new role requires explicit cancellation', ({button}, scope) =>
    !!button('Cancel new role') && !button('Refresh', document.querySelector(scope)), configs);
  await clickButton(contents, 'Cancel new role', undefined, {until: ({button}, scope) =>
    !!button('Refresh', document.querySelector(scope)), untilArgs: [configs]});
  await clickButton(contents, 'Open OMP editor');
  await exerciseRoleDraft(contents, '[aria-label="OMP editor"]');
  await click(contents, 'Model overrides', () =>
    [...document.querySelectorAll('summary')].find(element => element.innerText.startsWith('Model overrides')));
  await clickButton(contents, 'Add override');
  await clickAndType(contents, 'input[placeholder="Choose or enter provider/model"]', 'fixture/orchard');
  await clickAndType(contents, 'form:has(input[placeholder="Choose or enter provider/model"]) input[placeholder="Default"]', 'Renamed');
  await expectPage(contents, 'Add cannot replace an existing override', ({button, ready}) =>
    !!button('Save override') && !ready(button('Save override')) && ready(button('Edit existing override')));
  await clickButton(contents, 'Edit existing override');
  await clickButton(contents, 'Save override', undefined, {until: ({button}) => !!button('Add override')});
  const settings = await contents.executeJavaScript('window.omgui.modelsSettings()');
  assert.deepEqual(settings.overrides.find(item => item.selector === 'fixture/orchard')?.fields,
    {name: 'Renamed', contextWindow: 32768, maxTokens: 4096});
  await clickButton(contents, 'Edit fixture/orchard');
  await clickButton(contents, 'Remove override', undefined, {until: () =>
    document.body.innerText.includes('Only editable fields were removed.')});
  await clickButton(contents, 'Edit fixture/orchard');
  await expectPage(contents, 'unsupported fields survive and cannot be removed here', ({button, ready}) =>
    document.body.innerText.includes('This override has no editable fields.') &&
    !!button('Remove override') && !ready(button('Remove override')));
}
