import {client} from './client';
import {useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {DropdownMenu, DropdownMenuDivider, DropdownMenuItem, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSubMenu} from '@astryxdesign/core/DropdownMenu';
import {Icon} from '@astryxdesign/core/Icon';
import {Dialog, DialogHeader} from '../../../ui/TileDialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {ProfileLayout} from '../shared/api';
import {copyProfileName} from './profilesModel';
import {useProfileManagement} from './profilesStore';
import './profiles.css';

interface ProfilesPanelProps {
  switchProfile: (slug: string) => Promise<void>;
  applyLayout: (layout: ProfileLayout) => void;
  currentLayout: () => ProfileLayout | undefined;
  openTemplates: (name: string) => void;
  toggleLayoutLock: () => void;
}

const titles = {
  rename: 'Rename profile', copy: 'Save profile as', preview: 'Chat-first preview', delete: 'Delete profile',
};
type ProfileEdit = {slug: string; kind: keyof typeof titles; draft: string};

export function ProfilesPanel({switchProfile, applyLayout, currentLayout, openTemplates, toggleLayoutLock}: ProfilesPanelProps) {
  const {snapshot, error, loading, busy, notice, setError, mutate, createProfile, refresh} = useProfileManagement();
  const [editing, setEditing] = useState<ProfileEdit>();
  const [imported, setImported] = useState<string>();
  const active = snapshot?.active;
  const profiles = snapshot?.profiles ?? [];
  const otherProfiles = profiles.filter(row => !row.isActive);
  const profile = (slug: string) => profiles.find(row => row.slug === slug);
  const deleting = editing?.kind === 'delete' && profile(editing.slug);
  const title = editing && (editing.kind !== 'delete' || deleting) && titles[editing.kind];
  const close = () => setEditing(undefined);
  const onOpenChange = (open: boolean) => { if (!open && !busy) close(); };

  const switchTo = (slug: string) => void mutate(async () => {
    await switchProfile(slug);
    if (imported === slug) setImported(undefined);
    return `Switched to profile ${profile(slug)?.name ?? slug}.`;
  });

  const edit = (slug: string, kind: ProfileEdit['kind']) => {
    setError(undefined);
    const name = profile(slug)?.name ?? slug;
    const draft = kind === 'copy' ? copyProfileName(profiles, slug) : kind === 'preview' ? `${name} Chat-first Preview` : name;
    setEditing({slug, kind, draft});
  };

  const submit = () => {
    if (!editing || busy) return;
    const {slug, kind, draft} = editing;
    const name = draft.trim();
    if (kind !== 'delete' && !name) return;
    if (kind === 'rename' || kind === 'delete') {
      return void mutate(async commit => {
        commit(await (kind === 'delete' ? client().profilesDelete(slug) : client().profilesRename(slug, name)));
        close();
        return kind === 'delete' ? `Deleted profile ${slug}.` : undefined;
      });
    }
    const layout = kind === 'copy' && slug === snapshot?.activeSlug ? currentLayout() : undefined;
    void createProfile({name, sourceSlug: slug, chatFirstPreview: kind === 'preview', ...(layout ? {layout} : {})}, close);
  };

  const importProfile = () => void mutate(async commit => {
    const result = await client().profilesImport();
    if (!result) return undefined;
    commit(result.snapshot);
    setImported(result.slug);
    return [`Imported profile ${result.slug}`, ...result.warnings].join('. ');
  });

  const exportProfile = (slug: string) => void mutate(async () => {
    const result = await client().profilesExport(slug);
    return result ? [`Exported profile ${slug} to ${result.path}`, ...result.warnings].join('. ') : undefined;
  });

  const saveLayout = () => {
    const layout = currentLayout();
    if (!layout) return;
    void mutate(async commit => {
      commit(await client().profilesSaveLayout(layout));
      return 'Layout saved.';
    });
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
            <DropdownMenuRadioGroup label="Profile" value={snapshot.activeSlug} onChange={switchTo}>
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
          <DropdownMenuItem label="Apply saved layout" isDisabled={!active} onClick={() => { if (active) applyLayout(active.layout); }} />
          <DropdownMenuItem label="Lock or unlock layout" onClick={toggleLayoutLock} />
          <DropdownMenuDivider />
          <DropdownMenuItem label="Import…" onClick={importProfile} />
          <DropdownMenuItem label="Export…" isDisabled={!snapshot} onClick={() => snapshot && exportProfile(snapshot.activeSlug)} />
          <DropdownMenuItem label="Open folder" isDisabled={!active}
            onClick={() => void mutate(async () => { await client().profilesOpenFolder(); return undefined; })} />
          <DropdownMenuItem label="Refresh" isDisabled={loading} onClick={() => void refresh()} />
        </DropdownMenu>
      </HStack>

      {error && !title && <Banner status="error" container="section" role="alert" collapsible={false}
        title="Profile action failed" description={error} />}
      {snapshot?.activeError && <Banner status="warning" container="section" role="alert" collapsible={false}
        title={`Can't load profile ${snapshot.activeSlug}`} description={snapshot.activeError} />}
      {snapshot && snapshot.notices.length > 0 && <Banner status="warning" container="section" role="status" collapsible={false}
        title="Profile notices" description={snapshot.notices.join('. ')} />}
      {notice && <Banner status="info" container="section" role="status" collapsible={false} title={notice} />}
      {imported && snapshot?.activeSlug !== imported && (
        <HStack gap={2} wrap="wrap">
          <Button label="Switch now" size="sm" variant="secondary" isDisabled={busy} onClick={() => switchTo(imported)} />
          <Button label="Dismiss" size="sm" variant="ghost" onClick={() => setImported(undefined)} />
        </HStack>
      )}

      {editing && title && (
        <Dialog aria-label={title} isOpen width="min(90vw, 26rem)" onOpenChange={onOpenChange}>
          <VStack gap={3}>
            <DialogHeader title={title} onOpenChange={onOpenChange} />
            {deleting ? <Text as="p">Delete profile {deleting.name}?</Text> :
              <TextInput label="Profile name" value={editing.draft} hasAutoFocus isDisabled={busy}
                onChange={draft => setEditing({...editing, draft})} onEnter={submit} />}
            {error && <Text role="alert" className="preferences-error">{error}</Text>}
            <HStack gap={2} hAlign="end">
              <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={close} />
              <Button label={deleting ? 'Delete' : 'Save'} size="sm" variant={deleting ? 'destructive' : 'primary'}
                isLoading={busy} isDisabled={!deleting && !editing.draft.trim()} onClick={submit} />
            </HStack>
          </VStack>
        </Dialog>
      )}
    </VStack>
  );
}
