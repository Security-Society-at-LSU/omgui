import {extensionSettingsRequests, registerBundledExtensions} from '../../features/extensions/shared/wiring';
import {jamExtension} from '../../features/jam/shared/wiring';
import {CORE_TILES} from '../../features/tiling/shared/api';
import {combineRequests} from '../shared/features';

const bundledExtensions = [jamExtension];
export const extensionRequests = combineRequests(extensionSettingsRequests, registerBundledExtensions(bundledExtensions, CORE_TILES));
