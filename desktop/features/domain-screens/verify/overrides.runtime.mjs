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

export async function run({window}) {
  const contents = await ready(window);
  await clickButton(contents, 'Add tile', {pane: 'chat'});
  await clickButton(contents, 'Configuration', 'menu');
  await clickButton(contents, 'OMP editor', 'menu');
  await clickButton(contents, 'Model settings', {pane: 'screen.models'});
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
