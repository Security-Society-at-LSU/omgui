import {requestsFor, type Request} from '../../../app/shared/request';
import {applyExtensionStates, EXTENSIONS_CHANGED, extensionRegistry, frameActionOwner, type ExtensionManifest, type ExtensionSettingsApi} from './api';
import type {Combined} from '../../../app/shared/features';

interface SharedExtension {
  manifest: ExtensionManifest;
  requests: Record<string, Request<unknown[]>>;
}

export function registerBundledExtensions<T extends SharedExtension>(extensions: readonly T[], coreTiles: readonly string[]) {
  const requests: SharedExtension['requests'] = Object.create(null);
  for (const {manifest, requests: channels} of extensions) {
    extensionRegistry.register(manifest, coreTiles);
    for (const [name, request] of Object.entries(channels)) {
      if (Object.hasOwn(requests, name)) throw new Error('Duplicate extension request: ' + name);
      requests[name] = request;
    }
  }
  return requests as Combined<T['requests']>;
}

export function syncExtensionBridge(ipc: {on(channel: string, receive: () => void): unknown}, bridge: ExtensionSettingsApi) {
  ipc.on(EXTENSIONS_CHANGED, () => window.dispatchEvent(new Event(EXTENSIONS_CHANGED)));
  const list = bridge.extensionList;
  let generation = 0;
  bridge.extensionList = async () => {
    const read = ++generation;
    const states = await list();
    if (read === generation) applyExtensionStates(states);
    return states;
  };
}

export const extensionSettingsRequests = requestsFor<ExtensionSettingsApi>()({
  extensionList: [0, () => []],
  extensionChange: [3, ([id, revision, change]) => {
    if (typeof id !== 'string' || !/^[a-z][a-z0-9-]{1,31}$/.test(id) || typeof revision !== 'string' || !revision ||
        (change !== 'enable' && change !== 'disable' && change !== 'approve' && change !== 'revoke')) {
      throw new TypeError('Invalid extension change');
    }
    return [id, revision, change];
  }],
  extensionFrameAction: [3, ([tile, action, payload]) => {
    if (typeof tile !== 'string' || typeof action !== 'string' || typeof payload !== 'string' || payload.length > 65536) {
      throw new TypeError('Invalid frame action');
    }
    frameActionOwner(tile, action);
    JSON.parse(payload);
    return [tile, action, payload];
  }],
}, {activation: {
  extensionChange: 'Changing extensions requires a user gesture.',
  extensionFrameAction: 'Frame actions require a user gesture.',
}});
