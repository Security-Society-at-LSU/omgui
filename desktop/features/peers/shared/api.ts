import {text, int, type Json, record, flag, isInt} from '../../../app/shared/validation';
import {parseSessionId} from '../../../app/shared/sessionId';
import type {Transcript} from '../../transcript/shared/api';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

type Tone = 'ok' | 'warn' | 'danger' | 'faint';
export interface StatusLine { text: string; tone: Tone }
export type TailscaleMode = 'off' | 'system' | 'builtin';
export type Permission = 'view' | 'suggest' | 'drive' | 'fork';

export type PeersNode =
  | {running: false; startError: string | null; notice: string | null}
  | {
      running: true; startError: string | null; notice: string | null;
      key: string; name: string; appVersion: string; keySource: string;
      endpoint: StatusLine; lan: StatusLine; listening: boolean;
    };

export type PeersTailscale = ReturnType<typeof parseTailscale>;
export type PeerRow = PeersSnapshot['peers'][number];
export type RemoteSessionRow = PeersSnapshot['remoteSessions'][number];
export interface SharedFolderRow { peer: string; peerName: string; path: string; canWrite: boolean; online: boolean }
export type ResourceRow = PeersSnapshot['resources'][number];
export interface FolderEntry { name: string; dir: boolean; size: number }

export type PeersScreen =
  | {kind: 'panel'}
  | {
      kind: 'folder'; id: string; peer: string; peerName: string; folder: string; canWrite: boolean; path: string;
      entries: FolderEntry[]; file: {path: string; size: number; binary: boolean} | null;
    }
  | {
      kind: 'remote'; id: string; peer: string; peerName: string; session: string; title: string;
      canDrive: boolean; canFork: boolean; notice: string | null;
    };

export type PeersSnapshot = ReturnType<typeof parseSnapshotValue>;

export interface GrantRequest {
  peer: string;
  resource: string;
  permission: Permission;
  ttlHours: number;
  reshare: boolean;
  futureSessions: boolean;
  sshConfirmed: boolean;
}

export type PeersApi = ApiFor<typeof peersRequests>;

const peerActions = [
  'peersChooseFolder', 'peersIssueGrant', 'peersRenewGrant', 'peersRevokeGrant', 'peersRemovePeer',
  'peersCopyKey', 'peersSubmitTailscaleAuthKey', 'peersTailscaleLogout', 'peersOpenTailscaleLogin',
  'peersCopyTailscaleLogin', 'peersSaveFolderFile', 'peersSendRemotePrompt', 'peersAnswerRemoteDecision',
] as const;

export const peerGestures = {peers: peerActions} as const;

export const PEERS_REFRESH_MS = 2_000;
export const REMOTE_SESSION_REFRESH_MS = 1_000;

const MAX_TEXT = 4_096;
const MAX_ROWS = 4_096;
const MAX_KEY = 128;
const MAX_FILE_TEXT = 16 * 1024 * 1024;
export const MAX_GRANT_HOURS = 24 * 365 * 10;
export const PERMISSIONS: readonly Permission[] = ['view', 'suggest', 'drive', 'fork'];

export const CHOSEN_FOLDER = 'folder';

function optionalText(value: unknown, label: string): string | null {
  return value === null || value === undefined ? null : text(value, label);
}

function count(value: unknown, label: string): number {
  return int(value, 0, Number.MAX_SAFE_INTEGER, label);
}

function oneOf<T extends string>(value: unknown, options: readonly T[], label: string): T {
  if (!options.includes(value as T)) throw new TypeError(`Invalid ${label}`);
  return value as T;
}

function rows<T>(value: unknown, label: string, parse: (row: Json) => T): T[] {
  if (!Array.isArray(value) || value.length > MAX_ROWS) throw new TypeError(`Invalid ${label}`);
  return value.map(row => parse(record(row, label)));
}

const tones = ['ok', 'warn', 'danger', 'faint'] as const;
const relations = ['current', 'behind', 'ahead', 'version unknown'] as const;

function statusLine(value: unknown, label: string): StatusLine {
  const row = record(value, label);
  return {text: text(row.text, label), tone: oneOf(row.tone, tones, label)};
}

