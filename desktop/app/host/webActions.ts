import type {BrowserWindow} from 'electron';
import {browserActions, type DesktopHandle} from './api';
import type {IpcRegistry} from '../composition/ipc';
import {MAIN_WINDOW_MIN_SIZE, type WindowPlacementController} from './window-placement';
import {extensionHosts} from '../../features/extensions/host/wiring';
import {jamExtension} from '../../features/jam/host/wiring';

const bundledExtensions = [jamExtension];
export const hosts = extensionHosts(bundledExtensions);
export type ExtensionNative = Parameters<typeof hosts.register>[1];

interface DecisionNative {
  answer(dataDir: string, id: string, decision: string, values: string[], reason: string, local: boolean): Promise<void>;
}

interface Effects {
  notify(change: 'workspace' | 'harnesses'): void;
  placement(): Pick<WindowPlacementController, 'prepareProfileSwitch' | 'completeProfileSwitch' | 'syncProfileSlug' | 'deleteProfile'> | undefined;
}

export function webActions(native: DecisionNative, dataDir: string, window: () => BrowserWindow,
  {requests}: IpcRegistry, effects: Effects) {
  return {
    ...browserActions(window, () => effects.placement()?.prepareProfileSwitch(), (change, result, key) => {
      if (change === 'workspace' || change === 'switchProfile') effects.notify('workspace');
      if (change === 'harnesses') effects.notify('harnesses');
      if (change === 'switchProfile' || change === 'snapshotProfile') {
        const active = (result as {activeSlug?: unknown} | null | undefined)?.activeSlug;
        if (change === 'switchProfile') effects.placement()?.completeProfileSwitch(active, MAIN_WINDOW_MIN_SIZE);
        else effects.placement()?.syncProfileSlug(active, MAIN_WINDOW_MIN_SIZE);
      } else if (change === 'deleteProfile') effects.placement()?.deleteProfile(key);
    }),
    registerAnswer(handle: DesktopHandle) {
      handle(requests.answer, (_, ...args) => native.answer(dataDir, ...args, true),
        {web: (_client, ...args) => native.answer(dataDir, ...args, false)});
    },
  };
}
