import {useState} from 'react';
import {Button, Heading, HStack, List, ListItem, Selector, Slider, Text, VStack} from '@astryxdesign/core';
import {
  builtinTiles, isCoreTile, MAX_LAYOUT_TILES, type HiddenPane, type LayoutState, type Pane, type Tile, type Tree,
} from '../shared/api';
import {extensionRegistry} from '../../extensions/shared/api';
import {findNode, MAX_RATIO, MIN_RATIO} from '../shared/layout';
import {adjacentPaneInDirection, reducer} from './model';
import {editableLayout, splitRatioOf, splitWith, swapPane, type PaneDirection, type SplitZone} from './draftLayout';
import {layoutTemplates, TemplateCard, type LayoutTemplate} from './LayoutTemplates';
import {tileTitle} from './LayoutPreview';
import {profileLayoutToElectronLayout} from './profileLayout';
import {tileMetadata} from './catalog';

const splitZones: readonly {zone: SplitZone; label: string}[] = [
  {zone: 'left', label: 'Split left'}, {zone: 'right', label: 'Split right'},
  {zone: 'top', label: 'Split above'}, {zone: 'bottom', label: 'Split below'},
];
const swapDirections: readonly {direction: PaneDirection; label: string}[] = [
  {direction: 'left', label: 'Swap left'}, {direction: 'right', label: 'Swap right'},
  {direction: 'up', label: 'Swap up'}, {direction: 'down', label: 'Swap down'},
];

function panesIn(tree: Tree, found: Pane[] = []): Pane[] {
  if (tree.type === 'pane') found.push(tree);
  else {
    panesIn(tree.first, found);
    panesIn(tree.second, found);
  }
  return found;
}

function placedTiles(layout: LayoutState): Set<Tile> {
  const placed = new Set<Tile>();
  for (const pane of [...panesIn(layout.root), ...(layout.hidden ?? [])]) for (const tile of pane.tabs) placed.add(tile);
  return placed;
}

function focusOf(layout: LayoutState): string | null {
  const panes = panesIn(layout.root);
  return panes.find(pane => pane.id === layout.focus)?.id ?? panes[0]?.id ?? null;
}

function paneById(layout: LayoutState, pane: string | null): Pane | undefined {
  return pane === null ? undefined : panesIn(layout.root).find(item => item.id === pane);
}

function templateLayout(template: LayoutTemplate): LayoutState {
  return editableLayout(profileLayoutToElectronLayout({main: template.main, hidden: [], windows: []}));
}

export type LayoutInspectorProps = {
  layout: LayoutState;
  selected: string | null;
  onSelect: (pane: string | null) => void;
  onChange: (layout: LayoutState) => void;
  onUseCurrent: () => void;
  titles?: ReadonlyMap<string, string>;
  isDisabled?: boolean;
};

