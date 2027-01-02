import assert from 'node:assert/strict';
import test from 'node:test';
import type {BrowserWindow, Rectangle} from 'electron';
import {browserActions, type DesktopHandle} from '../../../app/host/api';
import {themeRequests, type ThemeSnapshot} from '../shared/api';
import {registerTheme, type ThemeNative, type ThemeScreen} from './theme';

type Handler = (window: BrowserWindow, ...args: unknown[]) => Promise<unknown>;

function snapshotWithSizes(values: Record<string, string>, sources: Record<string, string>): ThemeSnapshot {
  return {
    schemaVersion: 1,
    revision: '1',
    active: 'custom',
    profileName: 'Default',
    target: {profileSlug: 'default', revision: '0123456789abcdef', systemDark: false},
    variant: 'dark',
    choices: [],
    values: {'color.ground': '#111111', 'color.side': '#111111', 'color.text': '#eeeeee', ...values},
    recipes: {},
    sources,
    overrides: {},
    notices: [],
    assets: [],
  };
}

function fakeWindow(options: {
  width?: number;
  height?: number;
  minWidth?: number;
  minHeight?: number;
  maximized?: boolean;
} = {}) {
  let width = options.width ?? 1440;
  let height = options.height ?? 900;
  let minWidth = options.minWidth ?? 360;
  let minHeight = options.minHeight ?? 280;
  const maximized = options.maximized ?? false;
  const sizeCalls: Array<[number, number]> = [];
  const minCalls: Array<[number, number]> = [];
  const win = {
    isDestroyed: () => false,
    isMaximized: () => maximized,
    getBounds: (): Rectangle => ({x: 0, y: 0, width, height}),
    getSize: (): [number, number] => [width, height],
    getMinimumSize: (): [number, number] => [minWidth, minHeight],
    setMinimumSize: (w: number, h: number) => {
      minWidth = w;
      minHeight = h;
      minCalls.push([w, h]);
    },
    setSize: (w: number, h: number) => {
      width = w;
      height = h;
      sizeCalls.push([w, h]);
    },
    setBackgroundColor: () => {},
    setOpacity: () => {},
    setBackgroundMaterial: () => {},
    getNativeWindowHandle: () => Buffer.alloc(8),
    setTitleBarOverlay: () => {},
    once: () => win,
  };
  return {window: win as unknown as BrowserWindow, sizeCalls, minCalls, currentSize: () => [width, height] as const};
}

function setupThemeHost(snapshot: ThemeSnapshot, workArea = {width: 1920, height: 1040}) {
  const handlers = new Map<string, Handler>();
  const handle: DesktopHandle = (request, run) => {
    handlers.set(request.channel, async (sender, ...args) => run(sender, ...request.parse(args)));
  };
  const native: ThemeNative = {
    themeRead: async () => JSON.stringify(snapshot),
    themePreview: async () => assert.fail('only a draft previews'),
    themeEdit: async () => {},
    themeWindowCaption: () => {},
  };
  const screen: ThemeScreen = {
    getDisplayMatching: () => ({workAreaSize: workArea}),
  };
  const attach = registerTheme(handle, native, '/data', screen);
  const readTheme = (sender: BrowserWindow) => handlers.get('omgui:themeRead')!(sender, true);
  return {attach, readTheme};
}

test('a theme edit from a browser is saved and refreshes the workspace', async () => {
  const saved: unknown[] = [];
  const effects: unknown[] = [];
  const actions = browserActions(() => ({}) as BrowserWindow, () => assert.fail('theme edits do not switch profiles'), change => {effects.push(change);});
  registerTheme(actions.share, {
    themeRead: async () => assert.fail('an edit must not read'),
    themePreview: async () => assert.fail('an edit must not preview'),
    themeEdit: async (dir, edit) => {saved.push(dir, JSON.parse(edit));},
    themeWindowCaption: () => {},
  }, '/data');
  const edit = {target: {profileSlug: 'default', revision: '0123456789abcdef', systemDark: false}, command: {kind: 'plain', value: true}};
  await actions.invoke({}, themeRequests.themeEdit.channel, [edit]);
  assert.deepEqual(saved, ['/data', edit]);
  assert.deepEqual(effects, ['workspace']);
});

