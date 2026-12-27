import {client} from './client';
import {useState} from 'react';
import {
  Banner, Button, DropdownMenu, DropdownMenuDivider, DropdownMenuItem, DropdownMenuRadioGroup,
  DropdownMenuRadioItem, DropdownMenuSubMenu, HStack, Icon, Spinner, Text, TextInput, VStack,
} from '@astryxdesign/core';
import {ActionDialog} from '../../../ui/TileDialog';
import type {ProfileLayout, ProfileSummary} from '../shared/api';
import {copyProfileName} from './profilesModel';
import {UnreadableProfile, useProfileEditor} from './profilesStore';
import './profiles.css';

interface ProfilesPanelProps {
  switchProfile: (slug: string, discardFrom?: string) => Promise<void>;
  applyLayout: (layout: ProfileLayout, slug: string) => void;
  currentLayout: () => {layout: ProfileLayout; profileSlug?: string; saved: () => void} | undefined;
  openTemplates: (name: string) => void;
  toggleLayoutLock: () => void;
}

const banner = {container: 'section', collapsible: false} as const;
const titles = {
  rename: 'Rename profile', copy: 'Save profile as', preview: 'Chat-first preview', delete: 'Delete profile',
};
type ProfileEdit = {slug: string; kind: keyof typeof titles; initialName: string};

export function ProfilesPanel({switchProfile, applyLayout, currentLayout, openTemplates, toggleLayoutLock}: ProfilesPanelProps) {
  const {snapshot, error, loading, busy, notice, setError, mutate, update, createProfile, refresh} = useProfileEditor();
  const [editing, setEditing] = useState<ProfileEdit>();
  const [recovery, setRecovery] = useState<{from: string; to: string}>();
  const [imported, setImported] = useState<string>();
  const active = snapshot?.active;
  const profiles = snapshot?.profiles ?? [];
  const otherProfiles = profiles.filter(row => !row.isActive);
  const profile = (slug: string) => profiles.find(row => row.slug === slug);
  const deleting = editing?.kind === 'delete' ? profile(editing.slug) : undefined;
  const dialog = editing?.kind === 'delete' && !deleting ? undefined : editing;
  const close = () => setEditing(undefined);

  const switchTo = (slug: string, discardFrom?: string) => void mutate(async () => {
    try {
      await switchProfile(slug, discardFrom);
    } catch (cause) {
      if (!(cause instanceof UnreadableProfile)) throw cause;
      setRecovery({from: cause.slug, to: slug});
      return;
    }
    if (imported === slug) setImported(undefined);
    return `Switched to profile ${profile(slug)?.name ?? slug}.`;
  });

  const edit = (slug: string, kind: ProfileEdit['kind']) => {
    setError(undefined);
    const name = profile(slug)?.name ?? slug;
    const initialName = kind === 'copy' ? copyProfileName(profiles, slug) :
      kind === 'preview' ? `${name} Chat-first Preview` : name;
    setEditing({slug, kind, initialName});
  };

  const submit = (name: string) => {
    if (!editing || busy) return;
    const {slug, kind} = editing;
    if (kind === 'rename') return void update(() => client().profilesRename(slug, name), undefined, close);
    if (kind === 'delete') return void update(() => client().profilesDelete(slug), `Deleted profile ${slug}.`, close);
    const layout = kind === 'copy' && slug === snapshot?.activeSlug ? currentLayout()?.layout : undefined;
    void createProfile({name, sourceSlug: slug, chatFirstPreview: kind === 'preview', ...(layout ? {layout} : {})}, close);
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

  const saveLayout = () => {
    const current = currentLayout();
    if (!current || !active) return;
    if (current.profileSlug !== active.slug) return setError('The layout belongs to another profile. Use Save profile as to keep it.');
    void update(() => client().profilesSaveLayout(active.slug, current.layout), 'Layout saved.', current.saved);
  };

  const editItems = (slug: string, current: boolean) => <>
    <DropdownMenuItem label={current ? 'Save profile as…' : 'Duplicate…'} isDisabled={current && !active} onClick={() => edit(slug, 'copy')} />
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
          <Button className="workspace-save-layout" label="Save current layout" size="sm" variant="primary"
            isDisabled={busy || !active} onClick={saveLayout}>
            Save layout
          </Button>
          <Button label="Layout templates" size="sm" variant="ghost" isIconOnly icon={<Icon icon="viewColumns" />}
            tooltip="Layout templates" isDisabled={busy || !active} onClick={() => openTemplates('')} />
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
          <DropdownMenuItem label="Apply saved layout" isDisabled={!active} onClick={() => { if (active) applyLayout(active.layout, active.slug); }} />
          <DropdownMenuItem label="Lock or unlock layout" onClick={toggleLayoutLock} />
          <DropdownMenuDivider />
          <DropdownMenuItem label="Import…" onClick={importProfile} />
          <DropdownMenuItem label="Export…" isDisabled={!snapshot} onClick={() => snapshot && exportProfile(snapshot.activeSlug)} />
          <DropdownMenuItem label="Open folder" isDisabled={!active} onClick={() => void mutate(() => client().profilesOpenFolder())} />
          <DropdownMenuItem label="Refresh" isDisabled={loading} onClick={() => void refresh()} />
        </DropdownMenu>
      </HStack>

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

      {recovery && (
        <ActionDialog title="Switch without saving?" width="min(90vw, 26rem)" onCancel={() => setRecovery(undefined)}
          confirm={{label: 'Discard layout and switch', variant: 'destructive', size: 'sm', isDisabled: busy, onClick: () => {
            setRecovery(undefined);
            switchTo(recovery.to, recovery.from);
          }}}>
          <Text as="p">Can’t load {recovery.from}. Switching to {profile(recovery.to)?.name ?? recovery.to} will discard
            your unsaved layout changes. The profile file will stay untouched.</Text>
        </ActionDialog>
      )}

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
