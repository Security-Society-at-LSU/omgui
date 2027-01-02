import {errorMessage} from '../../../app/shared/errorMessage';
import {createSubscriptions} from '../../../ui/subscriptions';
import type {
  ActiveProfile, CreateProfileInput, ProfileControls, ProfileCreateResult, ProfileLayout, ProfileSaveInput, ProfilesSnapshot,
} from '../../profiles/shared/api';
import type {ThemeDraftEdit, ThemeDraftRequest, ThemeSnapshot} from '../../theme/shared/api';
import type {LayoutState} from '../../tiling/shared/api';

export type DraftSection = 'layout' | 'appearance' | 'buttons';
export const draftSections: readonly DraftSection[] = ['layout', 'appearance', 'buttons'];

type LiveLayout = {layout: LayoutState; dirty: boolean; profileSlug?: string};
type ThemeBase = {active: string; overrides: string};

interface Edits {
  slug: string;
  layout?: {value: LayoutState; base: string};
  controls?: {value: ProfileControls; base: string};
  theme?: {commands: ThemeDraftEdit[]; base: ThemeBase; snapshot: ThemeSnapshot; revision: string};
}

export type LeaveReason = 'switch' | 'quit';
interface DraftState {
  edits?: Edits;
  liveBase?: {slug: string; revision: string};
  saving: boolean;
  error?: string;
  leaving?: {reason: LeaveReason; resolve(leave: boolean): void};
}

export interface DraftSources {
  profile: ActiveProfile | null | undefined;
  theme: ThemeSnapshot | null;
  live: LiveLayout | undefined;
}

export interface DraftHost {
  sources(): DraftSources;
  toProfileLayout(layout: LayoutState, saved: ProfileLayout): ProfileLayout;
  fromProfileLayout(layout: ProfileLayout): LayoutState;
  editable(layout: LayoutState): LayoutState;
  matchesSaved(layout: LayoutState, saved: ProfileLayout, activeTabs: boolean): boolean;
  previewTheme(draft: ThemeDraftRequest): Promise<ThemeSnapshot>;
  save(input: ProfileSaveInput): Promise<ProfilesSnapshot>;
  create(input: CreateProfileInput): Promise<ProfileCreateResult>;
  adoptLayout(layout: LayoutState, slug: string): void;
  markSaved(): void;
  refreshTheme(): Promise<void>;
}

const themeBase = ({active, overrides}: ThemeSnapshot): ThemeBase =>
  ({active, overrides: JSON.stringify(Object.entries(overrides).sort(([a], [b]) => a < b ? -1 : 1))});
const sameTheme = (a: ThemeBase, b: ThemeBase) => a.active === b.active && a.overrides === b.overrides;
const controlsOf = ({buttons, bars}: ProfileControls): ProfileControls => ({buttons, bars});
const sameControls = (a: ProfileControls, b: ProfileControls) => JSON.stringify(controlsOf(a)) === JSON.stringify(controlsOf(b));

export function mergeThemeEdit(commands: readonly ThemeDraftEdit[], edit: ThemeDraftEdit, saved: ThemeSnapshot): ThemeDraftEdit[] {
  const key = (command: ThemeDraftEdit) => command.kind === 'override' ? command.key : command.kind === 'plain' ? 'window.plain' : '';
  const rest = commands.filter(command => key(command) !== key(edit));
  if (edit.kind === 'select') return edit.id === saved.active ? rest : [edit, ...rest];
  if (edit.kind === 'override' && edit.value === null && !Object.hasOwn(saved.overrides, edit.key)) return rest;
  return [...rest, edit];
}

export type DraftView = ReturnType<typeof viewDraft>;

function viewDraft({edits, liveBase, saving, error}: DraftState, {profile, theme, live}: DraftSources,
  host: Pick<DraftHost, 'editable' | 'matchesSaved'>) {
  const own = profile && edits?.slug === profile.slug ? edits : undefined;
  const layout = own?.layout?.value ?? (live && host.editable(live.layout));
  const controls = own?.controls?.value ?? (profile ? controlsOf(profile) : undefined);
  const appearance = own?.theme?.snapshot ?? theme;
  const changed = new Set<DraftSection>();
  const pending = new Set<DraftSection>();
  const conflicts = new Set<DraftSection>();
  if (profile && layout) {
    const edited = own?.layout;
    if (!host.matchesSaved(layout, profile.layout, !!edited) && (edited || live?.dirty && live.profileSlug === profile.slug)) {
      (edited ? pending : changed).add('layout');
      const base = edited?.base ?? (liveBase?.slug === profile.slug ? liveBase.revision : undefined);
      if (base !== undefined && base !== profile.revisions.layout) conflicts.add('layout');
    }
  } else if (!profile && live?.dirty) changed.add('layout');
  if (profile && own?.controls && !sameControls(own.controls.value, profile)) {
    pending.add('buttons');
    if (own.controls.base !== profile.revisions.controls) conflicts.add('buttons');
  }
  if (own?.theme && theme && !sameTheme(themeBase(own.theme.snapshot), themeBase(theme))) {
    pending.add('appearance');
    if (!sameTheme(own.theme.base, themeBase(theme))) conflicts.add('appearance');
  }
  for (const section of pending) changed.add(section);
  return {layout, controls, appearance, themeDraft: own?.theme?.snapshot, changed, pending, conflicts, saving, error};
}

