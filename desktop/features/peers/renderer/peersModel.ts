import {isPeerKeyShape, MAX_GRANT_HOURS} from '../shared/peers';
import type {GrantRequest, PeerRow, Permission, ResourceRow} from '../shared/api';

export type PeerSort = 'name' | 'online' | 'seen' | 'version';
export const PEER_SORTS: readonly {value: PeerSort; label: string}[] = [
  {value: 'name', label: 'Name'},
  {value: 'online', label: 'Online first'},
  {value: 'seen', label: 'Recently seen'},
  {value: 'version', label: 'App version'},
];

type SearchableContact = Pick<PeerRow, 'key' | 'name' | 'source'>;
export type Contact = SearchableContact & Pick<PeerRow, 'online' | 'lastSeenMs' | 'appVersion'>;

export function filterContacts<T extends SearchableContact>(rows: readonly T[], filter: string): T[] {
  const term = filter.trim().toLowerCase();
  if (!term) return [...rows];
  return rows.filter(row => [row.name, row.key, row.source].some(field => field.toLowerCase().includes(term)));
}

function version(text: string): number[] | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)/.exec(text.trim());
  return match ? match.slice(1).map(Number) : null;
}

function compareVersions(a: string, b: string): number {
  const [left, right] = [version(a), version(b)];
  if (!left || !right) return left ? -1 : right ? 1 : 0;
  for (let i = 0; i < 3; i++) if (left[i] !== right[i]) return right[i]! - left[i]!;
  return 0;
}

export function arrangeContacts<T extends Contact>(rows: readonly T[], filter: string, sort: PeerSort): T[] {
  return filterContacts(rows, filter).sort((a, b) => {
    const order = sort === 'online' ? Number(b.online) - Number(a.online)
      : sort === 'seen' ? (b.lastSeenMs ?? -1) - (a.lastSeenMs ?? -1)
      : sort === 'version' ? compareVersions(a.appVersion, b.appVersion)
      : 0;
    if (order) return order;
    const name = a.name.toLowerCase().localeCompare(b.name.toLowerCase());
    return name || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0);
  });
}

const INVALID_KEY = 'Invalid public key';
const OWN_KEY = "This is this node's own key";

export function keyProblem(input: string, own: string | undefined): string | null {
  const key = input.trim();
  if (!key) return null;
  if (!isPeerKeyShape(key)) return INVALID_KEY;
  const bare = key.replace(/^ed25519\//, '').toLowerCase();
  return own && bare === own.toLowerCase() ? OWN_KEY : null;
}

interface GrantForm {
  resource: string | null;
  permission: Permission;
  ttlHours: string;
  reshare: boolean;
  futureSessions: boolean;
  sshConfirmed: boolean;
}

export const emptyGrantForm: GrantForm = {
  resource: null, permission: 'fork', ttlHours: '24', reshare: false, futureSessions: false, sshConfirmed: false,
};

export const chosenFolderResource = (token: string, folder: string): ResourceRow => ({
  key: token, label: `Folder ${folder}`, permissions: ['view', 'drive'], initial: 'view', prompt: false, ssh: false,
});

export function selectResource(form: GrantForm, resource: ResourceRow): GrantForm {
  if (form.resource === resource.key) return form;
  return {...form, resource: resource.key, permission: resource.initial, futureSessions: false, sshConfirmed: false};
}

function ttlHours(text: string): number | null {
  if (!/^\d+$/.test(text.trim())) return null;
  const hours = Number(text.trim());
  return hours >= 1 && hours <= MAX_GRANT_HOURS ? hours : null;
}

export function grantRequest(form: GrantForm, peer: string | null, resource: ResourceRow | undefined): GrantRequest | null {
  const hours = ttlHours(form.ttlHours);
  if (!peer || !resource || hours === null || !resource.permissions.includes(form.permission)) return null;
  if (resource.ssh && !form.sshConfirmed) return null;
  return {
    peer, resource: resource.key, permission: form.permission, ttlHours: hours, reshare: form.reshare,
    futureSessions: resource.prompt && form.futureSessions, sshConfirmed: resource.ssh && form.sshConfirmed,
  };
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KiB', 'MiB', 'GiB', 'TiB'];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit++; }
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

export function joinFolderPath(dir: string, name: string): string {
  return dir ? `${dir}/${name}` : name;
}

export function folderCrumbs(folder: string, path: string): [string, string][] {
  const root = folder.split(/[\\/]/).filter(Boolean).pop() ?? folder;
  const parts = path.split('/').filter(Boolean);
  return [[root, ''], ...parts.map((part, i): [string, string] => [part, parts.slice(0, i + 1).join('/')])];
}

export function scanNotice(found: number): string {
  return `Tailnet scan found ${found} node${found === 1 ? '' : 's'}`;
}

export interface ForkNavigation {
  navigation: {current: number};
  select(session: string): void;
  invalidateHistory(): void;
}

export async function forkRemoteSession(fork: () => Promise<{sessionId: string}>, {navigation, select, invalidateHistory}: ForkNavigation) {
  const request = navigation.current;
  const {sessionId} = await fork();
  if (navigation.current === request) select(sessionId);
  invalidateHistory();
}

const savingFiles = new Set<string>();

export async function saveFolderDraft<T>(screen: string, path: string, base: string,
  read: () => Promise<string | null>, write: () => Promise<T>) {
  const key = JSON.stringify([screen, path]);
  if (savingFiles.has(key)) throw new Error('Another tile is saving this file. Try again when it finishes.');
  savingFiles.add(key);
  try {
    if (await read() !== base) throw new Error('This file changed. Copy your edits before reopening it to see the latest version.');
    return await write();
  } finally {
    savingFiles.delete(key);
  }
}
