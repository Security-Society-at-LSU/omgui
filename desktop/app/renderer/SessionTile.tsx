import type {ReactNode} from 'react';
import {TileTabs} from '../../ui/TileTabs';

const views = [
  {value: 'decisions', label: 'Decisions'},
  {value: 'activity', label: 'Activity'},
  {value: 'jobs', label: 'Jobs'},
  {value: 'notes', label: 'Notes'},
  {value: 'history', label: 'History'},
] as const;

type View = typeof views[number]['value'];
export type SessionTab = View | 'branches';

export function SessionTile({tab, onSelect, ...panels}: Record<View, ReactNode> & {
  tab: SessionTab;
  onSelect: (tab: SessionTab) => void;
}) {
  const view = tab === 'branches' ? 'activity' : tab;
  return <section className="session-tile" aria-label="Session">
    <header>
      <TileTabs label="Session views" options={views} value={view} onChange={onSelect} />
    </header>
    {panels[view]}
  </section>;
}
