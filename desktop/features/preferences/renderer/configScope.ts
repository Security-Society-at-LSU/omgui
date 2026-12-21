import type {PreferencesSettings} from '../shared/api';

export type ConfigHarness = PreferencesSettings['harnesses'][number];

export const configsGroups = [
  {label: 'Models', items: ['Model roles']},
  {label: 'Files', items: ['Rules', 'Agents', 'Skills']},
  {label: 'Integrations', items: ['Tools & MCP', 'Delegation']},
] as const;

export type ConfigsTab = typeof configsGroups[number]['items'][number];

const sections = {
  'Model roles': {scope: 'OMP', omp: 'roles', other: null},
  Agents: {scope: 'OMP', omp: 'agents', other: null},
  Skills: {scope: 'OMP', omp: 'skills', other: null},
  Rules: {scope: 'Shared', omp: 'rules', other: 'projectInstructions'},
  'Tools & MCP': {scope: 'Mixed', omp: 'tools', other: 'tools'},
  Delegation: {scope: 'Harness', omp: 'delegation', other: 'delegation'},
} as const;

export function configTabLabel(tab: ConfigsTab) {
  return `${tab} · ${sections[tab].scope}`;
}

export function initialConfigTarget(harness?: string | null, chatRules?: {remote: boolean; harness?: string | null}) {
  if (chatRules) return chatRules.remote ? null : chatRules.harness || null;
  return harness || null;
}

export function configEditor(tab: ConfigsTab, harness: string | null) {
  return sections[tab][harness === 'omp' ? 'omp' : 'other'];
}

export function supportsDelegation(harness?: ConfigHarness) {
  return !!harness && (harness.interopInject !== null || harness.interopTarget !== null ||
    harness.interopCallerMode !== null || harness.interopAllowUnverified !== null);
}

function supportsConfig(tab: ConfigsTab, harness?: ConfigHarness) {
  if (tab === 'Delegation') return supportsDelegation(harness);
  return configEditor(tab, harness?.id ?? null) !== null;
}

export function configGroupsFor(harness?: ConfigHarness) {
  return configsGroups.map(({label, items}) => ({
    label, items: items.filter(tab => supportsConfig(tab, harness)),
  })).filter(group => group.items.length > 0);
}

export function sectionForTarget(tab: ConfigsTab, harness?: ConfigHarness): ConfigsTab {
  return supportsConfig(tab, harness) ? tab : harness?.id === 'omp' ? 'Model roles' : 'Rules';
}