function parseNode(value: unknown): PeersNode {
  const node = record(value, 'peer node');
  const startError = optionalText(node.startError, 'start error');
  const notice = optionalText(node.notice, 'peer notice');
  if (!flag(node.running, 'peer node state')) return {running: false, startError, notice};
  return {
    running: true, startError, notice,
    key: text(node.key, 'node key', MAX_KEY),
    name: text(node.name, 'node name'),
    appVersion: text(node.appVersion, 'app version'),
    keySource: text(node.keySource, 'key source'),
    endpoint: statusLine(node.endpoint, 'endpoint'),
    lan: statusLine(node.lan, 'LAN discovery'),
    listening: flag(node.listening, 'endpoint state'),
  };
}

function parseTailscale(value: unknown) {
  const ts = record(value, 'Tailscale');
  const builtin = record(ts.builtin, 'built-in Tailscale');
  return {
    mode: oneOf(ts.mode, ['off', 'system', 'builtin'] as const, 'Tailscale mode'),
    hostname: text(ts.hostname, 'Tailscale hostname'),
    sshRouting: flag(ts.sshRouting, 'Tailscale SSH routing'),
    applying: flag(ts.applying, 'Tailscale state'),
    notice: optionalText(ts.notice, 'Tailscale notice'),
    systemDetected: flag(ts.systemDetected, 'Tailscale detection'),
    ready: flag(ts.ready, 'Tailscale readiness'),
    builtin: {
      ...statusLine(builtin, 'built-in Tailscale'),
      state: oneOf(builtin.state, ['stopped', 'starting', 'needs_login', 'running', 'error'] as const, 'built-in Tailscale state'),
      hasAuthUrl: flag(builtin.hasAuthUrl, 'Tailscale login'),
    },
    system: statusLine(ts.system, 'system Tailscale'),
    systemOff: ts.systemOff === undefined ? true : flag(ts.systemOff, 'system Tailscale'),
  };
}

function parseEntry(row: Json): FolderEntry {
  return {name: text(row.name, 'folder entry'), dir: flag(row.dir, 'folder entry'), size: count(row.size, 'folder entry size')};
}

function parseScreen(value: unknown): PeersScreen {
  const screen = record(value, 'Peers screen');
  switch (screen.kind) {
    case 'panel': return {kind: 'panel'};
    case 'folder': {
      const file = screen.file === null || screen.file === undefined ? null : record(screen.file, 'open file');
      return {
        kind: 'folder',
        id: screenId(screen.id, 'folder screen'),
        peer: text(screen.peer, 'folder peer', MAX_KEY),
        peerName: text(screen.peerName, 'folder peer name'),
        folder: text(screen.folder, 'shared folder'),
        canWrite: flag(screen.canWrite, 'folder access'),
        path: text(screen.path, 'folder path'),
        entries: rows(screen.entries, 'folder entries', parseEntry),
        file: file && {path: text(file.path, 'file path'), size: count(file.size, 'file size'), binary: flag(file.binary, 'file kind')},
      };
    }
    case 'remote': return {
      kind: 'remote',
      id: screenId(screen.id, 'remote screen'),
      peer: text(screen.peer, 'remote peer', MAX_KEY),
      peerName: text(screen.peerName, 'remote peer name'),
      session: text(screen.session, 'remote session'),
      title: text(screen.title, 'remote session title'),
      canDrive: flag(screen.canDrive, 'remote access'),
      canFork: flag(screen.canFork, 'remote access'),
      notice: optionalText(screen.notice, 'remote notice'),
    };
    default: throw new TypeError('Invalid Peers screen');
  }
}

function screenId(value: unknown, label = 'Peers screen'): string {
  if (typeof value !== 'string' || !/^[1-9][0-9]{0,19}$/.test(value)) throw new TypeError(`Invalid ${label}`);
  return value;
}

function parsePermissions(value: unknown): Permission[] {
  if (!Array.isArray(value) || value.length > PERMISSIONS.length) throw new TypeError('Invalid resource permissions');
  return value.map(permission => oneOf(permission, PERMISSIONS, 'permission'));
}

