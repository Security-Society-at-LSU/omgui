import assert from 'node:assert/strict';
import {test} from 'node:test';
import {formatShortcut, KEYMAP, paneShortcut, matchCustomShortcut, matchShortcut, zoomDirection, type ShortcutDialog, type ShortcutEvent, type ShortcutTarget} from './keymap';
import {usesCommandModifier} from './platform';

function keyEvent(overrides: Partial<ShortcutEvent> = {}): ShortcutEvent {
  return {
    key: '',
    code: '',
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    altKey: false,
    repeat: false,
    isComposing: false,
    defaultPrevented: false,
    ...overrides,
  };
}

function mockTarget(opts: {
  tagName?: string;
  isContentEditable?: boolean;
  closestMatches?: string[];
  docHasOpenPopover?: boolean;
  docDialogMatches?: string[];
  docRendered?: boolean;
} = {}): ShortcutTarget {
  const closestSet = opts.closestMatches ?? [];
  const docDialogs = opts.docDialogMatches ?? [];
  const rects = opts.docRendered === false ? [] : [{}];
  return {
    tagName: opts.tagName ?? 'DIV',
    isContentEditable: opts.isContentEditable ?? false,
    closest(selector: string) {
      return closestSet.some(token => selector.includes(token)) ? {} : null;
    },
    ownerDocument: {
      querySelector(selector: string) {
        return opts.docHasOpenPopover && selector.includes(':popover-open') ? {} : null;
      },
      querySelectorAll(selector: string) {
        return docDialogs.some(token => selector.includes(token)) ? [{getClientRects: () => rects}] : [];
      },
    },
  };
}

test('pane zoom accepts Ctrl plus, equals, minus and keypad keys, including in the input', () => {
  const zoom = (overrides: Partial<ShortcutEvent>) => zoomDirection(keyEvent({
    ctrlKey: true, target: mockTarget({tagName: 'TEXTAREA'}), ...overrides,
  }));
  assert.equal(zoom({key: '+', shiftKey: true}), 1);
  assert.equal(zoom({key: '='}), 1);
  assert.equal(zoom({key: '-'}), -1);
  assert.equal(zoom({key: 'Add', code: 'NumpadAdd'}), 1);
  assert.equal(zoom({key: 'Subtract', code: 'NumpadSubtract'}), -1);
  for (const overrides of [{ctrlKey: false}, {metaKey: true}, {altKey: true}, {defaultPrevented: true}, {isComposing: true}, {keyCode: 229}]) {
    assert.equal(zoom({key: '+', ...overrides}), 0);
  }
  assert.equal(zoomDirection({...keyEvent({key: '+', ctrlKey: true}), getModifierState: () => true}), 0);
});

test('pane zoom can run inside its own dialog but not another overlay', () => {
  const dialog = {getClientRects: () => [{}]};
  const nested = {getClientRects: () => [{}]};
  const event = (targetDialog: ShortcutDialog, popover = false) => keyEvent({key: '+', ctrlKey: true, target: {
    closest: () => targetDialog,
    ownerDocument: {
      querySelectorAll: (selector: string) => selector.includes(':popover-open') ? (popover ? [nested] : []) : [dialog],
    },
  }});
  assert.equal(zoomDirection(event(dialog)), 0);
  assert.equal(zoomDirection(event(dialog), dialog), 1);
  assert.equal(zoomDirection(event(nested), dialog), 0);
  assert.equal(zoomDirection(event(dialog, true), dialog), 0);
});

test('pane commands resolve to the same action for the picker and keyboard', () => {
  for (const [key, focus, split] of [
    ['ArrowUp', 'up', 'top'], ['ArrowDown', 'down', 'bottom'],
    ['ArrowLeft', 'left', 'left'], ['ArrowRight', 'right', 'right'],
  ]) {
    const move = paneShortcut('tile.focus.' + focus);
    const divide = paneShortcut('tile.split.' + focus);
    assert.ok(move && 'focus' in move && move.focus === focus);
    assert.ok(divide && 'split' in divide && divide.split === split);
    assert.equal(matchShortcut(keyEvent({key, ctrlKey: true, altKey: true}), {platform: 'Linux'}), move);
    assert.equal(matchShortcut(keyEvent({key, metaKey: true}), {platform: 'MacIntel'}), divide);
  }
  assert.equal(paneShortcut('sidebar.toggle'), undefined);
});

