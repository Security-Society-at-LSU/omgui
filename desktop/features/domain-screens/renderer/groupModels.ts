import type {ModelSettings} from '../shared/api';

type Group = {id: string; name: string; models: (ModelSettings['models'][number] & {label: string})[]};

export function groupModels(models: ModelSettings['models'], providers: ModelSettings['providers'], query: string) {
  const names = new Map(providers.map(provider => [provider.id, provider.name]));
  const terms = query.trim().toLowerCase().split(/\s+/);
  const groups = new Map<string, Group>();
  for (const model of models) {
    const slash = model.selector.indexOf('/');
    const id = slash > 0 ? model.selector.slice(0, slash) : '';
    const name = names.get(id) || id || 'Other';
    const text = (name + ' ' + model.selector).toLowerCase();
    if (!terms.every(term => text.includes(term))) continue;
    const group = groups.get(id) ?? {id, name, models: []};
    group.models.push({...model, label: slash > 0 ? model.selector.slice(slash + 1) : model.selector});
    groups.set(id, group);
  }
  return [...groups.values()].sort((a, b) => a.name.localeCompare(b.name));
}
