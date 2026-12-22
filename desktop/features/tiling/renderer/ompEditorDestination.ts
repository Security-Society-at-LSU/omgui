import {findNode} from '../shared/layout';
import type {BuiltinInstance, LayoutState, Pane, Tree} from '../shared/api';
import {reducer} from './model';

function contentPane(tree: Tree): Pane | undefined {
  if (tree.type === 'pane') return tree.active === 'sidebar' ? undefined : tree;
  const first = contentPane(tree.first);
  if (first?.active === 'chat') return first;
  const second = contentPane(tree.second);
  return second?.active === 'chat' ? second : first ?? second;
}

export function ompEditorDestination(layout: LayoutState | undefined, compact: boolean, detached: boolean, tile: BuiltinInstance = 'screen.models'):
  {pane?: string} | {error: string} {
  const name = tile === 'screen.models' ? 'the OMP editor' : 'Workspace manager';
  if (detached) return {};
  if (compact) return {error: `Widen the workspace window to open ${name}.`};
  if (!layout) return {error: `Wait for the layout to load, then open ${name} again.`};
  const focused = findNode(layout.root, layout.focus);
  const pane = focused?.type === 'pane' && focused.active === 'sidebar' ? contentPane(layout.root)?.id : undefined;
  const next = reducer(layout, {type: 'open', tile, pane});
  const destination = findNode(next.root, next.focus);
  if (destination?.type === 'pane' && destination.active === tile) return {pane};
  return {error: layout.locked
    ? `Unlock the layout from Arrange layout to open ${name}.`
    : `Close a tile to make room for ${name}.`};
}
