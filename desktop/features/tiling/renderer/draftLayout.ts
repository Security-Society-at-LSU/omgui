import type {LayoutState, Split, Tile, Tree} from '../shared/api';
import {adjacentPaneInDirection, reducer} from './model';

export type PaneDirection = 'left' | 'right' | 'up' | 'down';
export type SplitZone = 'left' | 'right' | 'top' | 'bottom';
export type SplitShare = {split: string; axis: Split['axis']; ratio: number};

export function editableLayout(layout: LayoutState): LayoutState {
  return {...layout, locked: false, maximized: null};
}

export function swapPane(layout: LayoutState, pane: string, direction: PaneDirection): LayoutState {
  const target = adjacentPaneInDirection(layout.root, pane, direction);
  return target ? reducer(layout, {type: 'swap', pane, target}) : layout;
}

function findParentSplit(node: Tree, pane: string): {split: Split; first: boolean} | null {
  if (node.type === 'pane') return null;
  if (node.first.id === pane) return {split: node, first: true};
  if (node.second.id === pane) return {split: node, first: false};
  return findParentSplit(node.first, pane) ?? findParentSplit(node.second, pane);
}

export function splitRatioOf(layout: LayoutState, pane: string): SplitShare | null {
  const parent = findParentSplit(layout.root, pane);
  if (!parent) return null;
  return {split: parent.split.id, axis: parent.split.axis, ratio: parent.first ? parent.split.ratio : 1 - parent.split.ratio};
}

export function splitWith(layout: LayoutState, pane: string, zone: SplitZone, tile: Tile): LayoutState {
  return reducer(layout, {type: 'move', tile, pane, zone});
}
