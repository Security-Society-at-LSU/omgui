import {TileTabs} from '../../../ui/TileTabs';
import {client} from './client';
import {useSlots} from './slots';
import {Activity, Children, useEffect, useMemo, useRef, useState, type ReactNode, type SVGProps} from 'react';
import {DropdownMenu, DropdownMenuItem, DropdownMenuSubMenu} from '@astryxdesign/core/DropdownMenu';
import {Icon} from '@astryxdesign/core/Icon';
import {FolderIcon, PlusIcon} from '../../../ui/SidebarIcons';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import {PEERS_REFRESH_MS, PERMISSIONS, REMOTE_SESSION_REFRESH_MS} from '../shared/peers';
import type {PeerRow, PeersScreen, PeersSnapshot, Permission, ResourceRow, StatusLine} from '../shared/api';
import {isLatestNotice, type Transcript} from '../../transcript/shared/api';
import {remoteFeed} from '../../../ui/remoteFeed';
import {errorMessage} from '../../../app/shared/errorMessage';
import {
  arrangeContacts, chosenFolderResource, emptyGrantForm, formatBytes, folderCrumbs, grantRequest, joinFolderPath,
  keyProblem, PEER_SORTS, scanNotice, selectResource, type PeerSort,
} from './peersModel';

const peersFeed = remoteFeed(() => client().peersSnapshot(), PEERS_REFRESH_MS);
type PeerResult = PeersSnapshot | {found: number; snapshot: PeersSnapshot} | void;
type Work = () => Promise<PeerResult>;
type Command = (work: Work, success?: string, done?: () => void) => () => void;
type Confirmation = {kind: 'remove' | 'revoke'; id: string};

function Section({title, children, empty}: {title: string; children: ReactNode; empty?: string}) {
  return <VStack gap={2} as="section" aria-label={title}>
    <Heading level={3}>{title}</Heading>
    {empty && !Children.count(children) ? <Text color="secondary">{empty}</Text> : children}
  </VStack>;
}

function ItemCard({title, detail, children, confirmation}: {
  title: ReactNode; detail: ReactNode; children: ReactNode; confirmation?: ReactNode;
}) {
  return <Card className="peer-card">
    <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
      <VStack gap={1}>
        {title}
        <Text type="supporting" color="secondary">{detail}</Text>
      </VStack>
      <HStack gap={2} wrap="wrap">{children}</HStack>
    </HStack>
    {confirmation}
  </Card>;
}

function presence(online: boolean) {
  return <Badge label={online ? 'online' : 'offline'} variant={online ? 'success' : 'neutral'} />;
}

function alertText(error?: string | null) {
  return error && <Text role="alert" type="supporting" wordBreak="break-word" style={{color: 'var(--color-error)'}}>{error}</Text>;
}

function Line({line}: {line: StatusLine}) {
  return <Text type="supporting" color={line.tone === 'danger' || line.tone === 'ok' ? undefined : 'secondary'}
    style={{color: line.tone === 'danger' ? 'var(--color-error)' : line.tone === 'ok' ? 'var(--color-success)' : undefined}}>{line.text}</Text>;
}

function LaptopIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" {...props}>
    <rect x="4" y="4" width="16" height="12" rx="2" />
    <path d="M4 16 2 19q0 1 2 1h16q2 0 2-1l-2-3" />
  </svg>;
}

