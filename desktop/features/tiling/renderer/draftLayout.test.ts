import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {ProfileLayout} from '../../profiles/shared/api';
import {parseProfileLayout} from '../../profiles/shared/api';
import type {LayoutState, Pane, Split} from '../shared/api';
import {editableLayout, splitRatioOf, splitWith, swapPane} from './draftLayout';
import {sameArrangement} from './arrangement';
import {matchesSavedLayout, profileLayoutForSave, profileLayoutToElectronLayout} from './profileLayout';
import {reducer} from './model';
import {findNode} from '../shared/layout';

function layout(ratio = 0.4): LayoutState {
  return {
    root: {
      type: 'split', id: 'split-1', axis: 'row', ratio,
      first: {type: 'pane', id: 'pane-1', tabs: ['files'], active: 'files'},
      second: {type: 'pane', id: 'pane-2', tabs: ['chat', 'terminal'], active: 'chat'},
    },
    focus: 'pane-1', locked: false, maximized: null,
  };
}

function profile(ratio = 0.4, extra?: Partial<ProfileLayout>): ProfileLayout {
  return parseProfileLayout({
    main: {split: 'row', ratio, a: {tabs: ['files'], active: 0}, b: {tabs: ['chat', 'terminal'], active: 0}},
    hidden: [], windows: [], ...extra,
  });
}

test('editableLayout unlocks and restores a maximized layout without mutating it', () => {
  const source: LayoutState = {...layout(), locked: true, maximized: 'pane-2'};
  const editable = editableLayout(source);
  assert.equal(editable.locked, false);
  assert.equal(editable.maximized, null);
  assert.equal(editable.root, source.root);
  assert.equal(editable.focus, source.focus);
  assert.equal(source.locked, true);
  assert.equal(source.maximized, 'pane-2');
});

test('sameArrangement compares splits, ratios within tolerance, tab order and hidden panes', () => {
  assert.equal(sameArrangement(profile(), profile()), true);
  assert.equal(sameArrangement(profile(0.4), profile(0.40000001)), true);
  assert.equal(sameArrangement(profile(0.4), profile(0.5)), false);
  assert.equal(sameArrangement(profile(0.4), profile(0.4002)), false);
  const swapped = sameArrangement(profile(), profile(0.4, {
    main: {split: 'row', ratio: 0.4, a: {tabs: ['files'], active: 0}, b: {tabs: ['terminal', 'chat'], active: 1}},
  }));
  assert.equal(swapped, false, 'tab order and active tab mismatch');
  const reordered = sameArrangement(profile(), parseProfileLayout({
    main: {split: 'row', ratio: 0.4, a: {tabs: ['files'], active: 0}, b: {tabs: ['terminal', 'chat'], active: 0}},
    hidden: [], windows: [],
  }));
  assert.equal(reordered, false);
  const reversed = sameArrangement(profile(), parseProfileLayout({
    main: {split: 'row', ratio: 0.4, a: {tabs: ['chat', 'terminal'], active: 0}, b: {tabs: ['files'], active: 0}},
    hidden: [], windows: [],
  }));
  assert.equal(reversed, false);
});

test('sameArrangement ignores the active tab of a pane and detached windows', () => {
  const base = profile();
  assert.equal(sameArrangement(base, parseProfileLayout({
    main: {split: 'row', ratio: 0.4, a: {tabs: ['files'], active: 0}, b: {tabs: ['chat', 'terminal'], active: 1}},
    hidden: [], windows: [],
  })), true);
  assert.equal(sameArrangement(base, {...base, windows: [{tab: 'files', width: 800, height: 600}]}), true);
});