test('KEYMAP entries have unique IDs, non-empty labels, and unique key chords', () => {
  const ids = new Set<string>();
  const chords = new Set<string>();
  for (const entry of KEYMAP) {
    assert.ok(!ids.has(entry.id), `duplicate shortcut id ${entry.id}`);
    ids.add(entry.id);
    assert.ok(entry.label.trim().length > 0, `empty label for ${entry.id}`);
    const chordKey = `${[...entry.keys.modifiers].sort().join('+')}+${entry.keys.key}`;
    assert.ok(!chords.has(chordKey), `duplicate key chord ${chordKey}`);
    chords.add(chordKey);
  }
});

test('usesCommandModifier and formatShortcut use platform-appropriate modifiers and labels', () => {
  for (const platform of ['MacIntel', 'MacPPC', 'Mac68K', 'Macintosh', 'macOS', 'darwin']) {
    assert.equal(usesCommandModifier(platform), true, platform);
  }
  for (const platform of ['Win32', 'Linux x86_64', 'Linux armv8l', '']) {
    assert.equal(usesCommandModifier(platform), false, platform);
  }

  const byId = new Map(KEYMAP.map(entry => [entry.id, entry]));
  assert.equal(formatShortcut(byId.get('session.new')!.keys, 'Win32'), 'Ctrl+N');
  assert.equal(formatShortcut(byId.get('session.new')!.keys, 'MacIntel'), '⌘N');
  assert.equal(formatShortcut(byId.get('input.focus')!.keys, 'Linux x86_64'), 'Ctrl+L');
  assert.equal(formatShortcut(byId.get('input.focus')!.keys, 'MacIntel'), '⌘L');
  assert.equal(formatShortcut(byId.get('layout.lock.toggle')!.keys, 'Linux x86_64'), 'Ctrl+Shift+L');
  assert.equal(formatShortcut(byId.get('layout.lock.toggle')!.keys, 'MacIntel'), '⇧⌘L');
  assert.equal(formatShortcut(byId.get('session.next')!.keys, 'Win32'), 'Ctrl+Tab');
  assert.equal(formatShortcut(byId.get('session.next')!.keys, 'MacIntel'), '⌃⇥');
  assert.equal(formatShortcut(byId.get('session.previous')!.keys, 'MacIntel'), '⌃⇧⇥');
  assert.equal(formatShortcut(byId.get('tile.focus.left')!.keys, 'Win32'), 'Ctrl+Alt+Left');
  assert.equal(formatShortcut(byId.get('tile.focus.left')!.keys, 'MacIntel'), '⌃⌥←');
  assert.equal(formatShortcut(byId.get('keymap.show')!.keys, 'Win32'), 'Ctrl+/');
  assert.equal(formatShortcut(byId.get('keymap.show')!.keys, 'MacIntel'), '⌘/');
});

