import type {ComponentType} from 'react';
import type {ModelRolesProps} from '../../preferences/shared/api';
import type {StampWatch} from '../../../ui/useDomainResource';
import {createSlots} from '../../../ui/slots';

interface DomainSlots {
  watchModelSettings: StampWatch;
  invalidateModelCatalog(stamp?: string): void;
  applyModelChoice(target: {session: string | null; harness: string; project: string | null},
    choice: {kind: 'model' | 'role'; value: string}): Promise<string | undefined>;
  ModelRoles: ComponentType<ModelRolesProps>;
}

export const {useSlots, provide: provideDomainScreens} = createSlots<DomainSlots>();
