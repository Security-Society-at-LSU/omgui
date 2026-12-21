import type {ComponentType} from 'react';
import type {AccountsPanelProps} from '../../accounts/renderer/api';
import type {ToolsPanelProps} from '../../tools/renderer/api';
import {createSlots} from '../../../ui/slots';

interface PreferencesSlots {
  AccountsPanel: ComponentType<AccountsPanelProps>;
  HarnessesPanel: ComponentType<{shown: boolean}>;
  ExtensionSettings: ComponentType;
  ThemeAppearance: ComponentType;
  ToolsPanel: ComponentType<ToolsPanelProps>;
  WebAppPanel: ComponentType;
}

export const {useSlots, provide: providePreferences} = createSlots<PreferencesSlots>();
