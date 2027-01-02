import type {ComponentType, ReactNode} from 'react';
import {createSlots} from '../../../ui/slots';
import type {
  ProfileButton, ProfileControls, ProfileOrigin, ProfilePlace, ProfilesSnapshot,
} from '../../profiles/shared/api';
import type {ThemeDraftEdit, ThemeSnapshot} from '../../theme/shared/api';
import type {LayoutState, Pane, Tile} from '../../tiling/shared/api';

interface ControlsEditing {
  controls: ProfileControls;
  selected: string | null;
  isDisabled: boolean;
  onChange: (controls: ProfileControls) => void;
}

interface Slots {
  ProfilesPanel: ComponentType<{
    switchProfile: (slug: string) => Promise<boolean>;
    toggleLayoutLock: () => void;
    changes: readonly string[];
    blocked: boolean;
    saving: boolean;
    save: () => void;
    discard: () => void;
    saveAs: (name: string) => Promise<void>;
  }>;
  useProfilesSnapshot(): ProfilesSnapshot | null | undefined;
  ButtonEditor: ComponentType<ControlsEditing & {
    saved: ProfileControls;
    origin: ProfileOrigin;
    onSelect: (id: string | null) => void;
    run: (button: ProfileButton) => void;
  }>;
  PreviewButtons: ComponentType<ControlsEditing & {
    place: ProfilePlace;
    onSelect: (id: string) => void;
    onAdd: () => void;
  }>;
  createButton(controls: ProfileControls, place: ProfilePlace | null): {id: string; controls: ProfileControls};
  buttonProblems(button: ProfileButton, controls: ProfileControls, platform: string, origin: ProfileOrigin): {blocking: boolean};
  LayoutInspector: ComponentType<{
    layout: LayoutState;
    selected: string | null;
    onSelect: (pane: string | null) => void;
    onChange: (layout: LayoutState) => void;
    onUseCurrent: () => void;
    titles: ReadonlyMap<string, string>;
    isDisabled: boolean;
  }>;
  LayoutPreview: ComponentType<{
    layout: LayoutState;
    selected: string | null;
    onSelect: (pane: string) => void;
    renderTile: (tile: Tile, pane: Pane) => ReactNode;
    label: string;
    titles: ReadonlyMap<string, string>;
  }>;
  ThemeAppearance: ComponentType<{draft: {
    snapshot: ThemeSnapshot | null;
    changed: boolean;
    isDisabled: boolean;
    edit(command: ThemeDraftEdit): Promise<void>;
  }}>;
  ThemePreview: ComponentType<{snapshot?: ThemeSnapshot; children: ReactNode}>;
  useLiveTheme(): {snapshot: ThemeSnapshot | null};
}

export const {useSlots, provide: provideProfileEditor} = createSlots<Slots>();