test('matchShortcut resolves primary, ctrl, and ctrl+alt bindings across platforms', () => {
  assert.equal(matchShortcut(keyEvent({key: 'n', code: 'KeyN', ctrlKey: true}), {platform: 'Win32'})?.id, 'session.new');
  assert.equal(matchShortcut(keyEvent({key: 'n', code: 'KeyN', metaKey: true}), {platform: 'Win32'}), null);
  assert.equal(matchShortcut(keyEvent({key: 'n', code: 'KeyN', metaKey: true}), {platform: 'MacIntel'})?.id, 'session.new');
  assert.equal(matchShortcut(keyEvent({key: 'n', code: 'KeyN', ctrlKey: true}), {platform: 'MacIntel'}), null);

  assert.equal(matchShortcut(keyEvent({key: 'Tab', code: 'Tab', ctrlKey: true}), {platform: 'MacIntel'})?.id, 'session.next');
  assert.equal(matchShortcut(keyEvent({key: 'Tab', code: 'Tab', metaKey: true}), {platform: 'MacIntel'}), null);
  assert.equal(
    matchShortcut(keyEvent({key: 'Tab', code: 'Tab', ctrlKey: true, shiftKey: true}), {platform: 'MacIntel'})?.id,
    'session.previous',
  );

  assert.equal(
    matchShortcut(keyEvent({key: 'ArrowRight', code: 'ArrowRight', ctrlKey: true, altKey: true}), {platform: 'MacIntel'})?.id,
    'tile.focus.right',
  );
  assert.equal(
    matchShortcut(keyEvent({key: 'ArrowRight', code: 'ArrowRight', metaKey: true, altKey: true}), {platform: 'MacIntel'}),
    null,
  );

  assert.equal(matchShortcut(keyEvent({key: 'и', code: 'KeyB', ctrlKey: true}), {platform: 'Linux x86_64'})?.id, 'sidebar.toggle');
  assert.equal(matchShortcut(keyEvent({key: 'B', ctrlKey: true}))?.id, 'sidebar.toggle');

  assert.equal(matchShortcut(keyEvent({key: 'PageDown', code: 'PageDown', ctrlKey: true}), {platform: 'Win32'})?.id, 'project.next');
  assert.equal(matchShortcut(keyEvent({key: 'PageUp', code: 'PageUp', metaKey: true}), {platform: 'MacIntel'})?.id, 'project.previous');
  assert.equal(
    matchShortcut(keyEvent({key: 'F', code: 'KeyF', ctrlKey: true, shiftKey: true}), {platform: 'Win32'})?.id,
    'sidebar.search',
  );
  assert.equal(matchShortcut(keyEvent({key: '/', code: 'Slash', metaKey: true}), {platform: 'MacIntel'})?.id, 'keymap.show');
});

test('primary+1 selects the first session from the platform key, any layout, and the search field', () => {
  const search = mockTarget({tagName: 'INPUT'});
  const first = {key: '1', code: 'Digit1', ctrlKey: true, target: search};
  assert.equal(matchShortcut(keyEvent(first), {platform: 'Linux x86_64'})?.id, 'session.first');
  assert.equal(matchShortcut(keyEvent({...first, ctrlKey: false, metaKey: true}), {platform: 'MacIntel'})?.id, 'session.first');
  assert.equal(matchShortcut(keyEvent(first), {platform: 'MacIntel'}), null);
  assert.equal(matchShortcut(keyEvent({...first, key: '&'}), {platform: 'Linux x86_64'})?.id, 'session.first');
  assert.equal(matchShortcut(keyEvent({...first, key: '!', shiftKey: true}), {platform: 'Linux x86_64'}), null);
  assert.equal(matchShortcut(keyEvent({...first, key: '1', altKey: true}), {platform: 'Linux x86_64'}), null);
});

test('a shown popover that is not a modal or picker layer does not block shortcuts', () => {
  const pickerTokens = ['[popover="auto"]', '[role="listbox"]', '[role="menu"]', '.astryx-popover', '.astryx-trigger-menu'];
  function documentWith(picker: string | null): ShortcutTarget {
    return {
      tagName: 'DIV',
      closest: () => null,
      ownerDocument: {
        querySelector: selector => selector.startsWith('[popover]:popover-open') && (
          picker === null ? !selector.includes(':is(') : selector.includes(picker)
        ) ? {} : null,
        querySelectorAll: () => [],
      },
    };
  }
  const chords = [
    {key: 'Tab', code: 'Tab', ctrlKey: true},
    {key: 'F', code: 'KeyF', ctrlKey: true, shiftKey: true},
    {key: 'k', code: 'KeyK', ctrlKey: true},
    {key: '1', code: 'Digit1', ctrlKey: true},
  ];
  for (const chord of chords) {
    assert.ok(matchShortcut(keyEvent({...chord, target: documentWith(null)}), {platform: 'Linux x86_64'}));
    for (const picker of pickerTokens) {
      assert.equal(matchShortcut(keyEvent({...chord, target: documentWith(picker)}), {platform: 'Linux x86_64'}), null);
    }
  }
});

