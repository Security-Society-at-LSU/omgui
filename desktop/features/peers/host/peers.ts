import {randomUUID} from 'node:crypto';
import type {BrowserWindow} from 'electron';
import {
  CHOSEN_FOLDER, parseFolderFileText, parsePeersFork, parsePeersScan, parsePeersSnapshot,
  peersRequests as requests,
} from '../shared/api';
import {parseTranscript} from '../../transcript/shared/api';
import type {ClientHandle, DesktopHandle, Owners} from '../../../app/host/api';

export interface PeersNative {
  peersSnapshot(dataDir: string, owner: string): Promise<string>;
  peersCheckPresence(dataDir: string, owner: string): Promise<string>;
  peersRestartNode(dataDir: string, owner: string): Promise<string>;
  peersAddPeer(dataDir: string, owner: string, key: string, address: string): Promise<string>;
  peersAddNearby(dataDir: string, owner: string, key: string): Promise<string>;
  peersRenamePeer(dataDir: string, owner: string, key: string, name: string): Promise<string>;
  peersRemovePeer(dataDir: string, owner: string, key: string): Promise<string>;
  peersIssueGrant(dataDir: string, owner: string, input: string, chosenFolder?: string | null): Promise<string>;
  peersRenewGrant(dataDir: string, owner: string, grant: string): Promise<string>;
  peersRevokeGrant(dataDir: string, owner: string, grant: string): Promise<string>;
  peersScanTailnet(dataDir: string, owner: string): Promise<string>;
  peersSetTailscaleMode(dataDir: string, owner: string, mode: string): Promise<string>;
  peersSaveTailscaleSettings(dataDir: string, owner: string, hostname: string, sshRouting: boolean): Promise<string>;
  peersSubmitTailscaleAuthKey(dataDir: string, owner: string, authKey: string): Promise<string>;
  peersTailscaleLogout(dataDir: string, owner: string): Promise<string>;
  peersTailscaleAuthUrl(dataDir: string): Promise<string | null | undefined>;
  peersOpenFolder(dataDir: string, owner: string, peer: string, folder: string): Promise<string>;
  peersListFolder(dataDir: string, owner: string, screen: string, path: string): Promise<string>;
  peersOpenFolderFile(dataDir: string, owner: string, screen: string, path: string): Promise<string>;
  peersFolderFileText(dataDir: string, owner: string, screen: string, path: string): Promise<string | null | undefined>;
  peersSaveFolderFile(dataDir: string, owner: string, screen: string, path: string, content: string): Promise<string>;
  peersCloseFolderFile(dataDir: string, owner: string, screen: string): Promise<string>;
  peersCloseScreen(dataDir: string, owner: string, screen: string): Promise<string>;
  peersOpenRemoteSession(dataDir: string, owner: string, peer: string, session: string): Promise<string>;
  peersRemoteTranscript(dataDir: string, owner: string, screen: string): Promise<string>;
  peersSendRemotePrompt(dataDir: string, owner: string, screen: string, text: string): Promise<void>;
  peersAnswerRemoteDecision(dataDir: string, owner: string, screen: string, decision: string, values: string[], reason: string): Promise<void>;
  peersForkRemoteSession(dataDir: string, owner: string, peer: string, session: string): Promise<string>;
  peersRelease(dataDir: string, owner: string): Promise<void>;
}

export const PEERS_NATIVE_EXPORTS = [
  'peersSnapshot', 'peersCheckPresence', 'peersRestartNode', 'peersAddPeer', 'peersAddNearby', 'peersRenamePeer', 'peersRemovePeer',
  'peersIssueGrant', 'peersRenewGrant', 'peersRevokeGrant', 'peersScanTailnet', 'peersSetTailscaleMode', 'peersSaveTailscaleSettings',
  'peersSubmitTailscaleAuthKey', 'peersTailscaleLogout', 'peersTailscaleAuthUrl', 'peersOpenFolder', 'peersListFolder',
  'peersOpenFolderFile', 'peersFolderFileText', 'peersSaveFolderFile', 'peersCloseFolderFile', 'peersCloseScreen',
  'peersOpenRemoteSession', 'peersRemoteTranscript', 'peersSendRemotePrompt', 'peersAnswerRemoteDecision', 'peersForkRemoteSession',
  'peersRelease',
] as const satisfies readonly (keyof PeersNative)[];

interface PeersHostDeps {
  chooseFolder(window: BrowserWindow): Promise<string | null>;
  openExternal(url: string): Promise<void>;
  writeClipboard(text: string): void;
}

export function tailscaleLoginUrl(url: string | null | undefined): string {
  if (!url) throw new Error('Tailscale has no sign-in link right now. Refresh and try again.');
  let parsed: URL;
  try { parsed = new URL(url); }
  catch { throw new Error('Tailscale returned an invalid sign-in link.'); }
  if (parsed.protocol !== 'https:') throw new Error('Tailscale returned an invalid sign-in link.');
  return parsed.href;
}

const PICKER_TTL_MS = 10 * 60_000;
type PickerResult = {window: BrowserWindow; path: string; expires: number};