export function LayoutInspector({layout, selected, onSelect, onChange, onUseCurrent, titles, isDisabled = false}: LayoutInspectorProps) {
  const [tileChoice, setTileChoice] = useState('');
  const [splitChoice, setSplitChoice] = useState('');
  const panes = panesIn(layout.root);
  const pane = paneById(layout, selected);
  const hidden = layout.hidden ?? [];
  const placed = placedTiles(layout);
  const available = builtinTiles().filter(kind => kind !== 'blank' && !placed.has(kind) &&
    (isCoreTile(kind) || extensionRegistry.isEnabled(extensionRegistry.tile(kind)!.owner)));
  const tile = available.find(kind => kind === tileChoice) ?? available[0];
  const splitTile = available.find(kind => kind === splitChoice) ?? available[0];
  const options = available.map(kind => ({value: kind, label: tileMetadata(kind).title}));
  const selectedPane = pane?.id ?? null;

  function commit(next: LayoutState) {
    if (next !== layout) onChange(next);
    if (selectedPane !== null && !paneById(next, selectedPane)) onSelect(focusOf(next));
  }

  function resizeShare(paneId: string, percent: number) {
    const share = splitRatioOf(layout, paneId);
    if (!share) return;
    const parent = findNode(layout.root, share.split);
    if (parent?.type !== 'split') return;
    const ratio = (parent.first.id === paneId ? percent : 100 - percent) / 100;
    commit(reducer(layout, {type: 'resize', split: share.split, ratio}));
  }

  function moveTab(paneState: Pane, index: number, later: boolean) {
    const tab = paneState.tabs[index];
    const before = later ? paneState.tabs[index + 2] : paneState.tabs[index - 1];
    commit(reducer(layout, {type: 'move', tile: tab, pane: paneState.id, zone: 'center', before}));
  }

  function removePane(paneState: Pane) {
    let next = layout;
    for (const tab of paneState.tabs) next = reducer(next, {type: 'close', tile: tab});
    commit(next);
  }

  function showHidden(entry: HiddenPane) {
    commit(reducer(layout, {type: 'restore', pane: entry.id}));
  }

  const share = selectedPane === null ? null : splitRatioOf(layout, selectedPane);
  const dockedTabs = panes.reduce((count, item) => count + item.tabs.length, 0);
  const singlePane = panes.length <= 1;
  const canSplit = available.length > 0 && placed.size < MAX_LAYOUT_TILES;

  return <VStack gap={3}>
    {pane && selectedPane ? <VStack gap={3}>
      <Heading level={4}>Pane</Heading>
      <List aria-label="Pane tabs" edge="flush" density="compact">
        {pane.tabs.map((tab, index) => {
          const active = tab === pane.active;
          const actions = {size: 'sm', variant: 'ghost'} as const;
          return <ListItem key={tab}
            label={<Text weight={active ? 'semibold' : undefined}>{tileTitle(tab, titles)}{active && pane.tabs.length > 1 ? ' (showing)' : ''}</Text>}
            description={<HStack gap={1} wrap="wrap">
              {pane.tabs.length > 1 && <>
                <Button {...actions} label="Show" isDisabled={isDisabled || active}
                  onClick={() => commit(reducer(layout, {type: 'select', pane: pane.id, tile: tab}))} />
                <Button {...actions} label="Move earlier" isDisabled={isDisabled || index === 0}
                  onClick={() => moveTab(pane, index, false)} />
                <Button {...actions} label="Move later" isDisabled={isDisabled || index === pane.tabs.length - 1}
                  onClick={() => moveTab(pane, index, true)} />
              </>}
              {dockedTabs > 1 && <Button {...actions} label="Remove" isDisabled={isDisabled}
                onClick={() => commit(reducer(layout, {type: 'close', tile: tab}))} />}
            </HStack>} />;
        })}
      </List>
      {available.length > 0 ? <HStack gap={2} vAlign="end" wrap="wrap">
        <Selector label="Add tile" size="sm" value={tile} options={options} width="12rem"
          isDisabled={isDisabled} onChange={value => { if (value) setTileChoice(value); }} />
        <Button label="Add" size="sm" isDisabled={isDisabled || !tile || placed.size >= MAX_LAYOUT_TILES}
          onClick={() => { if (tile) commit(reducer(layout, {type: 'open', pane: pane.id, tile})); }} />
      </HStack> : <Text type="supporting">Every tile is already in the layout.</Text>}
      <VStack gap={1}>
        <Text type="label">Split</Text>
        {canSplit ? <>
          <Selector label="Split tile" size="sm" value={splitTile} options={options} width="12rem"
            isDisabled={isDisabled} onChange={value => { if (value) setSplitChoice(value); }} />
          <HStack gap={1} wrap="wrap" role="group" aria-label="Split">
            {splitZones.map(item => <Button key={item.zone} label={item.label} size="sm"
              isDisabled={isDisabled || !splitTile}
              onClick={() => { if (splitTile) commit(splitWith(layout, pane.id, item.zone, splitTile)); }} />)}
          </HStack>
        </> : <Text type="supporting">Splitting needs a tile that is not in the layout.</Text>}
      </VStack>
      <VStack gap={1}>
        <Text type="label">Swap with</Text>
        <HStack gap={1} wrap="wrap" role="group" aria-label="Swap with">
          {swapDirections.map(item => <Button key={item.direction} label={item.label} size="sm"
            isDisabled={isDisabled || !adjacentPaneInDirection(layout.root, pane.id, item.direction)}
            onClick={() => commit(swapPane(layout, pane.id, item.direction))} />)}
        </HStack>
      </VStack>
      {share && <Slider label="Size" width="100%" min={Math.round(MIN_RATIO * 100)} max={Math.round(MAX_RATIO * 100)}
        step={1} value={Math.round(share.ratio * 100)} formatValue={value => value + '%'} valueDisplay="text"
        isDisabled={isDisabled} onChange={(value: number) => resizeShare(pane.id, value)} />}
      <HStack gap={2} wrap="wrap">
        <Button label="Hide pane" size="sm" isDisabled={isDisabled || singlePane}
          onClick={() => commit(reducer(layout, {type: 'hide', pane: pane.id}))} />
        {!singlePane && <Button label="Remove pane" size="sm" variant="ghost" isDisabled={isDisabled}
          onClick={() => removePane(pane)} />}
      </HStack>
    </VStack> : <Text type="supporting">Select a pane in the preview to edit its tabs, split, size and position.</Text>}
    <HStack gap={2} vAlign="center" wrap="wrap">
      <Button label="Use current arrangement" size="sm" isDisabled={isDisabled} onClick={onUseCurrent} />
    </HStack>
    <VStack gap={2}>
      <Heading level={4}>Templates</Heading>
      <HStack gap={2} wrap="wrap">
        {layoutTemplates.map(template => <VStack key={template.name} style={{flex: '1 1 8rem'}}>
          <TemplateCard template={template} isDisabled={isDisabled} onChoose={() => commit(templateLayout(template))} />
        </VStack>)}
      </HStack>
    </VStack>
    {hidden.length > 0 && <VStack gap={1}>
      <Heading level={4}>Hidden panes</Heading>
      <List aria-label="Hidden panes" edge="flush" density="compact">
        {hidden.map(entry => <ListItem key={entry.id}
          label={entry.tabs.map(tab => tileTitle(tab, titles)).join(', ') || 'Empty pane'}
          endContent={<Button label="Show" size="sm" isDisabled={isDisabled} onClick={() => showHidden(entry)} />} />)}
      </List>
    </VStack>}
  </VStack>;
}
