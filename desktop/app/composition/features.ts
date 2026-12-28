import {accountsRequests} from '../../features/accounts/shared/api';
import {extensionRequests} from './extensions';
import {peersRequests} from '../../features/peers/shared/api';
import {remoteShellRequests} from '../../features/remote-shell/shared/api';
import {preferencesRequests} from '../../features/preferences/shared/api';
import {profilesRequests} from '../../features/profiles/shared/api';
import {processManagerRequests} from '../../features/process-manager/shared/api';
import {userTilesRequests} from '../../features/user-tiles/shared/api';
import {filesRequests} from '../../features/files/shared/api';
import {diffRequests} from '../../features/diff/shared/api';
import {terminalRequests} from '../../features/terminal/shared/api';
import {projectsRequests} from '../../features/projects/shared/api';
import {sessionActivityRequests} from '../../features/session-activity/shared/api';
import {sessionControlsRequests} from '../../features/session-controls/shared/wiring';
import {sessionsRequests} from '../../features/sessions/shared/api';
import {surfacesRequests} from '../../features/surfaces/shared/api';
import {updatesRequests} from '../../features/updates/shared/api';
import {usageRequests} from '../../features/usage/shared/api';
import {voiceRequests} from '../../features/voice/shared/api';
import {themeRequests} from '../../features/theme/shared/api';
import {domainScreensRequests} from '../../features/domain-screens/shared/api';
import {toolsRequests} from '../../features/tools/shared/api';
import {combineRequests} from '../shared/features';
import type {ApiFor} from '../shared/request';
import type {ModelCatalogApi, SessionControlsApi} from '../../features/session-controls/shared/api';

export const features = combineRequests(
  accountsRequests, preferencesRequests, profilesRequests, processManagerRequests, projectsRequests, sessionActivityRequests,
  sessionControlsRequests, sessionsRequests, surfacesRequests, updatesRequests, usageRequests, voiceRequests, filesRequests, diffRequests, terminalRequests,
  userTilesRequests, extensionRequests, themeRequests, peersRequests, remoteShellRequests, domainScreensRequests, toolsRequests,
);
export type FeatureApi = Omit<ApiFor<typeof features>, keyof ModelCatalogApi | keyof SessionControlsApi> & ModelCatalogApi & SessionControlsApi;
