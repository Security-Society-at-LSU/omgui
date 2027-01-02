import {useRef, type KeyboardEvent, type ReactNode} from 'react';
import {HStack, Text, VStack} from '@astryxdesign/core';
import {builtinKind, type LayoutState, type Pane, type Split, type Tile, type Tree} from '../shared/api';
import {parseUserTileInstance} from '../../user-tiles/shared/api';
import {adjacentPaneInDirection} from './model';
import type {PaneDirection} from './draftLayout';
import {tileMetadata} from './catalog';

const arrows: Record<string, PaneDirection> = {
  ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down',
};

const interactive = 'button, a, input, select, textarea, [role="button"], [role="slider"], [role="switch"], [role="textbox"], [role="combobox"], [role="tab"], [role="option"], [role="menuitem"], [contenteditable]';

export function tileTitle(tile: Tile, titles?: ReadonlyMap<string, string>): string {
  const kind = builtinKind(tile);
  if (kind) return tile === kind ? tileMetadata(kind).title : tileMetadata(kind).title + ' ' + String(tile).slice(kind.length + 1);
  const user = parseUserTileInstance(tile);
  return user ? titles?.get(user.definitionId) ?? user.definitionId : String(tile);
}

export type LayoutPreviewProps = {
  layout: LayoutState;
  selected: string | null;
  onSelect: (pane: string) => void;
  renderTile: (tile: Tile, pane: Pane) => ReactNode;
  label: string;
  titles?: ReadonlyMap<string, string>;
};

export function LayoutPreview({layout, selected, onSelect, renderTile, label, titles}: LayoutPreviewProps) {
  const strips = useRef(new Map<string, HTMLElement | null>());

  function focusPane(id: string) {
    strips.current.get(id)?.focus();
  }

  function paneKey(event: KeyboardEvent<HTMLElement>, pane: Pane) {
    const direction = arrows[event.key];
    if (direction) {
      const target = adjacentPaneInDirection(layout.root, pane.id, direction);
      if (!target) return;
      event.preventDefault();
      onSelect(target);
      focusPane(target);
      return;
    }
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      onSelect(pane.id);
    }
  }

  function renderPane(pane: Pane): ReactNode {
    const isSelected = selected === pane.id;
    return <VStack key={pane.id} as="section" className="layout-preview-pane" data-selected={isSelected || undefined}
      aria-label={tileTitle(pane.active, titles) + ' pane'} gap={0}
      onClick={event => {
        const target = event.target as Element;
        if (target.closest(interactive) || target.closest('.astryx-clickable-card, .astryx-selectable-card')) return;
        onSelect(pane.id);
      }}>
      <HStack ref={element => { strips.current.set(pane.id, element); }} className="layout-preview-strip"
        role="button" tabIndex={0} aria-pressed={isSelected} aria-label={tileTitle(pane.active, titles) + ' pane'}
        gap={1} vAlign="center" wrap="wrap"
        onClick={event => { event.stopPropagation(); onSelect(pane.id); }}
        onKeyDown={event => paneKey(event, pane)}>
        {pane.tabs.map(tile => {
          const active = tile === pane.active;
          return <Text key={tile} type="supporting" weight={active ? 'semibold' : undefined}
            color={active ? undefined : 'secondary'} data-active={active || undefined}>{tileTitle(tile, titles)}</Text>;
        })}
      </HStack>
      <VStack className="layout-preview-body">
        {renderTile(pane.active, pane)}
      </VStack>
    </VStack>;
  }

  function renderSplit(node: Split): ReactNode {
    const Stack = node.axis === 'row' ? HStack : VStack;
    return <Stack key={node.id} className="layout-preview-split" gap={1}>
      <VStack className="layout-preview-chunk" style={{flex: node.ratio + ' 1 0'}}>{renderTree(node.first)}</VStack>
      <VStack className="layout-preview-chunk" style={{flex: 1 - node.ratio + ' 1 0'}}>{renderTree(node.second)}</VStack>
    </Stack>;
  }

  function renderTree(node: Tree): ReactNode {
    return node.type === 'split' ? renderSplit(node) : renderPane(node);
  }

  return <VStack role="group" aria-label={label} className="layout-preview">
    {renderTree(layout.root)}
  </VStack>;
}
