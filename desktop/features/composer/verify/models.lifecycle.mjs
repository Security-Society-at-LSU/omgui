import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {addon, appData} from '../../../../tooling/driver/isolation.mjs';
import {ready, tileUI, focusButtonByKeyboard, chooseFromPicker} from '../../../../tooling/driver/ui.mjs';
import {exerciseComposer} from './composer.mjs';

export function before({nativeTheme}) {
  nativeTheme.themeSource = process.argv.includes('--dark') ? 'dark' : 'light';
}

export async function verify({fixture, open, env, root}) {
  await fixture('omp', new URL('./composer.mjs', import.meta.url));
  const agent = join(root, 'omp-agent');
  env.PI_CODING_AGENT_DIR = agent;
  const plugins = join(env.HOME, '.omp', 'plugins');
  await mkdir(plugins, {recursive: true});
  await writeFile(join(plugins, 'installed_plugins.json'), JSON.stringify({version: 2, plugins: {
    'review@team': [{scope: 'user', enabled: true}], 'docs@team': [{scope: 'user', enabled: false}],
  }}));
  const orchardFolder = join(root, 'orchard');
  const projectConfig = join(orchardFolder, '.omp');
  await Promise.all([mkdir(agent), mkdir(projectConfig)]);
  await Promise.all([
    writeFile(join(agent, 'config.yml'), 'modelRoles:\n  default: example/reasoner:low\n  plan: example/reasoner:medium\n  code: sample/code\n  review: sample/review\n  fast: sample/fast\n  research: sample/research\n'),
    writeFile(join(projectConfig, 'config.yml'), 'modelRoles:\n  default: example/reasoner:high\n  smol: example/plain\n'),
  ]);
  const native = addon();
  const data = appData(env);
  try {
    await native.createProject(data, 'Orchard', orchardFolder, '');
  } finally {
    await native.shutdown(data);
  }
  const switches = ['--force-device-scale-factor=1.25'];
  await open({switches});
  await open({switches, flags: ['--composer-restart'], timeout: 20_000});
}

export async function run({window, electron: {dialog}}) {
  dialog.showOpenDialog = async () => { throw new Error('The registered project should not need a new folder'); };
  await ready(window);
  let pluginReview;
  dialog.showMessageBox = async (_parent, options) => {
    pluginReview = options.detail;
    return {response: 0};
  };
  return exerciseComposer(window, {...tileUI, chooseFromPicker, focusButtonByKeyboard, pluginReview: () => pluginReview});
}
