import {client} from './client';
import {useState} from 'react';
import {
  Banner, Button, DropdownMenu, DropdownMenuDivider, DropdownMenuItem, DropdownMenuRadioGroup,
  DropdownMenuRadioItem, DropdownMenuSubMenu, HStack, Icon, Spinner, Text, TextInput, VStack,
} from '@astryxdesign/core';
import {ActionDialog} from '../../../ui/TileDialog';
import type {ProfileSummary} from '../shared/api';
import {copyProfileName} from './profilesModel';
import {useProfileEditor} from './profilesStore';
import './profiles.css';

interface ProfilesPanelProps {
  switchProfile: (slug: string) => Promise<boolean>;
  toggleLayoutLock: () => void;
  changes: readonly string[];
  blocked: boolean;
  saving: boolean;
  save: () => void;
  discard: () => void;
  saveAs: (name: string) => Promise<void>;
}

const banner = {container: 'section', collapsible: false} as const;
const titles = {
  rename: 'Rename profile', copy: 'Duplicate profile', saveAs: 'Save as a new profile', preview: 'Chat-first preview', delete: 'Delete profile',
};
type ProfileEdit = {slug: string; kind: keyof typeof titles; initialName: string};

export function ProfilesPanel({switchProfile, toggleLayoutLock, changes, blocked, saving, save, discard, saveAs}: ProfilesPanelProps) {
  const {snapshot, error, loading, busy: working, notice, setError, mutate, update, createProfile, refresh} = useProfileEditor();
  const busy = working || saving;
  const [discarding, setDiscarding] = useState(false);
  const [editing, setEditing] = useState<ProfileEdit>();
  const [imported, setImported] = useState<string>();
  const active = snapshot?.active;
  const profiles = snapshot?.profiles ?? [];
  const otherProfiles = profiles.filter(row => !row.isActive);
  const profile = (slug: string) => profiles.find(row => row.slug === slug);
  const deleting = editing?.kind === 'delete' ? profile(editing.slug) : undefined;
  const dialog = editing?.kind === 'delete' && !deleting ? undefined : editing;
  const close = () => setEditing(undefined);

  const switchTo = (slug: string) => void mutate(async () => {
    if (!await switchProfile(slug)) return;
    if (imported === slug) setImported(undefined);
    return `Switched to profile ${profile(slug)?.name ?? slug}.`;
  });

  const edit = (slug: string, kind: ProfileEdit['kind']) => {
    setError(undefined);
    const name = profile(slug)?.name ?? slug;
    const initialName = kind === 'copy' || kind === 'saveAs' ? copyProfileName(profiles, slug) :
      kind === 'preview' ? `${name} Chat-first Preview` : name;
    setEditing({slug, kind, initialName});
  };

  const submit = (name: string) => {
    if (!editing || busy) return;
    const {slug, kind} = editing;
    if (kind === 'rename') return void update(() => client().profilesRename(slug, name), undefined, close);
    if (kind === 'delete') return void update(() => client().profilesDelete(slug), `Deleted profile ${slug}.`, close);
    if (kind === 'saveAs') {
      return void mutate(async () => {
        await saveAs(name);
        close();
        return `Saved as ${name}.`;
      });
    }
    void createProfile({name, sourceSlug: slug, chatFirstPreview: kind === 'preview'}, close);
  };

  const importProfile = () => void mutate(async commit => {
    const result = await client().profilesImport();
    if (!result) return;
    commit(result.snapshot);
    setImported(result.slug);
    return [`Imported profile ${result.slug}`, ...result.warnings].join('. ');
  });

  const exportProfile = (slug: string) => void mutate(async () => {
    const result = await client().profilesExport(slug);
    return result ? [`Exported profile ${slug} to ${result.path}`, ...result.warnings].join('. ') : undefined;
  });

  const editItems = (slug: string, current: boolean) => <>
    <DropdownMenuItem label="Duplicate…" isDisabled={current && !active} onClick={() => edit(slug, 'copy')} />
    <DropdownMenuItem label="Rename…" onClick={() => edit(slug, 'rename')} />
    <DropdownMenuItem label="Make chat-first preview…" isDisabled={current && !active} onClick={() => edit(slug, 'preview')} />
    {!current && <DropdownMenuItem label="Delete…" variant="destructive" onClick={() => edit(slug, 'delete')} />}
  </>;

  return (
    <VStack as="section" aria-label="Profiles" gap={2}>
      <HStack gap={1} vAlign="center" wrap="wrap">
        {snapshot ? <>
          <DropdownMenu alignment="start" renderTrigger={trigger => (
            <Button {...trigger} className="workspace-profile-picker" label="Switch profile" size="sm"
              isDisabled={busy} variant="secondary" endContent={<Icon icon="chevronDown" />}>
              {active?.name ?? snapshot.activeSlug}
            </Button>
          )}>
            <DropdownMenuRadioGroup label="Profile" value={snapshot.activeSlug} onChange={slug => switchTo(slug)}>
              {profiles.map(row => <DropdownMenuRadioItem key={row.slug} value={row.slug}
                label={row.name} description={row.slug} isDisabled={busy} />)}
            </DropdownMenuRadioGroup>
          </DropdownMenu>
          <Button label="Save" size="sm" variant="primary" isLoading={saving}
            isDisabled={busy || blocked || !active || !changes.length} onClick={save} />
          <Button label="Save as…" size="sm" variant="secondary" isDisabled={busy || !active}
            onClick={() => edit(snapshot.activeSlug, 'saveAs')} />
          <Button label="Discard" size="sm" variant="ghost" isDisabled={busy || !changes.length} onClick={() => setDiscarding(true)} />
        </> : loading && <Spinner label="Loading profiles…" />}
        <DropdownMenu alignment="end" renderTrigger={trigger => (
          <Button {...trigger} label="Profile actions" variant="ghost" size="sm" isIconOnly
            tooltip="Profile actions" icon={<Icon icon="moreHorizontal" />} isDisabled={busy} />
        )}>
          {snapshot && editItems(snapshot.activeSlug, true)}
          {otherProfiles.length > 0 && <DropdownMenuSubMenu label="Other profiles">
            {otherProfiles.map(row => <DropdownMenuSubMenu key={row.slug} label={row.name} description={row.slug}>
              {editItems(row.slug, false)}
            </DropdownMenuSubMenu>)}
          </DropdownMenuSubMenu>}
          <DropdownMenuDivider />
          <DropdownMenuItem label="Lock or unlock layout" onClick={toggleLayoutLock} />
          <DropdownMenuDivider />
          <DropdownMenuItem label="Import…" onClick={importProfile} />
          <DropdownMenuItem label="Export…" isDisabled={!snapshot} onClick={() => snapshot && exportProfile(snapshot.activeSlug)} />
          <DropdownMenuItem label="Open folder" isDisabled={!active} onClick={() => void mutate(() => client().profilesOpenFolder())} />
          <DropdownMenuItem label="Refresh" isDisabled={loading} onClick={() => void refresh()} />
        </DropdownMenu>
      </HStack>

      {active && <Text type="supporting" role="status">
        {saving ? 'Saving…' : changes.length ? `Unsaved changes: ${changes.join(', ')}` : 'All changes saved'}
      </Text>}
      {error && !dialog && <Banner {...banner} status="error" role="alert"
        title="Profile action failed" description={error} />}
      {snapshot?.activeError && <Banner {...banner} status="warning" role="alert"
        title={`Can't load profile ${snapshot.activeSlug}`} description={snapshot.activeError} />}
      {snapshot && snapshot.notices.length > 0 && <Banner {...banner} status="warning" role="status"
        title="Profile notices" description={snapshot.notices.join('. ')} />}
      {notice && <Banner {...banner} status="info" role="status" title={notice} />}
      {imported && snapshot?.activeSlug !== imported && (
        <HStack gap={2} wrap="wrap">
          <Button label="Switch now" size="sm" isDisabled={busy} onClick={() => switchTo(imported)} />
          <Button label="Dismiss" size="sm" variant="ghost" onClick={() => setImported(undefined)} />
        </HStack>
      )}

      {discarding && <ActionDialog title="Discard changes?" width="min(90vw, 26rem)" onCancel={() => setDiscarding(false)}
        confirm={{label: 'Discard', variant: 'destructive', size: 'sm', isDisabled: busy, onClick: () => {
          setDiscarding(false);
          discard();
        }}}>
        <Text as="p">{active?.name ?? 'This profile'} goes back to how it was last saved: {changes.join(', ')}.</Text>
        {changes.includes('layout') && <Text as="p">Tiles you moved return to their saved places, and detached tiles close.</Text>}
      </ActionDialog>}

      {dialog && <ProfileDialog key={`${dialog.kind}:${dialog.slug}`} editing={dialog} deleting={deleting}
        busy={busy} error={error} close={close} submit={submit} />}
    </VStack>
  );
}

function ProfileDialog({editing, deleting, busy, error, close, submit}: {
  editing: ProfileEdit; deleting?: ProfileSummary; busy: boolean; error?: string;
  close: () => void; submit: (name: string) => void;
}) {
  const [draft, setDraft] = useState(editing.initialName);
  const name = draft.trim();
  const save = () => {
    if (deleting || name) submit(name);
  };
  return (
    <ActionDialog title={titles[editing.kind]} width="min(90vw, 26rem)" onCancel={close} showClose
      confirm={{
        label: deleting ? 'Delete' : 'Save',
        variant: deleting ? 'destructive' : 'primary',
        size: 'sm',
        isLoading: busy,
        isDisabled: !deleting && !name,
        onClick: save,
      }}>
      {deleting ? <Text as="p">Delete profile {deleting.name}?</Text> :
        <TextInput label="Profile name" value={draft} hasAutoFocus isDisabled={busy}
          onChange={setDraft} onEnter={save} />}
      {error && <Text role="alert" className="preferences-error">{error}</Text>}
    </ActionDialog>
  );
}
