import type {DesktopHandle} from '../../../app/host/api';
import type {BrowserWindow} from 'electron';
import {extensionRegistry, type ExtensionManifest, type ExtensionState, type RpcResponse} from '../shared/api';
import type * as Electron from 'electron';

export interface WorkerNative {
  userTileRpc(dataDir: string, instance: string, revision: string, frame: string): Promise<string>;
  userTileAction(dataDir: string, instance: string, revision: string, session: string, cmd: string): Promise<string>;
  retireUserTile(dataDir: string, owner: string): Promise<void>;
}

export type WorkerBroker = (native: WorkerNative, dataDir: string, dialog: Electron.Dialog, closing: () => boolean,
  checkFrame: (window: Electron.BrowserWindow, frame: Electron.WebFrameMain) => void) => {
    rpc(window: Electron.BrowserWindow, instance: string, revision: string, frame: string): Promise<RpcResponse>;
    action(window: Electron.BrowserWindow, owner: string, instance: string, revision: string, session: string, cmd: string): Promise<unknown>;
  };

export interface HostExtension<Native = never> {
  id: string;
  register(handle: DesktopHandle, native: Native, dataDir: string): void;
}

export function registerExtension<Native>(extension: HostExtension<Native>, handle: DesktopHandle, native: Native, dataDir: string) {
  extension.register((request, invoke, policy) => {
    if (typeof policy?.web === 'function') throw new Error('Extension actions must use their guarded handler');
    handle(request, (owner, ...args) => {
      if (!extensionRegistry.isEnabled(extension.id)) throw new Error('Extension disabled: ' + extension.id);
      return invoke(owner, ...args);
    }, policy);
  }, native, dataDir);
}

interface Grants {
  register(manifest: ExtensionManifest, revision: string): Promise<ExtensionState>;
  unregister(id: string): void;
  get(id: string): Promise<ExtensionState>;
  requestGrant(window: BrowserWindow, id: string): Promise<ExtensionState>;
  revoke(id: string): Promise<ExtensionState>;
  subscribe(listener: (state: ExtensionState) => void): () => void;
}

export let grants: Grants;
export function provideGrants(store: Grants) { grants = store; }
