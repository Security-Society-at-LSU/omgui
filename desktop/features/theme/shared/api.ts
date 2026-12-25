interface ThemeRecipe {
  states: number[];
  faces: Record<string, string>[];
  solidBg?: string;
}

export interface ThemeTarget {
  profileSlug: string;
  revision: string;
  systemDark: boolean;
}

export interface ThemeSnapshot {
  target: ThemeTarget | null;
  schemaVersion: 1;
  revision: string;
  active: string;
  profileName: string | null;
  variant: 'light' | 'dark';
  choices: {id: string; name: string; extends?: string | null}[];
  values: Record<string, string>;
  recipes: Record<string, ThemeRecipe>;
  overrides: Record<string, string>;
  sources: Record<string, string>;
  notices: string[];
  assets: {kind: 'font' | 'image' | 'icon'; name: string; url: string; weight?: string; style?: string; stretch?: string}[];
}
export type ThemeEdit =
  | {kind: 'select' | 'delete'; id: string}
  | {kind: 'override'; key: string; value: string | null}
  | {kind: 'plain'; value: boolean}
  | {kind: 'save'; id: string; name: string; includeSizing: boolean; extend: boolean}
  | {kind: 'export'; id: string; name: string};
export interface ThemeEditRequest {target: ThemeTarget; command: ThemeEdit}
export interface ThemeApi {
  themeRead(dark: boolean, revision?: string): Promise<ThemeSnapshot | null>;
  themeEdit(edit: ThemeEditRequest): Promise<void>;
}