test('only the first-session chord passes the exact compact session picker', () => {
  const sessionPicker: ShortcutDialog = {getClientRects: () => [{}]};
  const otherDialog: ShortcutDialog = {getClientRects: () => [{}]};
  const dialogs = (...open: ShortcutDialog[]) => ({
    querySelectorAll: (selector: string) => selector.includes('dialog[open]') ? open : [],
  });
  const inPicker: ShortcutTarget = {tagName: 'INPUT', closest: () => sessionPicker, ownerDocument: dialogs(sessionPicker)};
  const first = {key: '1', code: 'Digit1', ctrlKey: true};
  const options = {platform: 'Linux x86_64', dialogOpen: true, sessionPicker};

  assert.equal(matchShortcut(keyEvent({...first, target: inPicker}), options)?.id, 'session.first');
  assert.equal(matchShortcut(keyEvent({...first, target: inPicker}), {...options, sessionPicker: undefined}), null);
  for (const chord of [
    {key: 'Tab', code: 'Tab', ctrlKey: true},
    {key: 'F', code: 'KeyF', ctrlKey: true, shiftKey: true},
    {key: 'n', code: 'KeyN', ctrlKey: true},
    {key: 'l', code: 'KeyL', ctrlKey: true},
  ]) {
    assert.equal(matchShortcut(keyEvent({...chord, target: inPicker}), options), null);
  }

  for (const target of [
    {...inPicker, closest: () => otherDialog},
    {...inPicker, closest: (selector: string) => selector.includes(':popover-open') ? {} : null},
    {...inPicker, ownerDocument: dialogs(sessionPicker, otherDialog)},
    {...inPicker, ownerDocument: {...dialogs(sessionPicker), querySelector: (selector: string) => selector.includes(':popover-open') ? {} : null}},
    {...inPicker, closest: () => null},
  ]) {
    assert.equal(matchShortcut(keyEvent({...first, target}), options), null);
  }
});

test('conversation find works from the input without taking the sidebar chord or bypassing a picker', () => {
  const ctrlFind = {key: 'f', code: 'KeyF', ctrlKey: true, target: mockTarget({tagName: 'TEXTAREA'})};
  assert.equal(matchShortcut(keyEvent(ctrlFind), {platform: 'Linux x86_64'})?.id, 'conversation.find');
  assert.equal(matchShortcut(keyEvent({...ctrlFind, ctrlKey: false, metaKey: true}), {platform: 'MacIntel'})?.id, 'conversation.find');
  assert.equal(matchShortcut(keyEvent(ctrlFind), {platform: 'MacIntel'}), null);
  assert.equal(matchShortcut(keyEvent({...ctrlFind, shiftKey: true}))?.id, 'sidebar.search');
  assert.equal(matchShortcut(keyEvent({...ctrlFind, target: mockTarget({docHasOpenPopover: true})})), null);
});

test('Agents and project switching shortcuts work from the input and message log', () => {
  for (const tagName of ['TEXTAREA', 'SECTION']) {
    const target = mockTarget({tagName});
    assert.equal(matchShortcut(keyEvent({key: 'a', code: 'KeyA', altKey: true, target}))?.id, 'panel.agents');
    assert.equal(matchShortcut(keyEvent({key: 'a', code: 'KeyA', altKey: true, ctrlKey: true, target})), null);
    assert.equal(matchShortcut(keyEvent({key: 'PageDown', ctrlKey: true, target}))?.id, 'project.next');
    assert.equal(matchShortcut(keyEvent({key: 'PageUp', ctrlKey: true, target}))?.id, 'project.previous');
  }
  const target = mockTarget({tagName: 'TEXTAREA', docDialogMatches: ['dialog[open]']});
  assert.equal(matchShortcut(keyEvent({key: 'a', code: 'KeyA', altKey: true, target})), null);
});

test('macOS Option+A can open Agents from the message log without blocking å in the input', () => {
  const chord = {key: 'å', code: 'KeyA', altKey: true};
  const options = {platform: 'MacIntel'};
  assert.equal(matchShortcut(keyEvent({...chord, target: mockTarget({tagName: 'TEXTAREA'})}), options), null);
  assert.equal(matchShortcut(keyEvent({...chord, target: mockTarget({tagName: 'SECTION'})}), options)?.id, 'panel.agents');
});