test('sameArrangement ignores a workspace manager tab that only the live side has', () => {
  const saved = profile();
  const base = parseProfileLayout({
    main: {split: 'row', ratio: 0.4, a: {tabs: ['files'], active: 0}, b: {tabs: ['chat'], active: 0}},
    hidden: [], windows: [],
  });
  const withManager = parseProfileLayout({
    main: {
      split: 'row', ratio: 0.4,
      a: {tabs: ['files'], active: 0},
      b: {split: 'column', ratio: 0.5, a: {tabs: ['chat'], active: 0}, b: {tabs: ['profiles'], active: 0}},
    },
    hidden: [], windows: [],
  });
  assert.equal(sameArrangement(base, withManager), true, 'a workspace manager pane collapses away');
  assert.equal(sameArrangement(withManager, base), true, 'and the comparison is symmetric');
  assert.equal(sameArrangement(parseProfileLayout({
    main: {split: 'row', ratio: 0.4, a: {tabs: ['files'], active: 0}, b: {tabs: ['chat', 'terminal'], active: 0}},
    hidden: [], windows: [],
  }), saved), true);
  const live = parseProfileLayout({
    main: {
      split: 'row', ratio: 0.4,
      a: {tabs: ['files', 'profiles'], active: 1},
      b: {tabs: ['chat', 'terminal'], active: 0},
    },
    hidden: [], windows: [],
  });
  assert.equal(sameArrangement(saved, live), true, 'a manager tab inside an existing pane is ignored');
  const withCopy = parseProfileLayout({
    main: {
      split: 'row', ratio: 0.4,
      a: {tabs: ['files', 'profiles#2'], active: 1},
      b: {tabs: ['chat', 'terminal', 'profiles'], active: 2},
    },
    hidden: [], windows: [],
  });
  assert.equal(sameArrangement(saved, withCopy), true, 'profiles#N tabs are ignored in any pane');
  const onlyManager = parseProfileLayout({main: {tabs: ['profiles'], active: 0}, hidden: [], windows: []});
  assert.equal(sameArrangement(profile(0.4, {main: {tabs: ['files'], active: 0}}), onlyManager), false);
});

test('sameArrangement compares hidden panes while ignoring a workspace manager tab inside them', () => {
  const base = profile();
  const hidden: Partial<ProfileLayout> = {hidden: [{
    tabs: ['sidebar', 'profiles'], active: 1, beside: 'files', besideEnd: null, axis: 'row', after: true, ratio: 0.3,
  }]};
  const withHidden = profile(0.4, hidden);
  assert.equal(sameArrangement(base, withHidden), false);
  const trimmed = profile(0.4, {hidden: [{
    tabs: ['sidebar'], active: 0, beside: 'files', besideEnd: null, axis: 'row', after: true, ratio: 0.3,
  }]});
  assert.equal(sameArrangement(withHidden, trimmed), true);
  const moved = profile(0.4, {hidden: [{
    tabs: ['sidebar'], active: 0, beside: 'files', besideEnd: null, axis: 'row', after: false, ratio: 0.3,
  }]});
  assert.equal(sameArrangement(trimmed, moved), false);
  const managerOnly = profile(0.4, {hidden: [{
    tabs: ['profiles'], active: 0, beside: 'files', besideEnd: null, axis: 'row', after: true, ratio: 0.5,
  }]});
  assert.equal(sameArrangement(base, managerOnly), true);
});

test('swapPane exchanges a pane with its neighbour and leaves edge panes alone', () => {
  const state = layout();
  const swapped = swapPane(state, 'pane-1', 'right');
  assert.notEqual(swapped, state);
  assert.equal(swapped.root.type, 'split');
  const root = swapped.root as Split;
  assert.equal(root.first.id, 'pane-2');
  assert.equal(root.second.id, 'pane-1');
  assert.equal(swapped.focus, 'pane-1');
  assert.equal((root.first as Pane).tabs[0], 'chat');
  assert.equal(swapPane(state, 'pane-1', 'left'), state);
  assert.equal(swapPane(state, 'pane-2', 'right'), state);
  assert.equal(swapPane(state, 'pane-1', 'up'), state);
  const single: LayoutState = {...state, root: {type: 'pane', id: 'pane-1', tabs: ['chat'], active: 'chat'}};
  assert.equal(swapPane(single, 'pane-1', 'right'), single);
});