function parseSnapshotValue(value: unknown) {
  const snapshot = record(value, 'peers snapshot');
  return {
    now: count(snapshot.now, 'peers clock'),
    node: parseNode(snapshot.node),
    tailscale: parseTailscale(snapshot.tailscale),
    peers: rows(snapshot.peers, 'peers', row => ({
      key: text(row.key, 'peer key', MAX_KEY), name: text(row.name, 'peer name'), source: text(row.source, 'peer source'),
      online: flag(row.online, 'peer presence'),
      lastSeenMs: row.lastSeenMs === null || row.lastSeenMs === undefined ? null : count(row.lastSeenMs, 'peer last seen'),
      lastSeen: text(row.lastSeen, 'peer last seen'), appVersion: text(row.appVersion, 'peer version'),
      relation: oneOf(row.relation, relations, 'peer version'), transport: text(row.transport, 'peer transport'),
      protocol: text(row.protocol, 'peer protocol'), hasAddress: flag(row.hasAddress, 'peer address'),
    })),
    nearby: rows(snapshot.nearby, 'nearby peers', row => ({
      key: text(row.key, 'peer key', MAX_KEY), name: text(row.name, 'peer name'), source: text(row.source, 'peer source'),
      seenMs: count(row.seenMs, 'peer last seen'), lastSeen: text(row.lastSeen, 'peer last seen'),
      appVersion: text(row.appVersion, 'peer version'), relation: oneOf(row.relation, relations, 'peer version'),
    })),
    remoteSessions: rows(snapshot.remoteSessions, 'shared sessions', row => ({
      peer: text(row.peer, 'session peer', MAX_KEY), peerName: text(row.peerName, 'session peer name'),
      id: text(row.id, 'session id'), title: text(row.title, 'session title'), harness: text(row.harness, 'session harness'),
      access: text(row.access, 'session access'), canDrive: flag(row.canDrive, 'session access'),
      canFork: flag(row.canFork, 'session access'), online: flag(row.online, 'peer presence'),
    })),
    sharedFolders: rows(snapshot.sharedFolders, 'shared folders', row => ({
      peer: text(row.peer, 'folder peer', MAX_KEY), peerName: text(row.peerName, 'folder peer name'),
      path: text(row.path, 'shared folder'), canWrite: flag(row.canWrite, 'folder access'), online: flag(row.online, 'peer presence'),
    })),
    grants: rows(snapshot.grants, 'grants', row => ({
      id: text(row.id, 'grant id', MAX_KEY), peer: text(row.peer, 'grant peer', MAX_KEY), peerName: text(row.peerName, 'grant peer name'),
      direction: oneOf(row.direction, ['given', 'received'] as const, 'grant direction'),
      summary: text(row.summary, 'grant summary'), reshare: flag(row.reshare, 'grant re-share'), ended: flag(row.ended, 'grant state'),
    })),
    resources: rows(snapshot.resources, 'resources', row => ({
      key: text(row.key, 'resource'), label: text(row.label, 'resource label'),
      permissions: parsePermissions(row.permissions),
      initial: oneOf(row.initial, PERMISSIONS, 'permission'),
      prompt: flag(row.prompt, 'resource kind'), ssh: flag(row.ssh, 'resource kind'),
    })),
    screen: parseScreen(snapshot.screen),
  };
}

export function parsePeersSnapshot(json: string): PeersSnapshot {
  return parseSnapshotValue(JSON.parse(json));
}

export function parsePeersScan(json: string): {found: number; snapshot: PeersSnapshot} {
  const value = record(JSON.parse(json), 'Tailscale scan');
  return {found: count(value.found, 'Tailscale scan'), snapshot: parseSnapshotValue(value.snapshot)};
}

export function parsePeersFork(json: string): {sessionId: string; snapshot: PeersSnapshot} {
  const value = record(JSON.parse(json), 'fork result');
  return {sessionId: parseSessionId(value.sessionId), snapshot: parseSnapshotValue(value.snapshot)};
}

export function parseFolderFileText(value: unknown): string | null {
  return value === null || value === undefined ? null : text(value, 'file text', MAX_FILE_TEXT);
}

function arg(value: unknown, label: string, max: number, {empty = false, trim = false} = {}): string {
  if (typeof value !== 'string' || value.length > max || /[\u0000-\u001f\u007f]/.test(value) ||
      (!empty && !(trim ? value.trim() : value))) {
    throw new TypeError(`Invalid ${label}`);
  }
  return value;
}