export function PeerMenu({remote, onNew, onManage, onOpen}: {
  remote: boolean; onNew: () => void; onManage: () => void; onOpen: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [snapshot, setSnapshot] = useState<PeersSnapshot>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (open) return peersFeed.subscribe(setSnapshot, setError);
  }, [open]);

  async function visit(load: () => Promise<PeersSnapshot>) {
    const version = peersFeed.version;
    setBusy(true);
    try {
      const next = await load();
      await peersFeed.commit(version, next);
      onOpen();
    } catch (cause) {
      setError(errorMessage(cause));
      setOpen(true);
    } finally {
      setBusy(false);
    }
  }

  const sessions = snapshot?.remoteSessions ?? [];
  const folders = snapshot?.sharedFolders ?? [];
  return <DropdownMenu placement="above" isMenuOpen={open} onOpenChange={setOpen}
    renderTrigger={trigger => <Button {...trigger} variant="ghost" size="sm" label={remote ? 'Remote' : 'Local'}
      className="composer-peers" icon={<Icon icon={LaptopIcon} size="sm" />} isLoading={busy} />}
    footer={error && <Text role="alert" type="supporting" className="action-error">{error}</Text>}>
    <DropdownMenuItem label="New local session" icon={<Icon icon={PlusIcon} size="sm" />} onClick={onNew} />
    {sessions.length > 0 && <DropdownMenuSubMenu label="Shared sessions" icon="viewColumns">
      {sessions.map(row => <DropdownMenuItem key={row.peer + ':' + row.id} label={row.title || row.id}
        description={row.peerName} isDisabled={!row.online || busy}
        onClick={() => void visit(() => client().peersOpenRemoteSession(row.peer, row.id))} />)}
    </DropdownMenuSubMenu>}
    {folders.length > 0 && <DropdownMenuSubMenu label="Shared folders" icon={<Icon icon={FolderIcon} size="sm" />}>
      {folders.map(row => <DropdownMenuItem key={row.peer + ':' + row.path} label={row.path}
        description={row.peerName} isDisabled={!row.online || busy}
        onClick={() => void visit(() => client().peersOpenFolder(row.peer, row.path))} />)}
    </DropdownMenuSubMenu>}
    <DropdownMenuItem label="Manage peers" icon="arrowsUpDown" onClick={onManage} />
  </DropdownMenu>;
}