test('splitRatioOf reports the parent split and the share of the queried side', () => {
  const state = layout(0.25);
  assert.deepEqual(splitRatioOf(state, 'pane-1'), {split: 'split-1', axis: 'row', ratio: 0.25});
  assert.deepEqual(splitRatioOf(state, 'pane-2'), {split: 'split-1', axis: 'row', ratio: 0.75});
  assert.equal(splitRatioOf(state, 'pane-9'), null);
  const root = state.root as Split;
  const nested: LayoutState = {
    ...state,
    root: {
      type: 'split', id: 'split-2', axis: 'column', ratio: 0.6,
      first: {type: 'pane', id: 'pane-3', tabs: ['sidebar'], active: 'sidebar'},
      second: root.first,
    },
  };
  assert.deepEqual(splitRatioOf(nested, 'pane-3'), {split: 'split-2', axis: 'column', ratio: 0.6});
  assert.deepEqual(splitRatioOf(nested, 'pane-1'), {split: 'split-2', axis: 'column', ratio: 0.4});
  assert.equal(splitRatioOf({...state, root: {type: 'pane', id: 'pane-1', tabs: ['chat'], active: 'chat'}}, 'pane-1'), null);
});

test('splitWith adds a tile beside the pane in the requested zone', () => {
  const state = layout();
  const next = splitWith(state, 'pane-1', 'right', 'terminal');
  assert.notEqual(next, state);
  const parent = splitRatioOf(next, 'pane-1');
  assert.ok(parent, 'pane-1 gained a parent split');
  const added = findNode(next.root, parent.split);
  assert.equal(added?.type, 'split');
  if (added?.type !== 'split') return;
  assert.equal(added.axis, 'row');
  assert.equal(added.first.id, 'pane-1');
  assert.equal(added.second.type, 'pane');
  assert.deepEqual(added.second.type === 'pane' ? added.second.tabs : [], ['terminal']);
  assert.equal(next.focus, added.second.id);
  const below = splitWith(state, 'pane-1', 'bottom', 'sidebar');
  const column = splitRatioOf(below, 'pane-1');
  assert.equal(column?.axis, 'column');
  assert.equal(column?.ratio, 0.5);
  const above = splitWith(state, 'pane-1', 'top', 'agents');
  const top = splitRatioOf(above, 'pane-1');
  assert.equal(top?.ratio, 0.5);
  const topSplit = top ? findNode(above.root, top.split) : undefined;
  assert.equal(topSplit?.type === 'split' && topSplit.first.type === 'pane' ? topSplit.first.tabs[0] : undefined, 'agents');
  const unchanged = splitWith({...state, root: {type: 'pane', id: 'pane-1', tabs: ['files'], active: 'files'}}, 'pane-1', 'right', 'files');
  assert.deepEqual(unchanged.root, {type: 'pane', id: 'pane-1', tabs: ['files'], active: 'files'});
});

test('choosing another tab to show counts as an edit only when asked to compare it', () => {
  const saved = profileLayoutForSave(layout(), parseProfileLayout({main: {tabs: ['chat'], active: 0}, hidden: [], windows: []}));
  const shown = reducer(layout(), {type: 'select', pane: 'pane-2', tile: 'terminal'});
  assert.equal(matchesSavedLayout(shown, saved, false), true);
  assert.equal(matchesSavedLayout(shown, saved, true), false);
  assert.equal(matchesSavedLayout(layout(), saved, true), true);
});

test('tabs this version cannot show survive a layout save and never look like an edit', () => {
  const saved = parseProfileLayout({
    main: {split: 'row', ratio: 0.4, a: {tabs: ['files'], active: 0}, b: {tabs: ['future.view', 'chat'], active: 1}},
    hidden: [], windows: [{tab: 'terminal', width: 800, height: 600}],
  });
  const opened = profileLayoutToElectronLayout(saved);
  assert.equal(matchesSavedLayout(opened, saved, true), true);
  const split = opened.root as Split;
  const resized = reducer(opened, {type: 'resize', split: split.id, ratio: 0.6});
  assert.equal(matchesSavedLayout(resized, saved, true), false);
  const next = profileLayoutForSave(resized, saved);
  assert.deepEqual(next.main, {split: 'row', ratio: 0.6,
    a: {tabs: ['files', 'future.view'], active: 0}, b: {tabs: ['chat', 'terminal'], active: 0}});
});