test('input focus is global on the platform primary modifier without taking the layout lock chord', () => {
  const chord = {key: 'l', code: 'KeyL', target: mockTarget({tagName: 'TEXTAREA'})};
  const ctrl = {ctrlKey: true};
  const cmd = {metaKey: true};
  for (const [platform, primary, other] of [
    ['Linux x86_64', ctrl, cmd],
    ['MacIntel', cmd, ctrl],
  ] as const) {
    assert.equal(matchShortcut(keyEvent({...chord, ...primary}), {platform})?.id, 'input.focus');
    assert.equal(matchShortcut(keyEvent({...chord, ...other}), {platform}), null);
    assert.equal(matchShortcut(keyEvent({...chord, ...primary, shiftKey: true}), {platform})?.id, 'layout.lock.toggle');
  }
});

test('layout lock matches across layouts and platforms and rejects wrong modifiers, keys, and ignored states', () => {
  const lock = (overrides: Partial<ShortcutEvent> = {}) => keyEvent({
    key: 'L', code: 'KeyL', shiftKey: true, ...overrides,
  });
  for (const platform of ['Win32', 'Linux x86_64', '']) {
    assert.equal(matchShortcut(lock({ctrlKey: true}), {platform})?.id, 'layout.lock.toggle', `${platform} KeyL/L`);
    assert.equal(matchShortcut(lock({ctrlKey: true, key: 'l'}), {platform})?.id, 'layout.lock.toggle', `${platform} KeyL/l`);
    assert.equal(matchShortcut(lock({ctrlKey: true, code: '', key: 'l'}), {platform})?.id, 'layout.lock.toggle', `${platform} lowercase l`);
    assert.equal(matchShortcut(lock({ctrlKey: true, code: '', key: 'L'}), {platform})?.id, 'layout.lock.toggle', `${platform} uppercase L`);
    assert.equal(matchShortcut(lock({ctrlKey: true, code: 'KeyL', key: 'д'}), {platform})?.id, 'layout.lock.toggle', `${platform} non-Latin KeyL`);
  }
  for (const platform of ['MacIntel', 'Macintosh', 'darwin']) {
    assert.equal(matchShortcut(lock({metaKey: true}), {platform})?.id, 'layout.lock.toggle', `${platform} KeyL/L`);
    assert.equal(matchShortcut(lock({metaKey: true, key: 'l'}), {platform})?.id, 'layout.lock.toggle', `${platform} KeyL/l`);
    assert.equal(matchShortcut(lock({metaKey: true, code: '', key: 'l'}), {platform})?.id, 'layout.lock.toggle', `${platform} lowercase l`);
  }

  for (const [overrides, platform] of [
    [{metaKey: true}, 'Win32'],
    [{metaKey: true}, 'Linux x86_64'],
    [{ctrlKey: true}, 'MacIntel'],
    [{ctrlKey: true, metaKey: true}, 'Win32'],
    [{ctrlKey: true, metaKey: true}, 'MacIntel'],
    [{}, 'Win32'],
    [{}, 'MacIntel'],
    [{ctrlKey: true, altKey: true}, 'Win32'],
    [{metaKey: true, altKey: true}, 'MacIntel'],
    [{ctrlKey: true, repeat: true}, 'Win32'],
    [{ctrlKey: true, isComposing: true}, 'Win32'],
    [{ctrlKey: true, defaultPrevented: true}, 'Win32'],
    [{metaKey: true, repeat: true}, 'MacIntel'],
    [{metaKey: true, isComposing: true}, 'MacIntel'],
    [{metaKey: true, defaultPrevented: true}, 'MacIntel'],
    [{ctrlKey: true, code: 'KeyK', key: 'K'}, 'Win32'],
    [{metaKey: true, code: 'KeyK', key: 'k'}, 'MacIntel'],
    [{ctrlKey: true, code: 'Enter', key: 'Enter'}, 'Win32'],
  ] as const) {
    assert.equal(matchShortcut(lock(overrides), {platform}), null);
  }
});

