import assert from 'node:assert/strict';
import test from 'node:test';
import {themeRequests} from '../shared/wiring';
import type {ThemeSnapshot} from '../shared/api';
import {windowTheme} from './themeChrome';

const base: ThemeSnapshot = {schemaVersion: 1, revision: '1', active: 'system', profileName: 'Default',
  target: {profileSlug: 'default', revision: '0123456789abcdef', systemDark: false}, variant: 'dark',
  choices: [], values: {}, recipes: {}, sources: {}, overrides: {}, notices: [], assets: []};

test('caption colours use native COLORREF, plain resets backdrop and opacity but not caption colour', () => {
  const snapshot = {...base, values: {'window.caption.bg': '#112244', 'window.backdrop': 'mica-alt', 'window.opacity': '0.75'}};
  const effect = windowTheme(snapshot);
  assert.equal(effect.bg, 0x442211);
  assert.equal(effect.darkCaption, true);
  assert.equal(effect.border, null);
  assert.equal(effect.material, 'tabbed');
  assert.equal(effect.opacity, 0.75);
  const plain = windowTheme({...snapshot, values: {...snapshot.values, 'window.plain': 'true'}});
  assert.equal(plain.material, 'none');
  assert.equal(plain.opacity, 1);
  assert.equal(plain.bg, effect.bg);
  assert.equal(windowTheme(base).darkCaption, false);
});

test('window size overrides do not replace native defaults for unrelated theme edits', () => {
  const theme = windowTheme({...base, values: {'layout.main.width': '1440', 'layout.detach.width': '850'},
    sources: {'layout.main.width': 'Built-in (dark)', 'layout.detach.width': 'Harbor'}});
  assert.equal(theme.mainWidth, undefined);
  assert.equal(theme.detachWidth, 850);
});

test('theme IPC accepts IDs and scoped token edits, never paths or invalid actions', () => {
  const parse = themeRequests.themeEdit.parse;
  const target = base.target!;
  for (const id of ['../x','/themes/x','x.toml']) assert.throws(() => parse([{target, command: {kind:'delete',id}}]));
  assert.throws(() => parse([{target, command: {kind:'override',key:'color',value:'red'}}]));
  assert.throws(() => themeRequests.themeRead.parse(['/tmp/data']));
  const command = {kind: 'override', key: 'style.tile.tab.hover.bg', value: null};
  assert.throws(() => parse([{command}]));
  assert.throws(() => parse([{target: {...target, profileSlug: '../other'}, command}]));
  assert.throws(() => parse([{target: {...target, revision: ''}, command}]));
  assert.deepEqual(parse([{target, command}]), [{target, command}]);
});
