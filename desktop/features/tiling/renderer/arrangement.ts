import type {ProfileLayout, ProfileLayoutTile} from '../../profiles/shared/api';
import type {Split} from '../shared/api';

const MANAGER_TAB = /^(?:profiles(?:#\d+)?|bar\.[a-z0-9-]+)$/;

type Arrangement = {split: Split['axis']; ratio: number; a: Arrangement; b: Arrangement} | {tabs: string[]; active: string | null};

function activeTab({tabs, active}: {tabs: readonly string[]; active: number}): string | null {
  const tab = tabs[active];
  return tab === undefined || MANAGER_TAB.test(tab) ? null : tab;
}

function normalizeTile(node: ProfileLayoutTile, drop: boolean): Arrangement | null {
  if ('split' in node) {
    const a = normalizeTile(node.a, drop);
    const b = normalizeTile(node.b, drop);
    if (!a) return b;
    if (!b) return a;
    return {split: node.split, ratio: node.ratio, a, b};
  }
  const tabs = drop ? node.tabs.filter(tab => !MANAGER_TAB.test(tab)) : node.tabs;
  return tabs.length ? {tabs, active: activeTab(node)} : null;
}

function hasManagerTab(node: ProfileLayoutTile): boolean {
  return 'split' in node ? hasManagerTab(node.a) || hasManagerTab(node.b) : node.tabs.some(tab => MANAGER_TAB.test(tab));
}

function sameArrangementTree(a: Arrangement | null, b: Arrangement | null, activeTabs: boolean): boolean {
  if (a === null || b === null) return a === b;
  if ('split' in a) {
    return 'split' in b && a.split === b.split && Math.abs(Math.fround(a.ratio) - Math.fround(b.ratio)) <= 0.0001 &&
      sameArrangementTree(a.a, b.a, activeTabs) && sameArrangementTree(a.b, b.b, activeTabs);
  }
  if ('split' in b) return false;
  if (activeTabs && a.active !== null && b.active !== null && a.active !== b.active) return false;
  return a.tabs.length === b.tabs.length && a.tabs.every((tab, index) => tab === b.tabs[index]);
}

interface HiddenEntry {
  tabs: Arrangement;
  beside: string | null;
  besideEnd: string | null;
  axis: ProfileLayout['hidden'][number]['axis'];
  after: boolean;
  ratio: number;
}

function sameAnchor(a: HiddenEntry, b: HiddenEntry): boolean {
  if (a.beside === null || b.beside === null) return true;
  return a.beside === b.beside && a.besideEnd === b.besideEnd;
}

function hiddenEntries(layout: ProfileLayout, drop: boolean): HiddenEntry[] {
  const anchor = (tab: string | null) => drop && tab !== null && MANAGER_TAB.test(tab) ? null : tab;
  return layout.hidden.flatMap(entry => {
    const tabs = drop ? entry.tabs.filter(tab => !MANAGER_TAB.test(tab)) : entry.tabs;
    if (!tabs.length) return [];
    return [{tabs: {tabs, active: activeTab(entry)}, beside: anchor(entry.beside), besideEnd: anchor(entry.besideEnd),
      axis: entry.axis, after: entry.after, ratio: entry.ratio}];
  });
}

export function sameArrangement(a: ProfileLayout, b: ProfileLayout, activeTabs = false): boolean {
  if (a === b) return true;
  const managers = hasManagerTab(a.main) || a.hidden.some(entry => entry.tabs.some(tab => MANAGER_TAB.test(tab)));
  const otherManagers = hasManagerTab(b.main) || b.hidden.some(entry => entry.tabs.some(tab => MANAGER_TAB.test(tab)));
  const dropA = managers && !otherManagers;
  const dropB = otherManagers && !managers;
  if (!sameArrangementTree(normalizeTile(a.main, dropA), normalizeTile(b.main, dropB), activeTabs)) return false;
  const first = hiddenEntries(a, dropA);
  const second = hiddenEntries(b, dropB);
  return first.length === second.length && first.every((entry, index) => {
    const other = second[index];
    return sameArrangementTree(entry.tabs, other.tabs, activeTabs) && sameAnchor(entry, other) && entry.axis === other.axis && entry.after === other.after &&
      Math.abs(Math.fround(entry.ratio) - Math.fround(other.ratio)) <= 0.0001;
  });
}