test('tile dialogs guard local inputs while other tiles keep their built-in and profile shortcuts', () => {
  const local: ShortcutDialog = {closest: selector => selector === 'dialog[open][data-tile-dialog]' ? local : null};
  const nested: ShortcutDialog = {closest: local.closest};
  const global: ShortcutDialog = {};
  const ownerDocument = {
    querySelectorAll: (selector: string) => selector.includes(':popover-open') ? [nested] : [local],
  };
  const other: ShortcutTarget = {ownerDocument};
  const inside: ShortcutTarget = {ownerDocument, closest: () => local};
  const palette = keyEvent({key: 'k', ctrlKey: true, target: other});
  const custom = {...palette, key: 'r'};
  const bindings = [{keys: {key: 'r', modifiers: ['ctrl'] as const}, value: 'review'}];
  assert.equal(matchShortcut(palette)?.id, 'palette.toggle');
  assert.equal(matchCustomShortcut(custom, bindings), 'review');
  assert.equal(matchShortcut({...palette, target: inside}), null);
  assert.equal(matchCustomShortcut({...custom, target: inside}, bindings), null);
  const focus = {...palette, key: 'l', target: inside};
  assert.equal(matchShortcut(focus, {workspacePage: local})?.id, 'input.focus');
  assert.equal(matchShortcut({...focus, target: {...inside, closest: () => nested}}, {workspacePage: local}), null);
  for (const selector of ['dialog[open]', ':popover-open']) {
    const target = {ownerDocument: {querySelectorAll: (query: string) =>
      query.includes(selector) ? [local, global] : [local]}};
    assert.equal(matchShortcut({...palette, target}), null);
    assert.equal(matchCustomShortcut({...custom, target}, bindings), null);
  }
});

test('only input focus can pass the exact Workspace page dialog', () => {
  const workspacePage: ShortcutDialog = {getClientRects: () => [{}]};
  const ownerDocument = {querySelectorAll: (selector: string) => selector.includes(':popover-open') ? [] : [workspacePage]};
  const focusInput = {key: 'l', code: 'KeyL', ctrlKey: true};
  const options = {platform: 'Linux x86_64', workspacePage};
  for (const target of [
    {ownerDocument},
    {ownerDocument, closest: (selector: string) => selector.includes('dialog') ? workspacePage : null},
  ]) {
    const event = keyEvent({...focusInput, target});
    assert.equal(matchShortcut(event, options)?.id, 'input.focus');
    assert.equal(matchShortcut(event, {platform: options.platform}), null);
    assert.equal(matchShortcut(event, {...options, dialogOpen: true}), null);
    assert.equal(matchShortcut(keyEvent({...focusInput, shiftKey: true, target}), options), null);
    assert.equal(matchShortcut(keyEvent({key: 'n', code: 'KeyN', ctrlKey: true, target}), options), null);
  }
});

test('an empty open layer popover does not block the layout or palette shortcuts', () => {
  const layerRoot: ShortcutDialog = {getClientRects: () => []};
  const page = (popovers: readonly ShortcutDialog[]) =>
    ({querySelectorAll: (selector: string) => selector.includes(':popover-open') ? popovers : []});
  const target = (popovers: readonly ShortcutDialog[]): ShortcutTarget => ({tagName: 'SECTION', ownerDocument: page(popovers)});
  const lock = {key: 'l', code: 'KeyL', ctrlKey: true, shiftKey: true};
  const palette = {key: 'k', code: 'KeyK', ctrlKey: true};

  assert.equal(matchShortcut(keyEvent({...lock, target: target([layerRoot])}), {platform: 'Win32'})?.id, 'layout.lock.toggle');
  assert.equal(matchShortcut(keyEvent({...palette, target: target([layerRoot])}), {platform: 'Win32'})?.id, 'palette.toggle');

  const visible: ShortcutDialog = {getClientRects: () => [{}]};
  assert.equal(matchShortcut(keyEvent({...lock, target: target([visible])}), {platform: 'Win32'}), null);
  assert.equal(matchShortcut(keyEvent({...palette, target: target([visible])}), {platform: 'Win32'}), null);
});

