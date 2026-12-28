import type {ActiveProfile, CreateProfileInput, ProfileLayout, ProfilesSnapshot} from '../shared/api';

export interface ProfileLayoutCommands {
  readonly snapshot: {dirty: boolean} | undefined;
  exportLayout(slug?: string, dirtyOnly?: boolean): ProfileLayout | undefined;
  markSaved(): void;
  applyLayout(profile: ActiveProfile): void;
}

export interface ProfileEditor {
  snapshot?: ProfilesSnapshot;
  error?: string;
  loading: boolean;
  busy: boolean;
  notice?: string;
  setError(message: string): void;
  refresh(): Promise<void>;
  createProfile(input: CreateProfileInput, created: (slug: string) => void | Promise<void>): Promise<void>;
  update(change: () => Promise<ProfilesSnapshot>, notice?: string, saved?: (active: ActiveProfile | null) => void): Promise<void>;
}
