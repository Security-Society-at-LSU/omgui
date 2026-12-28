import type {DesktopHandle} from '../../../app/host/api';
import {registerExtension, type HostExtension} from './api';
import type {Combined} from '../../../app/shared/features';
export {registerExtensionSettings, type ExtensionSettingsNative} from './grants';
export {frameEntry, registerFrameProtocol} from './frames';

export function extensionHosts<T extends HostExtension>(extensions: readonly T[]) {
  type Native = Combined<Parameters<T['register']>[1]>;
  return {
    register(handle: DesktopHandle, native: Native, dataDir: string) {
      for (const extension of extensions as readonly HostExtension<Native>[]) {
        registerExtension(extension, handle, native, dataDir);
      }
    },
  };
}

export {workerBroker} from './broker';
