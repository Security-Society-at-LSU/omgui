import {adjacentPane, decodeLayout, findNode, isLegacyComposer, MAX_RATIO, MIN_RATIO, type StoredLayout} from '../shared/layout';
import {resolveTileId, type LayoutState, type Pane, type Tile, type Tree} from '../shared/api';
import {userTileFromProfile, userTileProfileWriter} from '../../user-tiles/shared/api';
import type {ProfileHiddenStack, ProfileLayout, ProfileLayoutTile} from '../../profiles/shared/api';
import {sameArrangement} from './arrangement';
import type {LayoutSnapshot} from './model';

type RecordValue = Record<string, unknown>;

const PROFILE_BAR_TAB = /^bar\.[a-z0-9-]+$/;

export function profileTabToTile(tab: string, newInstanceId: () => string = () => crypto.randomUUID()): Tile | null {
  if (PROFILE_BAR_TAB.test(tab)) return 'profiles';
  return resolveTileId(userTileFromProfile(tab, newInstanceId) ?? tab);
}

function profileRatio(ratio: number): number {
  return Number.isFinite(ratio) ? Math.min(MAX_RATIO, Math.max(MIN_RATIO, ratio)) : 0.5;
}

export function profileLayoutToElectronLayout(
  layout: ProfileLayout,
  newInstanceId: () => string = () => crypto.randomUUID(),
): LayoutState {
  let panes = 0;
  let splits = 0;
  const paneByTab = new Map<string, string>();
  const mainPanes: ReturnType<typeof stack>[] = [];

  function resolveTab(raw: string) {
    return isLegacyComposer(raw) ? raw : profileTabToTile(raw, newInstanceId);
  }

  function stack(rawTabs: readonly string[], active: number) {
    const mapped = rawTabs.map(resolveTab);
    const tabs = mapped.filter(tile => tile !== null);
    if (!tabs.length) tabs.push('unknown');
    return {type: 'pane', id: `pane-${++panes}`, tabs, active: mapped[active] ?? tabs[0]};
  }

  function convert(node: ProfileLayoutTile): RecordValue {
    if ('split' in node) {
      return {
        type: 'split', id: `split-${++splits}`, axis: node.split, ratio: profileRatio(node.ratio),
        first: convert(node.a), second: convert(node.b),
      };
    }
    const pane = stack(node.tabs, node.active);
    mainPanes.push(pane);
    for (const raw of node.tabs) if (!paneByTab.has(raw)) paneByTab.set(raw, pane.id);
    return pane;
  }

  const root = convert(layout.main);
  const focused = mainPanes.find(pane => pane.tabs.includes('chat')) ?? mainPanes[0];
  const hidden = layout.hidden.map(entry => {
    const pane = stack(entry.tabs, entry.active);
    const beside = paneByTab.get(entry.beside);
    if (!beside) return pane;
    return {...pane, placement: {
      split: `split-${++splits}`, beside, axis: entry.axis, ratio: profileRatio(entry.ratio), after: entry.after,
    }};
  });
  for (const {tab} of layout.windows) {
    const tile = resolveTab(tab);
    if (tile) focused.tabs.push(tile);
  }
  return decodeLayout({root, focus: focused.id, locked: false, maximized: null, hidden});
}

export function electronLayoutToProfileLayout(state: LayoutState): ProfileLayout {
  const userTab = userTileProfileWriter();
  const tabs = new Map<Tile, string>();
  function tab(tile: Tile): string {
    let mapped = tabs.get(tile);
    if (mapped) return mapped;
    mapped = userTab(tile) ?? tile;
    tabs.set(tile, mapped);
    return mapped;
  }
  function stack(pane: Pane): {tabs: string[]; active: number} {
    return {tabs: pane.tabs.map(tab), active: Math.max(0, pane.tabs.indexOf(pane.active))};
  }
  function convert(node: Tree): ProfileLayoutTile {
    if (node.type === 'pane') return stack(node);
    return {split: node.axis, ratio: profileRatio(node.ratio), a: convert(node.first), b: convert(node.second)};
  }

  const main = convert(state.root);
  const fallback = findNode(state.root, state.focus) ?? state.root;
  const hidden: ProfileHiddenStack[] = (state.hidden ?? []).map(pane => {
    const anchor = (pane.placement && findNode(state.root, pane.placement.beside)) || fallback;
    const first = adjacentPane(anchor, false);
    const last = adjacentPane(anchor, true);
    return {
      ...stack(pane),
      beside: tab(first.active),
      besideEnd: first === last ? null : tab(last.active),
      axis: pane.placement?.axis ?? 'row',
      after: pane.placement?.after ?? true,
      ratio: profileRatio(pane.placement?.ratio ?? 0.5),
    };
  });
  return {main, hidden, windows: []};
}

function unsupportedTabs({main, hidden, windows}: ProfileLayout): string[] {
  const found = new Set<string>();
  const check = (tab: string) => { if (!isLegacyComposer(tab) && profileTabToTile(tab) === null) found.add(tab); };
  const visit = (node: ProfileLayoutTile) => {
    if ('split' in node) {
      visit(node.a);
      visit(node.b);
    } else node.tabs.forEach(check);
  };
  visit(main);
  for (const entry of hidden) entry.tabs.forEach(check);
  for (const {tab} of windows) check(tab);
  return [...found];
}

export function profileLayoutForSave(state: LayoutState, saved: ProfileLayout): ProfileLayout {
  const layout = electronLayoutToProfileLayout(state);
  const unsupported = unsupportedTabs(saved);
  if (!unsupported.length) return layout;
  const keep = (node: ProfileLayoutTile): ProfileLayoutTile =>
    'split' in node ? {...node, a: keep(node.a)} : {...node, tabs: [...node.tabs, ...unsupported]};
  return {...layout, main: keep(layout.main)};
}

const savedArrangements = new WeakMap<ProfileLayout, ProfileLayout>();

export function matchesSavedLayout(state: LayoutState, saved: ProfileLayout, activeTabs: boolean): boolean {
  let arrangement = savedArrangements.get(saved);
  if (!arrangement) savedArrangements.set(saved, arrangement = profileLayoutForSave(profileLayoutToElectronLayout(saved), saved));
  return sameArrangement(profileLayoutForSave(state, saved), arrangement, activeTabs);
}

export function restoreLayoutSnapshot(raw: unknown): LayoutSnapshot {
  const {profile, ...layout} = decodeLayout(raw);
  return {layout, profileSlug: profile?.slug, dirty: profile?.dirty ?? false};
}

export function storedLayout({layout, profileSlug, dirty}: LayoutSnapshot): StoredLayout {
  return profileSlug ? {...layout, profile: {slug: profileSlug, dirty}} : layout;
}
