import {idsInPlace} from '../shared/api';
import type {ProfileBar, ProfileButton, ProfilePlace, ProfileSummary} from '../shared/api';

export function copyProfileName(profiles: readonly ProfileSummary[], slug: string): string {
  const match = profiles.find(row => row.slug === slug);
  return `${match?.name ?? slug} copy`;
}

export function placedButtons(bars: readonly ProfileBar[], buttons: readonly ProfileButton[], place: ProfilePlace): ProfileButton[] {
  const byId = new Map(buttons.map(button => [button.id, button]));
  return idsInPlace(bars, place).map(id => byId.get(id)).filter(button => button !== undefined);
}