export function createProfileDraft(host: DraftHost) {
  const {subscribe, notify} = createSubscriptions();
  let state: DraftState = {saving: false};
  let previews: Promise<unknown> = Promise.resolve();
  let themeEpoch = 0;

  function publish(change: Partial<DraftState>) {
    state = {...state, ...change};
    notify();
  }
  const view = () => viewDraft(state, host.sources(), host);

  function rebaseLive(fresh = false) {
    const {profile, live} = host.sources();
    const tracked = profile && live?.dirty && live.profileSlug === profile.slug;
    const liveBase = !tracked ? undefined
      : !fresh && state.liveBase?.slug === profile.slug ? state.liveBase : {slug: profile.slug, revision: profile.revisions.layout};
    publish({liveBase});
  }

  function requireProfile() {
    const {profile} = host.sources();
    if (!profile) throw new Error('This profile could not be loaded, so it cannot be edited.');
    return profile;
  }
  function edit(slug: string, change: Omit<Partial<Edits>, 'slug'>) {
    const own = state.edits?.slug === slug ? state.edits : {slug};
    const edits: Edits = {...own, ...change};
    publish({edits: edits.layout || edits.controls || edits.theme ? edits : undefined, error: undefined});
  }
  const own = (slug: string) => state.edits?.slug === slug ? state.edits : undefined;

  async function preview(slug: string, commands: ThemeDraftEdit[], base: ThemeBase, saved: ThemeSnapshot, epoch: number) {
    if (!saved.target) throw new Error('The active theme is unavailable.');
    const snapshot = await host.previewTheme({target: saved.target, commands});
    if (host.sources().profile?.slug !== slug || state.saving || epoch !== themeEpoch) return;
    edit(slug, {theme: sameTheme(themeBase(snapshot), themeBase(saved)) ? undefined : {commands, base, snapshot, revision: saved.revision}});
  }
  function inOrder(work: (epoch: number) => Promise<void>): Promise<void> {
    const epoch = themeEpoch;
    const next = previews.then(() => epoch === themeEpoch ? work(epoch) : undefined);
    previews = next.catch(() => {});
    return next;
  }

  function appearanceInput() {
    const theme = host.sources().theme;
    const draft = state.edits?.theme;
    return draft && theme?.target ? {target: theme.target, commands: draft.commands} : undefined;
  }

  async function hold<T>(work: () => Promise<T>): Promise<T> {
    if (state.saving) throw new Error('Wait for the current change to finish.');
    publish({saving: true, error: undefined});
    try {
      return await work();
    } finally {
      publish({saving: false});
    }
  }
  async function reported<T>(work: () => Promise<T>): Promise<T> {
    try {
      return await work();
    } catch (cause) {
      publish({error: errorMessage(cause)});
      throw cause;
    }
  }

  const write = () => hold(() => reported(async () => {
    const profile = requireProfile();
    const {changed, conflicts, layout, controls} = view();
    if (conflicts.size) throw new Error('Part of this profile changed somewhere else. Choose which version to keep first.');
    if (!changed.size) return;
    const input: ProfileSaveInput = {slug: profile.slug};
    if (changed.has('layout') && layout) input.layout = {revision: profile.revisions.layout, value: host.toProfileLayout(layout, profile.layout)};
    if (changed.has('buttons') && controls) input.controls = {revision: profile.revisions.controls, ...controls};
    if (changed.has('appearance')) input.appearance = appearanceInput();
    const drafted = own(profile.slug)?.layout?.value;
    const arrangement = host.sources().live?.layout;
    try {
      await host.save(input);
    } catch (cause) {
      if (input.appearance) await host.refreshTheme();
      throw cause;
    }
    publish({edits: undefined});
    if (input.layout) {
      const now = host.sources().live?.layout;
      const moved = now !== arrangement && (!now || !arrangement ||
        !host.matchesSaved(now, host.toProfileLayout(arrangement, profile.layout), false));
      if (!moved && drafted) host.adoptLayout(drafted, profile.slug);
      else if (!moved) host.markSaved();
      rebaseLive(true);
    }
    if (input.appearance) await host.refreshTheme();
  }));
  async function save() {
    await previews;
    return write();
  }

  function discard(restoreLayout: boolean) {
    const {live} = host.sources();
    themeEpoch++;
    publish({edits: undefined, error: undefined});
    if (restoreLayout && live?.dirty) adoptSaved();
  }
  function adoptSaved() {
    const {profile, live} = host.sources();
    if (!profile || !live || host.matchesSaved(live.layout, profile.layout, false)) return;
    host.adoptLayout(host.fromProfileLayout(profile.layout), profile.slug);
    publish({liveBase: undefined});
  }

  function finishLeaving(leave: boolean) {
    const {leaving} = state;
    publish({leaving: undefined, error: undefined});
    leaving?.resolve(leave);
  }

  async function confirmLeave(reason: LeaveReason, prompting?: () => Promise<void>): Promise<boolean> {
    await previews;
    const {changed, pending} = view();
    if (!(reason === 'quit' ? pending : changed).size) return true;
    if (state.leaving) {
      if (reason === 'switch') return false;
      finishLeaving(false);
    }
    const answer = new Promise<boolean>(resolve => publish({leaving: {reason, resolve}, error: undefined}));
    await prompting?.();
    return answer;
  }

  return {
    subscribe,
    getState: () => state,
    sourcesChanged: () => rebaseLive(),
    view,
    editLayout(value: LayoutState) {
      const profile = requireProfile();
      if (!state.saving) edit(profile.slug, {layout: {value, base: own(profile.slug)?.layout?.base ?? state.liveBase?.revision ?? profile.revisions.layout}});
    },
    useCurrentLayout() {
      const profile = requireProfile();
      if (!state.saving) edit(profile.slug, {layout: undefined});
    },
    editControls(value: ProfileControls) {
      const profile = requireProfile();
      if (!state.saving) edit(profile.slug, {controls: {value, base: own(profile.slug)?.controls?.base ?? profile.revisions.controls}});
    },
    editTheme: (command: ThemeDraftEdit) => inOrder(async epoch => {
      const profile = requireProfile();
      const saved = host.sources().theme;
      if (!saved) throw new Error('The active theme is unavailable.');
      const draft = own(profile.slug)?.theme;
      await preview(profile.slug, mergeThemeEdit(draft?.commands ?? [], command, saved), draft?.base ?? themeBase(saved), saved, epoch);
    }),
    syncTheme: () => inOrder(async epoch => {
      const {profile, theme} = host.sources();
      const draft = profile && own(profile.slug)?.theme;
      if (!profile || !theme?.target || !draft || draft.revision === theme.revision || !sameTheme(draft.base, themeBase(theme))) return;
      await preview(profile.slug, draft.commands, draft.base, theme, epoch);
    }),
    save,
    discard: () => discard(true),
    async saveAs(name: string, open: (slug: string) => Promise<void>) {
      await previews;
      await hold(async () => {
        const profile = requireProfile();
        const {changed, layout, controls} = view();
        const {createdSlug} = await reported(() => host.create({
          name, sourceSlug: profile.slug, chatFirstPreview: false,
          ...(changed.has('layout') && layout ? {layout: host.toProfileLayout(layout, profile.layout)} : {}),
          ...(changed.has('buttons') && controls ? {controls} : {}),
          ...(changed.has('appearance') ? {appearance: appearanceInput()} : {}),
        }));
        publish({edits: undefined});
        await open(createdSlug);
      });
    },
    async useMine(section: DraftSection) {
      const profile = requireProfile();
      const edits = own(profile.slug);
      if (section === 'layout') {
        rebaseLive(true);
        if (edits?.layout) edit(profile.slug, {layout: {...edits.layout, base: profile.revisions.layout}});
      }
      if (section === 'buttons' && edits?.controls) edit(profile.slug, {controls: {...edits.controls, base: profile.revisions.controls}});
      if (section === 'appearance' && edits?.theme) {
        const {commands} = edits.theme;
        await inOrder(async epoch => {
          const {theme} = host.sources();
          if (theme) await preview(profile.slug, commands, themeBase(theme), theme, epoch);
        });
      }
    },
    loadSaved(section: DraftSection) {
      const {slug} = requireProfile();
      if (section === 'appearance') themeEpoch++;
      edit(slug, section === 'layout' ? {layout: undefined} : section === 'buttons' ? {controls: undefined} : {theme: undefined});
      if (section === 'layout') adoptSaved();
    },
    async switchTo(open: () => Promise<void>): Promise<boolean> {
      if (!await confirmLeave('switch')) return false;
      await hold(open);
      return true;
    },
    confirmLeave,
    async leave(choice: 'save' | 'discard' | 'cancel') {
      if (choice === 'cancel') return finishLeaving(false);
      if (choice === 'discard') {
        discard(false);
        return finishLeaving(true);
      }
      try {
        await save();
        finishLeaving(true);
      } catch {
        return;
      }
    },
  };
}

export type ProfileDraft = ReturnType<typeof createProfileDraft>;