export function PeersTile({request: viewRequest, onSessionForked}: {request?: {manage: boolean}; onSessionForked?: (session: string) => void}) {
  const [managing, setManaging] = useState(viewRequest?.manage ?? false);
  const handled = useRef(viewRequest);
  useEffect(() => {
    if (viewRequest && viewRequest !== handled.current) setManaging(viewRequest.manage);
    handled.current = viewRequest;
  }, [viewRequest]);
  const [snapshot, setSnapshot] = useState<PeersSnapshot>();
  const [readError, setReadError] = useState<string>();
  const [actionError, setActionError] = useState<{id?: string; message: string}>();
  const [notice, setNotice] = useState<string>();
  const [pending, setPending] = useState(0);
  const busy = pending > 0;
  const id = !managing && snapshot && snapshot.screen.kind !== 'panel' ? snapshot.screen.id : undefined;
  const error = actionError && actionError.id === id ? actionError.message : readError;
  const [filter, setFilter] = useState('');
  const [sort, setSort] = useState<PeerSort>('name');
  const [addKey, setAddKey] = useState('');
  const [addAddress, setAddAddress] = useState('');
  const [selectedPeer, setSelectedPeer] = useState<string>();
  const [renaming, setRenaming] = useState<{key: string; name: string}>();
  const [confirm, setConfirm] = useState<Confirmation>();
  const [folderPicked, setFolderPicked] = useState<ResourceRow>();
  const [form, setForm] = useState(emptyGrantForm);
  const [resourceFilter, setResourceFilter] = useState('');
  useEffect(() => peersFeed.subscribe(setSnapshot, setReadError), []);

  const command: Command = (work, success, done) => async () => {
    const started = peersFeed.version;
    setPending(count => count + 1);
    setActionError(undefined);
    setNotice(undefined);
    try {
      const result = await work();
      const next = result && 'found' in result ? result.snapshot : result;
      if (next) peersFeed.commit(started, next);
      else void peersFeed.refresh();
      setNotice(result && 'found' in result ? scanNotice(result.found) : success);
      done?.();
    } catch (cause) {
      setActionError({id, message: errorMessage(cause)});
    } finally {
      setPending(count => count - 1);
    }
  };

  const node = snapshot?.node;
  const own = node?.running ? node.key : undefined;
  const peers = useMemo(() => arrangeContacts(
    (snapshot?.peers ?? []).map(row => ({...row, seenMs: row.lastSeenMs})), filter, sort,
  ), [snapshot?.peers, filter, sort]);
  const nearby = useMemo(() => {
    const term = filter.trim().toLowerCase();
    const rows = snapshot?.nearby ?? [];
    return term ? rows.filter(row => [row.name, row.key, row.source].some(field => field.toLowerCase().includes(term))) : [...rows];
  }, [snapshot?.nearby, filter]);

  const selected = snapshot?.peers.find(peer => peer.key === selectedPeer);
  useEffect(() => {
    if (selectedPeer && !selected) {
      setSelectedPeer(undefined);
      setForm(emptyGrantForm);
    }
  }, [selectedPeer, selected]);

  const ownKeyProblem = keyProblem(addKey, own);
  const addValid = Boolean(addKey.trim()) && ownKeyProblem === null;

  const available = snapshot?.resources ?? [];
  const resources = folderPicked ? [folderPicked, ...available] : available;
  const pickedResource = resources.find(resource => resource.key === form.resource);
  const request = grantRequest(form, selectedPeer ?? null, pickedResource);
  const grants = snapshot?.grants ?? [];
  const selectedGrants = grants.filter(grant => grant.peer === selectedPeer);
  const received = grants.filter(grant => grant.direction === 'received');
  const resourceTerm = resourceFilter.trim().toLowerCase();
  const shownResources = resourceTerm ? resources.filter(resource => resource.label.toLowerCase().includes(resourceTerm)) : resources;

  const copyKey = (key: string) => command(() => client().peersCopyKey(key), 'Key copied');
  const openShared = (work: Work) => command(work, undefined, () => setManaging(false));
  const fork = (peer: string, session: string) => command(async () => {
    const result = await client().peersForkRemoteSession(peer, session);
    onSessionForked?.(result.sessionId);
  }, 'Forked into a session on this node');

  const clearConfirm = () => setConfirm(current => current === confirm ? undefined : current);
  function confirmation(kind: Confirmation['kind'], id: string) {
    if (confirm?.kind !== kind || confirm.id !== id) return null;
    const remove = kind === 'remove';
    const accept = remove
      ? command(() => client().peersRemovePeer(id), 'Peer removed', clearConfirm)
      : command(() => client().peersRevokeGrant(id), 'Grant revoked', clearConfirm);
    return <VStack gap={2}>
      <Text role="alert">{remove ? 'Remove this peer?' : 'Revoke this grant?'}</Text>
      <HStack gap={2} wrap="wrap">
        <Button label={`Confirm ${kind}`} variant="destructive" size="sm" isDisabled={busy} onClick={accept} />
        <Button label="Cancel" variant="ghost" size="sm" onClick={clearConfirm} />
      </HStack>
    </VStack>;
  }

  function peerCard(peer: PeerRow) {
    const edit = renaming?.key === peer.key ? renaming : undefined;
    const save = edit && command(() => client().peersRenamePeer(peer.key, edit.name), 'Peer renamed',
      () => setRenaming(current => current === edit ? undefined : current));
    function select() {
      setSelectedPeer(peer.key);
      setForm(emptyGrantForm);
      setResourceFilter('');
      setConfirm(undefined);
      setRenaming(undefined);
    }
    return <Card key={peer.key} className="peer-card">
      <VStack gap={1}>
        <HStack gap={2} wrap="wrap" vAlign="center">
          <Text weight="semibold">{peer.name}  {peer.key.slice(0, 12)}</Text>
          {presence(peer.online)}
          {peer.key === own && <Badge label="this node" variant="neutral" />}
        </HStack>
        <Text type="supporting" color="secondary">
          {peer.source} · last seen {peer.lastSeen} · {peer.appVersion || 'version unknown'} ({peer.relation}) · {peer.transport}
        </Text>
        <Text type="supporting" color="secondary">{peer.protocol}</Text>
        {!peer.hasAddress && <Text type="supporting" color="secondary">No saved address: this node can't connect to it until it connects here.</Text>}
        <HStack gap={2} wrap="wrap">
          <Button label="Copy full key" size="sm" variant="ghost" onClick={copyKey(peer.key)} />
          <Button label="Grants" size="sm" variant="ghost" onClick={select} />
          <Button label="Rename" size="sm" variant="ghost" onClick={() => setRenaming({key: peer.key, name: peer.name})} />
          <Button label="Remove" size="sm" variant="destructive" onClick={() => setConfirm({kind: 'remove', id: peer.key})} />
        </HStack>
        {edit && <HStack gap={2} wrap="wrap" vAlign="end">
          <TextInput label="Peer name" size="sm" value={edit.name} onEnter={save}
            onChange={name => setRenaming(current => current ? {...current, name} : current)} />
          <Button label="Save" size="sm" variant="primary" isDisabled={busy || !edit.name.trim()} onClick={save} />
          <Button label="Cancel" size="sm" variant="ghost" onClick={() => setRenaming(undefined)} />
        </HStack>}
        {confirmation('remove', peer.key)}
      </VStack>
    </Card>;
  }

  const current = snapshot?.screen;
  const shared = current && current.kind !== 'panel' && <SharedScreen key={`${current.kind}:${current.id}`} screen={current}
    busy={busy} command={command} error={error} fork={fork} />;
  return <VStack width="100%" height="100%" minHeight={0} gap={0} style={{minWidth: 0, overflowWrap: 'anywhere'}}>
    {shared && <HStack padding={2} style={{flexShrink: 0}}>
      <TileTabs label="Peers views" value={managing ? 'manage' : 'shared'} onChange={value => setManaging(value === 'manage')}
        options={[{value: 'manage', label: 'Manage peers'}, {value: 'shared', label: current.kind === 'folder' ? 'Shared folder' : 'Remote session'}]} />
    </HStack>}
    <Activity mode={managing ? 'hidden' : 'visible'}>{shared}</Activity>
    <Activity mode={shared && !managing ? 'hidden' : 'visible'}>
    <VStack as="section" aria-label="Peers" width="100%" height="100%" minHeight={0} padding={3} gap={3} isScrollable style={{minWidth: 0}}>
    <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
      <Heading level={2}>Peers</Heading>
      <Button label="Check peers now" size="sm" variant="secondary" isDisabled={busy} onClick={command(() => client().peersCheckPresence())} />
    </HStack>
    {alertText(error)}
    {notice && <Text role="status" type="supporting" style={{color: 'var(--color-success)'}}>{notice}</Text>}
    {!snapshot ? <Text color="secondary">Loading peers…</Text> : <>
      <VStack as="section" aria-label="This node" padding={3} gap={2}
        style={{background: 'var(--color-background-card)', borderRadius: 'var(--radius-element)'}}>
        <HStack gap={1} wrap="wrap" vAlign="center" hAlign="between">
          <Heading level={3}>This node</Heading>
          <Button label="Restart endpoint" size="sm" variant="ghost" isDisabled={busy}
            onClick={command(() => client().peersRestartNode(), 'Endpoint restarted')} />
        </HStack>
        {!node?.running
          ? <Text role="status" color="secondary">The peer node isn't running{node?.startError ? `: ${node.startError}` : ''}</Text>
          : <>
            <HStack gap={1} wrap="wrap" vAlign="center" hAlign="between">
              <Text type="code">{node.name} · {node.key.slice(0, 12)}</Text>
              <Button label="Copy key" size="sm" variant="ghost" onClick={copyKey(node.key)} />
            </HStack>
            <Line line={node.endpoint} />
            <Line line={node.lan} />
            <Text type="supporting" color="secondary">Key: {node.keySource} · version {node.appVersion}</Text>
          </>}
        {node?.notice && <Text type="supporting" color="secondary">{node.notice}</Text>}
      </VStack>
      <TailscaleForm tailscale={snapshot.tailscale} busy={busy} command={command} />

      <Section title="Saved peers">
        <HStack gap={2} wrap="wrap" vAlign="center">
          <VStack style={{flex: '1 1 9rem', minWidth: 0}}>
            <TextInput label="Filter peers" size="sm" isLabelHidden placeholder="Filter peers" width="100%" value={filter} onChange={setFilter} />
          </VStack>
          <Selector label="Sort" isLabelHidden size="sm" value={sort}
            options={PEER_SORTS.map(entry => ({label: entry.label, value: entry.value}))}
            onChange={value => setSort((value ?? 'name') as PeerSort)} />
        </HStack>
        {peers.length === 0
          ? <Text color="secondary">{filter.trim() ? 'No peers match this filter.' : 'No peers yet. Add one by its public key.'}</Text>
          : peers.map(peerCard)}
      </Section>

      <Section title="Discovered nearby" empty={filter.trim() ? 'No nearby nodes match this filter.' : 'No other nodes seen on the LAN or tailnet yet.'}>
        {nearby.map(row => <ItemCard key={row.key} title={<Text weight="semibold">{row.name}  {row.key.slice(0, 12)}</Text>}
          detail={`${row.source} · ${row.lastSeen} · ${row.appVersion || 'version unknown'} (${row.relation})`}>
          <Button label="Copy key" size="sm" variant="ghost" onClick={copyKey(row.key)} />
          <Button label="Add" size="sm" variant="secondary" isDisabled={busy} onClick={command(() => client().peersAddNearby(row.key), 'Peer added')} />
        </ItemCard>)}
      </Section>

      <Section title="Add by public key">
        <TextInput label="Public key" value={addKey} onChange={setAddKey} placeholder="ed25519/…" width="100%" />
        <TextInput label="Address (optional)" value={addAddress} onChange={setAddAddress} placeholder="host:port" width="100%" />
        {alertText(ownKeyProblem)}
        <HStack gap={2} hAlign="end">
          <Button label="Add peer" size="sm" variant="primary" isDisabled={busy || !addValid}
            onClick={command(() => client().peersAddPeer(addKey, addAddress), 'Peer added', () => {
              setAddKey(current => current === addKey ? '' : current);
              setAddAddress(current => current === addAddress ? '' : current);
            })} />
        </HStack>
      </Section>

      <Section title="Shared with you" empty="No peer has shared a session with this node.">
        {snapshot.remoteSessions.map(row => <ItemCard key={`${row.peer}:${row.id}`}
          title={<HStack gap={2} wrap="wrap" vAlign="center"><Text weight="semibold">{row.title}</Text>{presence(row.online)}</HStack>}
          detail={`${row.peerName} · ${row.harness} · ${row.access}`}>
          <Button label={row.canDrive ? 'Open and drive' : 'Open'} size="sm" variant="secondary" isDisabled={busy || !row.online}
            onClick={openShared(() => client().peersOpenRemoteSession(row.peer, row.id))} />
          {row.canFork && <Button label="Fork to this node" size="sm" variant="ghost" isDisabled={busy || !row.online} onClick={fork(row.peer, row.id)} />}
        </ItemCard>)}
      </Section>

      <Section title="Shared folders" empty="No peer has shared a folder with this node.">
        {snapshot.sharedFolders.map(row => <ItemCard key={`${row.peer}:${row.path}`}
          title={<Text weight="semibold" wordBreak="break-all">{row.path}</Text>}
          detail={`${row.peerName} · ${row.canWrite ? 'read, write' : 'read only'}`}>
          <Button label="Browse" size="sm" variant="secondary" isDisabled={!row.online}
            onClick={openShared(() => client().peersOpenFolder(row.peer, row.path))} />
        </ItemCard>)}
      </Section>

      <Section title={selected ? `Grants with ${selected.name}` : 'Grants'}>
        {!selected
          ? <Text color="secondary">Select a peer to manage grants.</Text>
          : <>
            {selectedGrants.length === 0
              ? <Text color="secondary">No grants with this peer yet.</Text>
              : selectedGrants.map(grant => <ItemCard key={grant.id}
                title={<Text>{grant.direction === 'given' ? 'Given' : 'Received'}: {grant.summary}</Text>}
                detail={(grant.reshare ? 're-share allowed' : 'no re-share') + (grant.ended ? ' · ended' : '')}
                confirmation={confirmation('revoke', grant.id)}>
                {grant.direction === 'given' && <Button label="Renew" size="sm" variant="ghost" isDisabled={busy}
                  onClick={command(() => client().peersRenewGrant(grant.id), 'Grant renewed')} />}
                {grant.direction === 'given' && !grant.ended && <Button label="Revoke" size="sm" variant="destructive" isDisabled={busy}
                  onClick={() => setConfirm({kind: 'revoke', id: grant.id})} />}
              </ItemCard>)}
            <Card>
              <VStack gap={2}>
                <Text weight="semibold">Create grant</Text>
                <TextInput label="Filter sessions, prompts, hosts" value={resourceFilter} onChange={setResourceFilter} width="100%" />
                <HStack gap={2} wrap="wrap" vAlign="end">
                  <Selector label="Resource" value={form.resource ?? undefined} width="100%"
                    options={shownResources.map(resource => ({label: resource.label, value: resource.key}))}
                    onChange={value => {
                      const resource = resources.find(entry => entry.key === value);
                      if (resource) { setForm(current => selectResource(current, resource)); setConfirm(undefined); }
                    }} hasSearch={resources.length > 8} />
                  <Button label="Choose folder…" size="sm" variant="ghost" isDisabled={busy} onClick={command(async () => {
                    const picked = await client().peersChooseFolder();
                    if (!picked) return;
                    const resource = chosenFolderResource(picked.token, picked.folder);
                    setFolderPicked(resource);
                    setForm(current => selectResource(current, resource));
                  })} />
                </HStack>
                {pickedResource?.prompt && <CheckboxInput label="Include every future session" size="sm" value={form.futureSessions}
                  onChange={futureSessions => setForm(current => ({...current, futureSessions}))} />}
                <Selector label="Permission" size="sm" value={form.permission}
                  options={PERMISSIONS.filter(permission => pickedResource?.permissions.includes(permission) ?? false)
                    .map(permission => ({label: permission, value: permission}))}
                  onChange={value => setForm(current => ({...current, permission: (value ?? 'view') as Permission}))} />
                {pickedResource?.ssh && <CheckboxInput label="Allow this peer to request SSH access through this node" size="sm"
                  value={form.sshConfirmed} onChange={sshConfirmed => setForm(current => ({...current, sshConfirmed}))} />}
                <HStack gap={2} wrap="wrap" vAlign="center">
                  <TextInput label="Lasts (hours)" size="sm" value={form.ttlHours} onChange={ttlHours => setForm(current => ({...current, ttlHours}))} />
                  <CheckboxInput label="Allow re-share" size="sm" value={form.reshare}
                    onChange={reshare => setForm(current => ({...current, reshare}))} />
                </HStack>
                <HStack hAlign="end">
                  <Button label="Create grant" size="sm" variant="primary" isDisabled={busy || !request}
                    onClick={request ? command(() => client().peersIssueGrant(request), 'Grant created', () => {
                      setForm(current => current === form ? emptyGrantForm : current);
                      clearConfirm();
                    }) : undefined} />
                </HStack>
              </VStack>
            </Card>
          </>}
      </Section>

      <Section title="Received grants" empty="No peer has granted this node anything.">
        {received.map(grant => <Text key={grant.id} type="supporting">From {grant.peerName}: {grant.summary}</Text>)}
      </Section>
    </>}
    </VStack>
    </Activity>
  </VStack>;
}

type Controls = {busy: boolean; command: Command};
type Folder = Extract<PeersScreen, {kind: 'folder'}>;
type Session = Extract<PeersScreen, {kind: 'remote'}>;

function SharedScreen({screen, error, fork, ...controls}: Controls & {
  screen: Folder | Session; error?: string; fork: (peer: string, session: string) => () => void;
}) {
  const {busy, command} = controls;
  const folder = screen.kind === 'folder';
  const title = folder ? screen.folder : screen.title;
  const label = folder ? 'Shared folder' : 'Remote session';
  const detail = folder ? `Shared by ${screen.peerName} · ${screen.canWrite ? 'read, write' : 'read only'}`
    : `${screen.peerName} · session ${screen.session} · ${screen.canDrive ? 'can drive' : 'view only'}`;

  return <VStack as="section" aria-label={`${label} ${title}`} width="100%" height="100%" minHeight={0}
    padding={3} gap={2} isScrollable style={{minWidth: 0}}>
    <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
      <VStack gap={1}>
        <Text as="h2" wordBreak="break-all">{title}</Text>
        <Text type="supporting" color="secondary">{detail}</Text>
      </VStack>
      <HStack gap={2} wrap="wrap">
        {folder ? <Button label="Refresh" size="sm" variant="secondary" isDisabled={busy}
          onClick={command(() => client().peersListFolder(screen.id, screen.path))} />
          : screen.canFork && <Button label="Fork to this node" size="sm" variant="secondary" isDisabled={busy} onClick={fork(screen.peer, screen.session)} />}
        <Button label="Close" size="sm" variant="ghost" isDisabled={busy} onClick={command(() => client().peersCloseScreen(screen.id))} />
      </HStack>
    </HStack>
    {!folder && screen.notice && <Text role="status" type="supporting" color="secondary">{screen.notice}</Text>}
    {alertText(error)}
    {folder ? <FolderContents screen={screen} {...controls} /> : <RemoteSession screen={screen} {...controls} />}
  </VStack>;
}

function FolderContents({screen, busy, command}: Controls & {screen: Folder}) {
  const {file, id} = screen;
  const crumbs = folderCrumbs(screen.folder, screen.path);
  const browse = (path: string) => command(() => client().peersListFolder(id, path));
  return <>
    <HStack gap={1} wrap="wrap" vAlign="center">
      {crumbs.map(([label, path], index) => <HStack key={`${path || 'root'}:${index}`} gap={1} vAlign="center">
        {index > 0 && <Text type="supporting" color="secondary">/</Text>}
        <Button label={label} size="sm" variant={index === crumbs.length - 1 ? 'secondary' : 'ghost'}
          isDisabled={busy} onClick={browse(path)} />
      </HStack>)}
    </HStack>
    {screen.entries.length === 0
      ? <Text color="secondary">This folder is empty.</Text>
      : <VStack gap={1}>
        {screen.entries.map(entry => {
          const path = joinFolderPath(screen.path, entry.name);
          return <HStack key={entry.name} gap={2} wrap="wrap" vAlign="center" hAlign="between">
            <Button label={entry.dir ? `${entry.name}/` : entry.name} size="sm" variant="ghost" isDisabled={busy}
              onClick={entry.dir ? browse(path) : command(() => client().peersOpenFolderFile(id, path))} />
            <Text type="supporting" color="secondary">{entry.dir ? 'folder' : formatBytes(entry.size)}</Text>
          </HStack>;
        })}
      </VStack>}
    {file
      ? <FolderFile key={`${file.binary}:${file.path}`} id={id} file={file} canWrite={screen.canWrite} busy={busy} command={command} />
      : <Text color="secondary">Pick a file to open it here.</Text>}
  </>;
}

function FolderFile({id, file, canWrite, busy, command}: Controls & {
  id: string; file: NonNullable<Folder['file']>; canWrite: boolean;
}) {
  const [text, setText] = useState<string | null>();
  const [draft, setDraft] = useState('');
  useEffect(() => {
    if (file.binary || (text != null && draft !== text)) return;
    setText(undefined);
    let cancelled = false;
    void client().peersFolderFileText(id, file.path).then(value => {
      if (cancelled) return;
      setText(value);
      setDraft(value ?? '');
    }, () => { if (!cancelled) setText(null); });
    return () => { cancelled = true; };
  }, [id, file.path, file.binary]);

  return <Card>
    <VStack gap={2}>
      <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
        <Text type="code" wordBreak="break-all">{file.path}</Text>
        <HStack gap={2} wrap="wrap">
          {canWrite && !file.binary && text != null && <Button label="Save" size="sm" variant="primary"
            isDisabled={busy || draft === text}
            onClick={command(() => client().peersSaveFolderFile(id, file.path, draft), 'File saved', () => setText(draft))} />}
          {canWrite && text == null && !file.binary && <Text type="supporting" color="secondary">View only</Text>}
          <Button label="Close file" size="sm" variant="ghost" isDisabled={busy} onClick={command(() => client().peersCloseFolderFile(id))} />
        </HStack>
      </HStack>
      {file.binary
        ? <Text color="secondary">Binary file, {formatBytes(file.size)}; no text preview.</Text>
        : text === undefined
          ? <Text color="secondary">Loading…</Text>
          : text === null
            ? <Text color="secondary">This file can't be shown as text.</Text>
            : canWrite
              ? <TextArea label="File text" value={draft} onChange={setDraft} rows={16} width="100%" />
              : <pre style={{whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', margin: 0}}>{text}</pre>}
    </VStack>
  </Card>;
}

function RemoteSession({screen, busy, command}: Controls & {screen: Session}) {
  const {MessageContent, DecisionCards} = useSlots();
  const [transcript, setTranscript] = useState<Transcript>();
  const [readError, setReadError] = useState<string>();
  const [draft, setDraft] = useState('');
  useEffect(() => remoteFeed(() => client().peersRemoteTranscript(screen.id), REMOTE_SESSION_REFRESH_MS)
    .subscribe(setTranscript, setReadError), [screen.id]);

  const send = draft.trim() ? command(() => client().peersSendRemotePrompt(screen.id, draft), undefined,
    () => setDraft(current => current === draft ? '' : current)) : undefined;

  return <>
    {alertText(readError)}
    {!transcript
      ? <Text color="secondary">Loading the replicated transcript…</Text>
      : <>
        {transcript.messages.length === 0 && transcript.decisions.length === 0
          ? <Text color="secondary">No messages yet.</Text>
          : <VStack gap={3}>
            {transcript.messages.map((message, index, messages) => <VStack key={message.id} gap={1}>
              <Text type="label" color="secondary">{message.role}</Text>
              <MessageContent role={message.role} text={message.text} sessionId={screen.session}
                activity={message.activity} autoExpandPreview={isLatestNotice(messages, index)} working={transcript.working} />
            </VStack>)}
            <DecisionCards decisions={transcript.decisions}
              onAnswer={(decision, values, reason) => client().peersAnswerRemoteDecision(screen.id, decision, values, reason)} />
          </VStack>}
        <Card>
          <VStack gap={2}>
            <TextArea label="Message" value={draft} onChange={setDraft} rows={3} width="100%"
              isDisabled={!screen.canDrive || busy} />
            <HStack hAlign="end">
              <Button label="Send" size="sm" variant="primary" isDisabled={!screen.canDrive || busy || !send} onClick={send} />
            </HStack>
          </VStack>
        </Card>
      </>}
  </>;
}

function TailscaleForm({tailscale, busy, command}: Controls & {tailscale: PeersSnapshot['tailscale']}) {
  const [authKey, setAuthKey] = useState('');
  const [showAuthKey, setShowAuthKey] = useState(false);
  const [settings, setSettings] = useState(tailscale);
  const source = useRef(tailscale);
  useEffect(() => {
    if (source.current.hostname === tailscale.hostname && source.current.sshRouting === tailscale.sshRouting) return;
    source.current = tailscale;
    setSettings(tailscale);
  }, [tailscale.hostname, tailscale.sshRouting]);
  const {hostname, sshRouting} = settings;
  const ready = tailscale.ready && !tailscale.applying;
  const scanDisabled = tailscale.mode === 'system' ? tailscale.systemOff : tailscale.builtin.state !== 'running';
  const scan = <Button label="Scan tailnet" size="sm" variant="ghost" isDisabled={busy || !ready || scanDisabled}
    onClick={command(() => client().peersScanTailnet())} />;
  return <VStack gap={2}>
    <HStack gap={2} wrap="wrap" vAlign="center" hAlign="between">
      <Heading level={3}>Tailscale</Heading>
      <Selector label="Tailscale mode" isLabelHidden variant="secondary" size="sm" isDisabled={tailscale.applying} value={tailscale.mode}
        options={[{label: 'Off', value: 'off'}, {label: 'System Tailscale', value: 'system'}, {label: 'Built-in Tailscale', value: 'builtin'}]}
        onChange={value => { if (value) command(() => client().peersSetTailscaleMode(value as typeof tailscale.mode))(); }} />
    </HStack>
    {tailscale.mode === 'off' && <Text type="supporting" color="secondary">Local networking works without an account.</Text>}
    {tailscale.mode === 'system' && <VStack gap={1}>
      <Line line={tailscale.system} />
      <HStack>{scan}</HStack>
    </VStack>}
    {tailscale.mode === 'builtin' && <VStack gap={1}>
      <Line line={tailscale.builtin} />
      {tailscale.systemDetected && <Text type="supporting" color="secondary">System Tailscale avoids registering a duplicate device on this tailnet.</Text>}
      {tailscale.builtin.hasAuthUrl && <HStack gap={2} wrap="wrap">
        <Button label="Sign in in browser" size="sm" variant="primary" isDisabled={busy}
          onClick={command(() => client().peersOpenTailscaleLogin())} />
        <Button label="Copy login URL" size="sm" variant="ghost" isDisabled={busy}
          onClick={command(() => client().peersCopyTailscaleLogin(), 'Login link copied')} />
      </HStack>}
      <HStack gap={2} wrap="wrap">
        <Button label={showAuthKey ? 'Hide auth key' : 'Use auth key'} size="sm" variant="ghost" onClick={() => setShowAuthKey(!showAuthKey)} />
        <Button label="Sign out" size="sm" variant="destructive" isDisabled={busy || !ready || tailscale.builtin.state === 'stopped'}
          onClick={command(() => client().peersTailscaleLogout(), 'Signed out of Tailscale')} />
        {scan}
      </HStack>
      {showAuthKey && <HStack gap={2} wrap="wrap" vAlign="end">
        <TextInput label="Tailscale auth key" type="password" value={authKey} onChange={setAuthKey} width="100%" />
        <Button label="Submit auth key" size="sm" variant="secondary" isDisabled={busy || !ready || !authKey.trim()}
          onClick={command(() => client().peersSubmitTailscaleAuthKey(authKey), 'Auth key submitted',
            () => setAuthKey(current => current === authKey ? '' : current))} />
      </HStack>}
      <Text type="supporting" color="secondary">Hostname</Text>
      <TextInput label="Tailscale hostname" isLabelHidden value={hostname} width="100%"
        onChange={hostname => setSettings(current => ({...current, hostname}))} />
      <CheckboxInput label="Route tailnet SSH hosts via built-in Tailscale" size="sm" value={sshRouting}
        onChange={sshRouting => setSettings(current => ({...current, sshRouting}))} />
      <HStack hAlign="end">
        <Button label="Save Tailscale settings" size="sm" variant="secondary" isDisabled={busy || tailscale.applying}
          onClick={command(() => client().peersSaveTailscaleSettings(hostname, sshRouting), 'Tailscale settings saved')} />
      </HStack>
      {alertText(tailscale.notice)}
    </VStack>}
  </VStack>;
}