test('input focus still respects nested and unrelated dialogs and open popovers', () => {
  const workspacePage: ShortcutDialog = {getClientRects: () => [{}]};
  const otherDialog: ShortcutDialog = {getClientRects: () => [{}]};
  const popover = {};
  const ownerDocument = {querySelectorAll: () => [workspacePage]};
  const focusInput = {key: 'l', code: 'KeyL', ctrlKey: true};
  for (const target of [
    {ownerDocument, closest: (selector: string) => selector.includes('dialog') ? otherDialog : null},
    {ownerDocument: {querySelectorAll: () => [workspacePage, otherDialog]}},
    {ownerDocument, closest: (selector: string) => selector.includes('[popover]:popover-open') ? popover : null},
    {ownerDocument: {...ownerDocument, querySelector: (selector: string) => selector.includes(':popover-open') ? popover : null}},
  ]) {
    assert.equal(matchShortcut(keyEvent({...focusInput, target}), {workspacePage}), null);
  }

  const pageInsideDialog: ShortcutDialog = {
    ...workspacePage,
    parentElement: {closest: (selector: string) => selector.includes('dialog') ? otherDialog : null},
  };
  const pageAsPopover: ShortcutDialog = {
    ...workspacePage,
    matches: selector => selector.includes(':popover-open'),
  };
  for (const page of [pageInsideDialog, pageAsPopover]) {
    const target = {closest: (selector: string) => selector.includes('dialog') ? page : null};
    assert.equal(matchShortcut(keyEvent({...focusInput, target}), {workspacePage: page}), null);
  }
});

test('matchShortcut does not query the DOM or layout for non-shortcut or ignored events', () => {
  const calls: string[] = [];
  const target: ShortcutTarget = {
    closest() {
      calls.push('closest');
      return null;
    },
    ownerDocument: {
      querySelector() {
        calls.push('querySelector');
        return null;
      },
      querySelectorAll() {
        calls.push('querySelectorAll');
        return [{
          getClientRects() {
            calls.push('getClientRects');
            return [];
          },
        }];
      },
    },
  };
  const focusInput = {key: 'l', code: 'KeyL', ctrlKey: true};

  for (const event of [
    {key: 'x', code: 'KeyX'},
    {key: 'n', code: 'KeyN'},
    {key: 'N', code: 'KeyN', shiftKey: true},
    {key: 'z', code: 'KeyZ', ctrlKey: true},
    {key: 'n', code: 'KeyN', ctrlKey: true, altKey: true},
    {key: 'l', code: 'KeyL'},
    {...focusInput, defaultPrevented: true},
    {...focusInput, isComposing: true},
    {...focusInput, keyCode: 229},
    {...focusInput, repeat: true},
  ]) {
    assert.equal(matchShortcut(keyEvent({...event, target})), null);
  }
  assert.deepEqual(calls, []);
});

test('matchShortcut does not inspect editability for a global chord', () => {
  const target: ShortcutTarget = {
    get tagName(): string {
      return assert.fail('global shortcuts should not inspect editability');
    },
  };
  assert.equal(matchShortcut(keyEvent({key: 'n', code: 'KeyN', ctrlKey: true, target}))?.id, 'session.new');
});

test('matchShortcut enforces defaultPrevented, isComposing, repeat, dialog/picker, and reserved keyboard guards', () => {
  const newSession = {key: 'n', code: 'KeyN', ctrlKey: true};
  assert.equal(matchShortcut(keyEvent({...newSession, defaultPrevented: true}), {platform: 'Win32'}), null);
  assert.equal(matchShortcut(keyEvent({...newSession, isComposing: true}), {platform: 'Win32'}), null);
  assert.equal(matchShortcut(keyEvent({...newSession, keyCode: 229}), {platform: 'Win32'}), null);
  assert.equal(matchShortcut(keyEvent({...newSession, repeat: true}), {platform: 'Win32'}), null);

  assert.equal(matchShortcut(keyEvent(newSession), {platform: 'Win32', dialogOpen: true}), null);
  assert.equal(
    matchShortcut(keyEvent({...newSession, target: mockTarget({closestMatches: ['[role="dialog"]']})}), {platform: 'Win32'}),
    null,
  );
  assert.equal(
    matchShortcut(keyEvent({...newSession, target: mockTarget({docDialogMatches: ['dialog[open]']})}), {platform: 'Win32'}),
    null,
  );
  assert.equal(
    matchShortcut(keyEvent({...newSession, target: mockTarget({closestMatches: ['[popover]:popover-open']})}), {platform: 'Win32'}),
    null,
  );
  assert.equal(
    matchShortcut(keyEvent({...newSession, target: mockTarget({docDialogMatches: ['.astryx-popover'], docRendered: false})}), {platform: 'Win32'})?.id,
    'session.new',
  );
  assert.equal(
    matchShortcut(keyEvent({...newSession, target: mockTarget({docDialogMatches: ['.astryx-popover']})}), {platform: 'Win32'}),
    null,
  );

  const splitRight = {key: 'ArrowRight', code: 'ArrowRight', ctrlKey: true};
  assert.equal(matchShortcut(keyEvent({...splitRight, target: mockTarget()}), {platform: 'Win32'})?.id, 'tile.split.right');
  for (const target of [
    mockTarget({tagName: 'INPUT'}),
    mockTarget({tagName: 'TEXTAREA'}),
    mockTarget({tagName: 'SELECT'}),
    mockTarget({isContentEditable: true}),
    mockTarget({closestMatches: ['[contenteditable="true"]']}),
    mockTarget({closestMatches: ['.reserves-keyboard']}),
    mockTarget({closestMatches: ['.xterm']}),
  ]) {
    assert.equal(matchShortcut(keyEvent({...splitRight, target}), {platform: 'Win32'}), null);
    assert.equal(matchShortcut(keyEvent({...newSession, target}), {platform: 'Win32'})?.id, 'session.new');
    assert.equal(
      matchShortcut(keyEvent({key: 'ArrowRight', code: 'ArrowRight', ctrlKey: true, altKey: true, target}), {platform: 'Win32'})?.id,
      'tile.focus.right',
    );
  }
});