export function registerPeers(handle: DesktopHandle, client: ClientHandle, native: PeersNative, dataDir: string, owners: Owners,
  deps: PeersHostDeps) {
  const pickers = new Map<string, PickerResult>();
  const snapshot = async (json: Promise<string>) => parsePeersSnapshot(await json);

  client(requests.peersSnapshot, owner => snapshot(native.peersSnapshot(dataDir, owners.get(owner))));
  client(requests.peersCheckPresence, owner => snapshot(native.peersCheckPresence(dataDir, owners.get(owner))));
  handle(requests.peersRestartNode, owner => snapshot(native.peersRestartNode(dataDir, owners.get(owner))), {effect: 'network'});
  handle(requests.peersAddPeer, (owner, key, address) => snapshot(native.peersAddPeer(dataDir, owners.get(owner), key, address)));
  handle(requests.peersAddNearby, (owner, key) => snapshot(native.peersAddNearby(dataDir, owners.get(owner), key)));
  handle(requests.peersRenamePeer, (owner, key, name) => snapshot(native.peersRenamePeer(dataDir, owners.get(owner), key, name)));
  handle(requests.peersRemovePeer, (owner, key) => snapshot(native.peersRemovePeer(dataDir, owners.get(owner), key)));
  handle(requests.peersCopyKey, async (_window, key) => { deps.writeClipboard(key); });
  handle(requests.peersChooseFolder, async window => {
    const folder = await deps.chooseFolder(window);
    if (!folder) return null;
    const now = Date.now();
    for (const [token, pick] of pickers) if (pick.window === window || pick.expires <= now) pickers.delete(token);
    const token = `pick-${randomUUID()}`;
    pickers.set(token, {window, path: folder, expires: now + PICKER_TTL_MS});
    return {token, folder};
  });
  handle(requests.peersIssueGrant, async (window, grant) => {
    const picked = pickers.get(grant.resource);
    if (!picked) {
      if (grant.resource === CHOSEN_FOLDER || grant.resource.startsWith('pick-')) throw new Error('Choose a folder to share first.');
      return snapshot(native.peersIssueGrant(dataDir, owners.get(window), JSON.stringify(grant), null));
    }
    pickers.delete(grant.resource);
    if (picked.window !== window || picked.expires <= Date.now()) throw new Error('Choose a folder to share first.');
    const input = {...grant, resource: CHOSEN_FOLDER};
    return snapshot(native.peersIssueGrant(dataDir, owners.get(window), JSON.stringify(input), picked.path));
  });
  handle(requests.peersRenewGrant, (owner, id) => snapshot(native.peersRenewGrant(dataDir, owners.get(owner), id)));
  handle(requests.peersRevokeGrant, (owner, id) => snapshot(native.peersRevokeGrant(dataDir, owners.get(owner), id)));
  handle(requests.peersScanTailnet, async owner => parsePeersScan(await native.peersScanTailnet(dataDir, owners.get(owner))));
  handle(requests.peersSetTailscaleMode, (owner, mode) => snapshot(native.peersSetTailscaleMode(dataDir, owners.get(owner), mode)), {effect: 'network'});
  handle(requests.peersSaveTailscaleSettings, (owner, hostname, sshRouting) =>
    snapshot(native.peersSaveTailscaleSettings(dataDir, owners.get(owner), hostname, sshRouting)), {effect: 'network'});
  handle(requests.peersSubmitTailscaleAuthKey, (owner, authKey) => snapshot(native.peersSubmitTailscaleAuthKey(dataDir, owners.get(owner), authKey)), {effect: 'network'});
  handle(requests.peersTailscaleLogout, owner => snapshot(native.peersTailscaleLogout(dataDir, owners.get(owner))), {effect: 'network'});
  handle(requests.peersOpenTailscaleLogin, async () => {
    const url = tailscaleLoginUrl(await native.peersTailscaleAuthUrl(dataDir));
    try { await deps.openExternal(url); }
    catch { throw new Error('The browser did not open; copy the sign-in link instead.'); }
  });
  handle(requests.peersCopyTailscaleLogin, async () => {
    deps.writeClipboard(tailscaleLoginUrl(await native.peersTailscaleAuthUrl(dataDir)));
  });
  client(requests.peersOpenFolder, (owner, peer, folder) => snapshot(native.peersOpenFolder(dataDir, owners.get(owner), peer, folder)));
  client(requests.peersOpenRemoteSession, (owner, peer, session) => snapshot(native.peersOpenRemoteSession(dataDir, owners.get(owner), peer, session)));
  client(requests.peersListFolder, (owner, screen, path) => snapshot(native.peersListFolder(dataDir, owners.get(owner), screen, path)));
  client(requests.peersOpenFolderFile, (owner, screen, path) => snapshot(native.peersOpenFolderFile(dataDir, owners.get(owner), screen, path)));
  client(requests.peersFolderFileText, async (owner, screen, path) =>
    parseFolderFileText(await native.peersFolderFileText(dataDir, owners.get(owner), screen, path)));
  client(requests.peersSaveFolderFile, (owner, screen, path, content) =>
    snapshot(native.peersSaveFolderFile(dataDir, owners.get(owner), screen, path, content)));
  client(requests.peersCloseFolderFile, (owner, screen) => snapshot(native.peersCloseFolderFile(dataDir, owners.get(owner), screen)));
  client(requests.peersCloseScreen, (owner, screen) => snapshot(native.peersCloseScreen(dataDir, owners.get(owner), screen)));
  client(requests.peersRemoteTranscript, async (owner, screen) =>
    parseTranscript(await native.peersRemoteTranscript(dataDir, owners.get(owner), screen)));
  client(requests.peersSendRemotePrompt, (owner, screen, text) => native.peersSendRemotePrompt(dataDir, owners.get(owner), screen, text));
  client(requests.peersAnswerRemoteDecision, (owner, screen, decision, values, reason) =>
    native.peersAnswerRemoteDecision(dataDir, owners.get(owner), screen, decision, values, reason));
  client(requests.peersForkRemoteSession, async (owner, peer, session) =>
    parsePeersFork(await native.peersForkRemoteSession(dataDir, owners.get(owner), peer, session)));
  return (owner: object) => {
    const token = owners.release(owner);
    if (!token) return;
    void native.peersRelease(dataDir, token).catch(error => console.warn('Closing peer screen failed:', error));
  };
}
