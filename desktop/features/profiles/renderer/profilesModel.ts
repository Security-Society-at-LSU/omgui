import {PINNED_COMPOSER_BAR} from '../shared/api';
import type {ProfileBar, ProfileButton, ProfilePlace, ProfileSummary} from '../shared/api';

export function copyProfileName(profiles: readonly ProfileSummary[], slug: string): string {
  const match = profiles.find(row => row.slug === slug);
  return `${match?.name ?? slug} copy`;
}

export function placedButtons(bars: readonly ProfileBar[], buttons: readonly ProfileButton[], place: ProfilePlace): ProfileButton[] {
  const byId = new Map(buttons.map(button => [button.id, button]));
  const placed = bars.filter(bar => bar.place === place);
  if (place === 'composer') placed.sort((a, b) => Number(b.id === PINNED_COMPOSER_BAR) - Number(a.id === PINNED_COMPOSER_BAR));
  const ids = new Set(placed.flatMap(bar => bar.buttons));
  return Array.from(ids, id => byId.get(id)).filter(button => button !== undefined);
}