test('command palette and tile catalog use the exact primary chords without stealing editing keys', () => {
  const linux = {platform: 'Linux x86_64'};
  const mac = {platform: 'MacIntel'};
  const openPalette = {key: 'k', code: 'KeyK', ctrlKey: true};
  const openCatalog = {key: 'P', code: 'KeyP', ctrlKey: true, shiftKey: true};
  for (const [event, id] of [[openPalette, 'palette.toggle'], [openCatalog, 'panel.catalog']] as const) {
    assert.equal(matchShortcut(keyEvent(event), linux)?.id, id);
    assert.equal(matchShortcut(keyEvent({...event, ctrlKey: false, metaKey: true}), mac)?.id, id);
    assert.equal(matchShortcut(keyEvent(event), mac), null);
    for (const target of [
      mockTarget({tagName: 'TEXTAREA'}),
      mockTarget({isContentEditable: true}),
      mockTarget({closestMatches: ['.xterm']}),
      mockTarget({docDialogMatches: ['dialog[open]']}),
    ]) {
      assert.equal(matchShortcut(keyEvent({...event, target}), linux), null);
    }
  }
  assert.equal(matchShortcut(keyEvent({...openPalette, shiftKey: true}), linux), null);
  assert.equal(matchShortcut(keyEvent({...openCatalog, shiftKey: false}), linux), null);
});

test('the palette chord can close its own search dialog without overriding other dialogs', () => {
  const commandPalette: ShortcutDialog = {};
  const target: ShortcutTarget = {
    tagName: 'INPUT',
    closest: () => commandPalette,
    ownerDocument: {querySelectorAll: (selector: string) => selector.includes(':popover-open') ? [] : [commandPalette]},
  };
  const chord = keyEvent({key: 'k', ctrlKey: true, target});
  assert.equal(matchShortcut(chord, {commandPalette})?.id, 'palette.toggle');
  assert.equal(matchShortcut(chord), null);
  assert.equal(matchShortcut(chord, {commandPalette, dialogOpen: true}), null);
  assert.equal(matchShortcut(keyEvent({key: 'p', ctrlKey: true, shiftKey: true, target}), {commandPalette}), null);
});

test('new project works in the message field and respects modal dialogs', () => {
  for (const [platform, primary] of [['Linux', {ctrlKey: true}], ['MacIntel', {metaKey: true}]] as const) {
    const event = keyEvent({...primary, key: 'N', code: 'KeyN', shiftKey: true, target: mockTarget({tagName: 'TEXTAREA'})});
    assert.equal(matchShortcut(event, {platform})?.id, 'project.create');
    assert.equal(matchShortcut(event, {platform, dialogOpen: true}), null);
    assert.equal(matchShortcut({...event, repeat: true}, {platform}), null);
  }
});
