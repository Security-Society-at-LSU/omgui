import type {ReactNode} from 'react';
import {TileTabs} from '../../ui/TileTabs';

const views = [
  {value: 'decisions', label: 'Decisions'},
  {value: 'activity', label: 'Activity'},
  {value: 'jobs', label: 'Jobs'},
  {value: 'notes', label: 'Notes'},
  {value: 'history', label: 'History'},
] satisfies {value: Exclude<SessionTab, 'branches'>; label: string}[];

export type SessionTab = 'decisions' | 'activity' | 'branches' | 'jobs' | 'notes' | 'history';

export function SessionTile({tab, onSelect, decisions, activity, jobs, notes, history}: {
  tab: SessionTab;
  onSelect: (tab: SessionTab) => void;
  decisions: ReactNode;
  activity: ReactNode;
  jobs: ReactNode;
  notes: ReactNode;
  history: ReactNode;
}) {
  const view = tab === 'branches' ? 'activity' : tab;
  return <section className="session-tile" aria-label="Session">
    <header>
      <TileTabs label="Session views" options={views} value={view} onChange={onSelect} />
    </header>
    {tab === 'decisions' && decisions}
    {(tab === 'activity' || tab === 'branches') && activity}
    {tab === 'jobs' && jobs}
    {tab === 'history' && history}
    {tab === 'notes' && notes}
  </section>;
}
