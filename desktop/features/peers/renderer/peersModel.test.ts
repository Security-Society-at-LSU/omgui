import assert from 'node:assert/strict';
import {test} from 'node:test';
import type {Permission, ResourceRow} from '../shared/api';
import {
  arrangeContacts, chosenFolderResource, emptyGrantForm, folderCrumbs, forkRemoteSession, formatBytes, grantRequest, joinFolderPath,
  keyProblem, saveFolderDraft, selectResource, type Contact,
} from './peersModel';

function contact(key: string, name: string, online: boolean, lastSeenMs: number | null, appVersion: string, source = 'LAN (mDNS)'): Contact {
  return {key, name, source, online, lastSeenMs, appVersion};
}

test('arrangeContacts filters by name, key or source and breaks ties by name then key', () => {
  const rows = [
    contact('bb', 'Zeta', true, 1, '2.0.0', 'Tailscale'),
    contact('aa', 'alpha', false, 5, '1.0.0'),
    contact('cc', 'Alpha', true, null, ''),
  ];
  assert.deepEqual(arrangeContacts(rows, '', 'name').map(row => row.key), ['aa', 'cc', 'bb']);
  assert.deepEqual(arrangeContacts(rows, 'tail', 'name').map(row => row.key), ['bb']);
  assert.deepEqual(arrangeContacts(rows, 'BB', 'name').map(row => row.key), ['bb']);
  assert.deepEqual(arrangeContacts(rows, '', 'online').map(row => row.key), ['cc', 'bb', 'aa']);
  assert.deepEqual(arrangeContacts(rows, '', 'seen').map(row => row.key), ['aa', 'bb', 'cc']);
  assert.deepEqual(arrangeContacts(rows, '', 'version').map(row => row.key), ['bb', 'aa', 'cc']);
  assert.deepEqual(rows.map(row => row.key), ['bb', 'aa', 'cc']);
});

test('keyProblem reports only shapes the node can accept and this node’s key', () => {
  const own = 'a'.repeat(64);
  const other = 'b'.repeat(64);
  assert.equal(keyProblem('', own), null);
  assert.equal(keyProblem('not-a-key', own), 'Invalid public key');
  assert.equal(keyProblem(other, own), null);
  assert.equal(keyProblem(`ed25519/${own}`, own), "This is this node's own key");
  assert.equal(keyProblem(`  ${own.toUpperCase()}  `, own), "This is this node's own key");
  assert.equal(keyProblem(other, undefined), null);
});

test('selecting a resource resets the permission and confirmations', () => {
  const ssh: ResourceRow = {key: '{"Ssh":{"host":"box"}}', label: 'box', permissions: ['view', 'drive'], initial: 'view', prompt: false, ssh: true};
  const session: ResourceRow = {key: '{"Session":{"id":"s"}}', label: 'session', permissions: ['fork', 'drive'], initial: 'fork', prompt: false, ssh: false};
  const form = {...emptyGrantForm, resource: session.key, permission: 'fork' as Permission, sshConfirmed: true, futureSessions: true};
  assert.equal(selectResource(form, session), form);
  assert.deepEqual(selectResource(form, ssh), {
    ...emptyGrantForm, resource: ssh.key, permission: 'view', sshConfirmed: false, futureSessions: false,
  });
});

test('grantRequest waits for a peer, a compatible permission and SSH confirmation', () => {
  const session: ResourceRow = {key: 'p', label: 'prompt', permissions: ['suggest', 'fork'], initial: 'fork', prompt: true, ssh: false};
  const ssh: ResourceRow = {key: 's', label: 'host', permissions: ['view'], initial: 'view', prompt: false, ssh: true};
  const form = {...emptyGrantForm, resource: 'p', permission: 'fork' as Permission, futureSessions: true};
  assert.equal(grantRequest(form, null, session), null);
  assert.equal(grantRequest(form, 'a'.repeat(64), session)?.futureSessions, true);
  assert.equal(grantRequest({...form, ttlHours: '0'}, 'a'.repeat(64), session), null);
  assert.equal(grantRequest({...form, ttlHours: '87601'}, 'a'.repeat(64), session), null);
  assert.equal(grantRequest({...form, permission: 'view'}, 'a'.repeat(64), session), null);
  assert.equal(grantRequest({...form, resource: 's', permission: 'view', sshConfirmed: false}, 'a'.repeat(64), ssh), null);
  assert.deepEqual(grantRequest({...form, resource: 's', permission: 'view', sshConfirmed: true}, 'a'.repeat(64), ssh), {
    peer: 'a'.repeat(64), resource: 's', permission: 'view', ttlHours: 24, reshare: false, futureSessions: false, sshConfirmed: true,
  });
});

test('a chosen folder is a folder row and paths stay beneath the share root', () => {
  const row = chosenFolderResource('pick-1', 'C:\\shared');
  assert.deepEqual(row, {key: 'pick-1', label: 'Folder C:\\shared', permissions: ['view', 'drive'], initial: 'view', prompt: false, ssh: false});
  assert.equal(joinFolderPath('', 'notes.md'), 'notes.md');
  assert.equal(joinFolderPath('docs', 'notes.md'), 'docs/notes.md');
  assert.deepEqual(folderCrumbs('/srv/share', ''), [['share', '']]);
  assert.deepEqual(folderCrumbs('C:\\shared', 'a/b'), [['shared', ''], ['a', 'a'], ['b', 'a/b']]);
});

test('formatBytes picks a readable unit', () => {
  assert.equal(formatBytes(0), '0 B');
  assert.equal(formatBytes(1023), '1023 B');
  assert.equal(formatBytes(1024), '1.0 KiB');
  assert.equal(formatBytes(1024 * 1024 * 12), '12 MiB');
});

test('two editors cannot overwrite a newer shared file or save over an in-flight write', async () => {
  let saved = 'original';
  const save = (base: string, draft: string) => saveFolderDraft('screen', 'notes.txt', base,
    async () => saved, async () => { saved = draft; });
  const first = save('original', 'first edit');
  await assert.rejects(save('original', 'overlap'), /Another tile/);
  await first;
  await assert.rejects(save('original', 'stale'), /file changed/);
  assert.equal(saved, 'first edit');
  await save('first edit', 'merged');
  assert.equal(saved, 'merged');
});

test('a completed fork refreshes history but only selects the new chat if navigation stayed put', async () => {
  const selected: string[] = [];
  let refreshes = 0;
  const navigation = {current: 1};
  const fork = (sessionId: string) => forkRemoteSession(async () => ({sessionId}), {
    navigation,
    select: session => selected.push(session),
    invalidateHistory: () => { refreshes++; },
  });
  const pending = fork('late');
  navigation.current++;
  await pending;
  assert.deepEqual(selected, []);
  assert.equal(refreshes, 1);

  await fork('current');
  assert.deepEqual(selected, ['current']);
  assert.equal(refreshes, 2);
});
