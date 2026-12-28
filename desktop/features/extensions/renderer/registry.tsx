import {useSyncExternalStore, type ComponentType} from 'react';
import {Text} from '@astryxdesign/core/Text';
import {extensionRegistry, type ExtensionRegistry} from '../shared/api';
import type {ExtensionSlotProps} from './api';
import {ExtensionFrame} from './ExtensionFrame';

type SlotComponent = ComponentType<Omit<ExtensionSlotProps, 'slot'>>;
interface RendererExtension {
  id: string;
  tiles?: Record<string, ComponentType<{sessionId: string | null}>>;
  slots?: Record<string, SlotComponent>;
  notices?: Record<string, (text: string) => string>;
}

export function extensionRenderers(extensions: readonly RendererExtension[], registry: ExtensionRegistry = extensionRegistry) {
  const useRevision = () => useSyncExternalStore(registry.subscribe, registry.snapshot, registry.snapshot);
  const slots = new Map<string, SlotComponent>();
  for (const extension of extensions) {
    const manifest = registry.get(extension.id);
    if (!manifest) throw new Error('Unregistered extension: ' + extension.id);
    for (const [role, label] of Object.entries(extension.notices ?? {})) registry.registerNoticeLabel(extension.id, role, label);
    for (const {id} of manifest.contributes.slots ?? []) {
      const component = extension.slots?.[id];
      if (!component) throw new Error('Missing slot renderer: ' + id);
      slots.set(id, component);
    }
  }

  function ExtensionSlot({slot, sessionId, notice, empty}: ExtensionSlotProps) {
    useRevision();
    const items = Array.from(registry.slots(slot));
    if (!items.length) return empty ?? null;
    return items.map(({id}, index) => {
      const Component = slots.get(id);
      return Component && <Component key={id} sessionId={sessionId} notice={notice} empty={index === items.length - 1 ? empty : undefined} />;
    });
  }

  function ExtensionTile({tile, sessionId}: {tile: string; sessionId: string | null}) {
    useRevision();
    const item = registry.tile(tile);
    const owner = item && extensions.find(extension => extension.id === item.owner);
    if (!item || !owner || !registry.isEnabled(owner.id)) return <Text role="status">This extension is disabled.</Text>;
    const {view} = item.tile;
    if (view.kind === 'frame') return <ExtensionFrame tile={tile} registry={registry} />;
    const Component = owner.tiles?.[view.entry];
    if (!Component) throw new Error('Missing tile renderer: ' + tile);
    return <Component sessionId={sessionId} />;
  }
  return {ExtensionSlot, ExtensionTile};
}
