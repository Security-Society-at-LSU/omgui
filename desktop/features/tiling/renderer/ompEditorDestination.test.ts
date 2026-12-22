import assert from 'node:assert/strict';
import {test} from 'node:test';
import {defaultLayout, MAX_LAYOUT_TILES} from '../shared/layout';
import type {LayoutState} from '../shared/api';
import {reducer} from './model';
import {ompEditorDestination} from './ompEditorDestination';

test('opening from the sidebar prefers Chat and preserves existing OMP editor placement', () => {
  const sidebar = {...defaultLayout(), focus: 'sidebar'};
  assert.deepEqual(ompEditorDestination(sidebar, false, false), {pane: 'chat'});
  const placed = reducer(sidebar, {type: 'open', tile: 'screen.models'});
  const locked = {...reducer(placed, {type: 'select', pane: 'sidebar', tile: 'sidebar'}), locked: true};
  const destination = ompEditorDestination(locked, false, false);
  assert.ok(!('error' in destination));
  assert.equal(reducer(locked, {type: 'open', tile: 'screen.models', pane: destination.pane}).focus, 'sidebar');
  assert.ok('error' in ompEditorDestination({...sidebar, locked: true}, false, false));
});

test('compact mode allows a detached editor, and full layouts can restore a hidden editor', () => {
  const layout: LayoutState = {
    ...defaultLayout(),
    root: {type: 'pane', id: 'chat', active: 'chat', tabs: ['chat',
      ...Array.from({length: MAX_LAYOUT_TILES - 1}, () => `user:example:${crypto.randomUUID()}` as const)]},
  };
  assert.ok('error' in ompEditorDestination(layout, true, false));
  assert.deepEqual(ompEditorDestination(layout, true, true), {});
  assert.ok('error' in ompEditorDestination(layout, false, false));
  if (layout.root.type === 'pane') layout.root.tabs.pop();
  layout.hidden = [{type: 'pane', id: 'editor', active: 'screen.models', tabs: ['screen.models']}];
  assert.ok(!('error' in ompEditorDestination(layout, false, false)));
  assert.ok('error' in ompEditorDestination({...layout, locked: true}, false, false));
});
