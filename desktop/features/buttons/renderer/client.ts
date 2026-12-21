import {rendererClient} from '../../../ui/client';
import type {ProfilesApi} from '../../profiles/shared/api';

export const client = rendererClient<Pick<ProfilesApi,
  'profilesSaveButton' | 'profilesDeleteButton' | 'profilesSaveBar' |
  'profilesPrepareButton' | 'profilesConfirmButton' | 'profilesRunButtonShell' | 'profilesFinishButton'
>>;