export function isPeerKeyShape(key: string): boolean {
  return /^(ed25519\/)?([0-9a-fA-F]{64}|[A-Za-z2-7]{52})$/.test(key.trim());
}

export function parsePeerKey(value: unknown): string {
  const key = arg(value, 'peer key', MAX_KEY, {trim: true}).trim();
  if (!isPeerKeyShape(key)) throw new TypeError('Invalid public key');
  return key;
}

export function parseFolderPath(value: unknown, {file = false} = {}): string {
  const path = arg(value, 'folder path', 1024, {empty: !file});
  if (path && (path.startsWith('/') || path.includes('\\') || path.split('/').some(part => !part || part === '.' || part === '..'))) {
    throw new TypeError('Invalid folder path');
  }
  return path;
}

export function parseGrantRequest(value: unknown): GrantRequest {
  const grant = record(value, 'grant');
  const keys = Object.keys(grant).sort().join();
  if (keys !== 'futureSessions,peer,permission,reshare,resource,sshConfirmed,ttlHours') throw new TypeError('Invalid grant');
  const ttlHours = grant.ttlHours;
  if (!isInt(ttlHours, 1, MAX_GRANT_HOURS)) {
    throw new TypeError('A grant lasts between 1 and 87600 hours');
  }
  return {
    peer: parsePeerKey(grant.peer),
    resource: arg(grant.resource, 'grant resource', MAX_TEXT),
    permission: oneOf(grant.permission, PERMISSIONS, 'permission'),
    ttlHours,
    reshare: flag(grant.reshare, 'grant re-share'),
    futureSessions: flag(grant.futureSessions, 'grant scope'),
    sshConfirmed: flag(grant.sshConfirmed, 'SSH confirmation'),
  };
}

function grantId(value: unknown): string {
  const id = arg(value, 'grant id', MAX_KEY);
  if (/\s/.test(id)) throw new TypeError('Invalid grant id');
  return id;
}

const none = (): [] => [];