test('a draft preview never repaints the window, and only draft edits are accepted', async () => {
  const snapshot = snapshotWithSizes({'window.opacity': '0.5'}, {'window.opacity': 'Custom'});
  const handlers = new Map<string, Handler>();
  const previewed: unknown[] = [];
  registerTheme((request, run) => {
    handlers.set(request.channel, async (sender, ...args) => run(sender, ...request.parse(args)));
  }, {
    themeRead: async () => assert.fail('a preview must not read'),
    themeEdit: async () => assert.fail('a preview must not edit'),
    themePreview: async (dir, draft) => { previewed.push(dir, JSON.parse(draft)); return JSON.stringify(snapshot); },
    themeWindowCaption: () => assert.fail('a preview must not change the caption'),
  }, '/data');
  const main = fakeWindow({width: 1440, height: 900});
  const preview = handlers.get(themeRequests.themePreview.channel)!;
  const target = {profileSlug: 'default', revision: '0123456789abcdef', systemDark: false};
  const draft = {target, commands: [{kind: 'select', id: 'dark'}, {kind: 'override', key: 'color.accent', value: null}]};
  assert.deepEqual(await preview(main.window, draft), snapshot);
  assert.deepEqual(previewed, ['/data', draft]);
  assert.deepEqual(main.sizeCalls, []);
  await assert.rejects(async () => preview(main.window, {target, commands: [{kind: 'delete', id: 'paper'}]}), /cannot be changed from a draft/);
  await assert.rejects(async () => preview(main.window, {target, commands: 'all'}), /Invalid theme draft/);
});

test('applies first-run theme sizing when no saved placement exists', async () => {
  const snapshot = snapshotWithSizes(
    {'layout.main.width': '1180', 'layout.main.height': '760', 'layout.detach.width': '820', 'layout.detach.height': '640'},
    {'layout.main.width': 'Custom', 'layout.main.height': 'Custom', 'layout.detach.width': 'Custom', 'layout.detach.height': 'Custom'},
  );
  const {attach, readTheme} = setupThemeHost(snapshot);
  const main = fakeWindow({width: 1440, height: 900});
  const detached = fakeWindow({width: 620, height: 600});

  attach(main.window, false, {hasSavedPlacement: false});
  await readTheme(main.window);
  assert.deepEqual(main.sizeCalls, [[1180, 760]]);

  attach(detached.window, true, {hasSavedPlacement: false});
  assert.deepEqual(detached.sizeCalls, [[820, 640]]);
});

test('preserves saved placement and maximized windows without applying theme sizing over them', async () => {
  const snapshot = snapshotWithSizes(
    {'layout.main.width': '1180', 'layout.main.height': '760', 'layout.detach.width': '820', 'layout.detach.height': '640'},
    {'layout.main.width': 'Custom', 'layout.main.height': 'Custom', 'layout.detach.width': 'Custom', 'layout.detach.height': 'Custom'},
  );
  const {attach, readTheme} = setupThemeHost(snapshot);
  const savedMain = fakeWindow({width: 980, height: 700});
  const savedDetached = fakeWindow({width: 540, height: 480});
  const maximizedMain = fakeWindow({width: 1920, height: 1040, maximized: true});
  let userModifiedBeforeRead = false;
  const modifiedBeforeRead = fakeWindow({width: 1050, height: 730});

  attach(savedMain.window, false, {hasSavedPlacement: true});
  attach(maximizedMain.window, false, {hasSavedPlacement: false});
  attach(modifiedBeforeRead.window, false, {hasSavedPlacement: () => userModifiedBeforeRead});
  userModifiedBeforeRead = true;

  await readTheme(savedMain.window);
  assert.deepEqual(savedMain.sizeCalls, []);
  assert.deepEqual(savedMain.currentSize(), [980, 700]);
  assert.deepEqual(maximizedMain.sizeCalls, []);
  assert.deepEqual(modifiedBeforeRead.sizeCalls, []);

  attach(savedDetached.window, true, {hasSavedPlacement: () => true});
  assert.deepEqual(savedDetached.sizeCalls, []);
  assert.deepEqual(savedDetached.currentSize(), [540, 480]);
});
