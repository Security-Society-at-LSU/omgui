import {jamExtension as shared} from '../shared/wiring';
import {registerJam, type JamNative} from './jam';
import type {HostExtension} from '../../extensions/host/api';

export const jamExtension: HostExtension<JamNative> = {
  id: shared.manifest.id,
  register: registerJam,
};