export const peersRequests = defineRequests({
  peersSnapshot: request<PeersSnapshot>(0, none),
  peersCheckPresence: request<PeersSnapshot>(0, none),
  peersRestartNode: request<PeersSnapshot>(0, none),
  peersAddPeer: request<PeersSnapshot, [key: string, address: string]>(2, ([key, address]) =>
    [parsePeerKey(key), arg(address, 'address', 512, {empty: true})]),
  peersAddNearby: request<PeersSnapshot, [key: string]>(1, ([key]) => [parsePeerKey(key)]),
  peersRenamePeer: request<PeersSnapshot, [key: string, name: string]>(2, ([key, name]) =>
    [parsePeerKey(key), arg(name, 'peer name', 128, {trim: true})]),
  peersRemovePeer: request<PeersSnapshot, [key: string]>(1, ([key]) => [parsePeerKey(key)]),
  peersCopyKey: request<void, [key: string]>(1, ([key]) => [parsePeerKey(key)]),
  peersChooseFolder: request<{token: string; folder: string} | null>(0, none),
  peersIssueGrant: request<PeersSnapshot, [grant: GrantRequest]>(1, ([grant]) => [parseGrantRequest(grant)]),
  peersRenewGrant: request<PeersSnapshot, [id: string]>(1, ([id]) => [grantId(id)]),
  peersRevokeGrant: request<PeersSnapshot, [id: string]>(1, ([id]) => [grantId(id)]),
  peersScanTailnet: request<{found: number; snapshot: PeersSnapshot}>(0, none),
  peersSetTailscaleMode: request<PeersSnapshot, [mode: TailscaleMode]>(1, ([mode]) =>
    [oneOf(mode, ['off', 'system', 'builtin'] as const, 'Tailscale mode')]),
  peersSaveTailscaleSettings: request<PeersSnapshot, [hostname: string, sshRouting: boolean]>(2, ([hostname, sshRouting]) =>
    [arg(hostname, 'Tailscale hostname', 63, {empty: true}), flag(sshRouting, 'Tailscale SSH routing')]),
  peersSubmitTailscaleAuthKey: request<PeersSnapshot, [authKey: string]>(1, ([key]) =>
    [arg(key, 'Tailscale auth key', 512, {trim: true})]),
  peersTailscaleLogout: request<PeersSnapshot>(0, none),
  peersOpenTailscaleLogin: request<void>(0, none),
  peersCopyTailscaleLogin: request<void>(0, none),
  peersOpenFolder: request<PeersSnapshot, [peer: string, folder: string]>(2, ([peer, folder]) =>
    [parsePeerKey(peer), arg(folder, 'shared folder', MAX_TEXT)]),
  peersListFolder: request<PeersSnapshot, [screen: string, path: string]>(2, ([screen, path]) =>
    [screenId(screen, 'folder screen'), parseFolderPath(path)]),
  peersOpenFolderFile: request<PeersSnapshot, [screen: string, path: string]>(2, ([screen, path]) =>
    [screenId(screen, 'folder screen'), parseFolderPath(path, {file: true})]),
  peersFolderFileText: request<string | null, [screen: string, path: string]>(2, ([screen, path]) =>
    [screenId(screen, 'folder screen'), parseFolderPath(path, {file: true})]),
  peersSaveFolderFile: request<PeersSnapshot, [screen: string, path: string, content: string]>(3, ([screen, path, content]) => {
    if (typeof content !== 'string' || content.length > MAX_FILE_TEXT) throw new TypeError('Invalid file content');
    return [screenId(screen, 'folder screen'), parseFolderPath(path, {file: true}), content];
  }),
  peersCloseFolderFile: request<PeersSnapshot, [screen: string]>(1, ([screen]) => [screenId(screen, 'folder screen')]),
  peersCloseScreen: request<PeersSnapshot, [screen: string]>(1, ([screen]) => [screenId(screen)]),
  peersOpenRemoteSession: request<PeersSnapshot, [peer: string, session: string]>(2, ([peer, session]) =>
    [parsePeerKey(peer), arg(session, 'remote session', 256)]),
  peersRemoteTranscript: request<Transcript, [screen: string]>(1, ([screen]) => [screenId(screen, 'remote screen')]),
  peersSendRemotePrompt: request<void, [screen: string, text: string]>(2, ([screen, text]) => {
    if (typeof text !== 'string' || !text.trim() || text.length > 256 * 1024) throw new TypeError('Enter a message to send');
    return [screenId(screen, 'remote screen'), text];
  }),
  peersAnswerRemoteDecision: request<void, [screen: string, decision: string, values: string[], reason: string]>(4,
    ([screen, decision, values, reason]) => {
    if (!Array.isArray(values) || values.length > 64) throw new TypeError('Invalid answer');
    if (typeof reason !== 'string' || reason.length > 64 * 1024) throw new TypeError('Invalid answer');
    return [screenId(screen, 'remote screen'), arg(decision, 'decision', MAX_KEY), values.map(value => text(value, 'answer', 64 * 1024)), reason];
  }),
  peersForkRemoteSession: request<{sessionId: string; snapshot: PeersSnapshot}, [peer: string, session: string]>(2, ([peer, session]) =>
    [parsePeerKey(peer), arg(session, 'remote session', 256)]),
}, {
  gesture: {
    peersChooseFolder: 'Choosing a folder to share requires a user gesture.',
    peersIssueGrant: 'Creating a grant requires a user gesture.',
    peersRenewGrant: 'Renewing a grant requires a user gesture.',
    peersRevokeGrant: 'Revoking a grant requires a user gesture.',
    peersRemovePeer: 'Removing a peer requires a user gesture.',
    peersCopyKey: 'Copying a peer key requires a user gesture.',
    peersSubmitTailscaleAuthKey: 'Signing in to Tailscale requires a user gesture.',
    peersTailscaleLogout: 'Signing out of Tailscale requires a user gesture.',
    peersOpenTailscaleLogin: 'Opening the Tailscale sign-in link requires a user gesture.',
    peersCopyTailscaleLogin: 'Copying the Tailscale sign-in link requires a user gesture.',
    peersSaveFolderFile: "Saving a file on a peer requires a user gesture.",
    peersSendRemotePrompt: "Prompting a peer's session requires a user gesture.",
    peersAnswerRemoteDecision: "Answering a peer's decision requires a user gesture.",
  },
});
