import type {ModelSettings} from '../shared/api';

type Model = ModelSettings['models'][number] & {label: string; search: string};
type Group = {id: string; name: string; models: Model[]};

export function groupModels(models: ModelSettings['models'], providers: ModelSettings['providers']) {
  const names = new Map(providers.map(provider => [provider.id, provider.name]));
  const groups = new Map<string, Group>();
  for (const model of models) {
    const slash = model.selector.indexOf('/');
    const id = slash > 0 ? model.selector.slice(0, slash) : '';
    let group = groups.get(id);
    if (!group) {
      group = {id, name: names.get(id) || id || 'Other', models: []};
      groups.set(id, group);
    }
    const label = slash > 0 ? model.selector.slice(slash + 1) : model.selector;
    group.models.push({...model, label, search: (group.name + ' ' + model.selector).toLowerCase()});
  }
  return [...groups.values()].sort((a, b) => a.name.localeCompare(b.name));
}

export function filterGroups(groups: Group[], query: string) {
  const text = query.trim().toLowerCase();
  if (!text) return groups;
  const terms = text.split(/\s+/);
  return groups.flatMap(group => {
    const models = group.models.filter(model => terms.every(term => model.search.includes(term)));
    return models.length ? [{...group, models}] : [];
  });
}
