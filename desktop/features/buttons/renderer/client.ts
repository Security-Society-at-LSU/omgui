import {rendererClient} from '../../../ui/client';
import type {ProfilesApi} from '../../profiles/shared/api';

export const client = rendererClient<Pick<ProfilesApi,
  'profilesSave' | 'profilesPrepareButton' | 'profilesConfirmButton' | 'profilesRunButtonShell' | 'profilesFinishButton'
>>;
