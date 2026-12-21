import type {HarnessDefault, ModelOverride} from '../shared/api';

export function overrideUnchanged(original: ModelOverride | undefined, current: ModelOverride | undefined) {
  if (!original || !current) return original === current;
  return original.selector === current.selector &&
    Object.keys(original.fields).length === Object.keys(current.fields).length &&
    Object.entries(original.fields).every(([key, value]) => current.fields[key] === value);
}

export function harnessUnchanged(original: HarnessDefault, current: HarnessDefault) {
  return original.harness === current.harness && original.configPath === current.configPath &&
    original.model === current.model && original.effort === current.effort;
}
