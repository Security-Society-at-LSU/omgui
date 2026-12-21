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

export function ProfilesPanel({switchProfile, applyLayout, currentLayout, openTemplates, toggleLayoutLock}: ProfilesPanelProps) {
  const {snapshot, error, loading, busy, notice, setError, mutate, createProfile, refresh} = useProfileManagement();
  const [editing, setEditing] = useState<{slug: string; title: string; draft: string; kind: 'rename' | 'copy' | 'preview'}>();
  const [deleting, setDeleting] = useState<string>();
  const [imported, setImported] = useState<string>();

  const nameOf = (slug: string) => snapshot?.profiles.find(row => row.slug === slug)?.name ?? slug;

  const switchTo = (slug: string) => void mutate(async () => {
    await switchProfile(slug);
    if (imported === slug) setImported(undefined);
    return `Switched to profile ${nameOf(slug)}.`;
  });

  const editName = (slug: string, kind: 'rename' | 'copy' | 'preview') => {
    setError(undefined);
    const name = nameOf(slug);
    const draft = kind === 'rename' ? name : kind === 'copy' ? copyProfileName(snapshot?.profiles ?? [], slug) : `${name} Chat-first Preview`;
    const title = kind === 'rename' ? 'Rename profile' : kind === 'copy' ? 'Save profile as' : 'Chat-first preview';
    setEditing({slug, title, draft, kind});
  };

  const saveName = () => {
    if (!editing || busy || !editing.draft.trim()) return;
    const {slug, kind} = editing;
    const name = editing.draft.trim();
    if (kind === 'rename') {
      void mutate(async commit => {
        commit(await client().profilesRename(slug, name));
        setEditing(undefined);
        return undefined;
      });
      return;
    }
    const layout = kind === 'copy' && slug === snapshot?.activeSlug ? currentLayout() : undefined;
    void createProfile({name, sourceSlug: slug, chatFirstPreview: kind === 'preview', ...(layout ? {layout} : {})},
      () => setEditing(undefined));
  };

  const remove = (slug: string) => void mutate(async commit => {
    commit(await client().profilesDelete(slug));
    setDeleting(undefined);
    return `Deleted profile ${slug}.`;
  });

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

  const active = snapshot?.active;
  const deletingRow = snapshot?.profiles.find(row => row.slug === deleting);

  const otherProfiles = snapshot?.profiles.filter(row => !row.isActive) ?? [];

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
              {snapshot.profiles.map(row => <DropdownMenuRadioItem key={row.slug} value={row.slug}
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
          {snapshot && <DropdownMenuItem label="Save profile as…" isDisabled={!active} onClick={() => editName(snapshot.activeSlug, 'copy')} />}
          {snapshot && <DropdownMenuItem label="Rename…" onClick={() => editName(snapshot.activeSlug, 'rename')} />}
          {snapshot && <DropdownMenuItem label="Make chat-first preview…" isDisabled={!active} onClick={() => editName(snapshot.activeSlug, 'preview')} />}
          {otherProfiles.length > 0 && <DropdownMenuSubMenu label="Other profiles">
            {otherProfiles.map(row => <DropdownMenuSubMenu key={row.slug} label={row.name} description={row.slug}>
              <DropdownMenuItem label="Duplicate…" onClick={() => editName(row.slug, 'copy')} />
              <DropdownMenuItem label="Rename…" onClick={() => editName(row.slug, 'rename')} />
              <DropdownMenuItem label="Make chat-first preview…" onClick={() => editName(row.slug, 'preview')} />
              <DropdownMenuItem label="Delete…" variant="destructive" onClick={() => { setError(undefined); setDeleting(row.slug); }} />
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

      {error && !editing && !deletingRow && <Banner status="error" container="section" role="alert" collapsible={false}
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

      {editing && (
        <Dialog aria-label={editing.title} isOpen width="min(90vw, 26rem)"
          onOpenChange={open => { if (!open && !busy) setEditing(undefined); }}>
          <VStack gap={3}>
            <DialogHeader title={editing.title} onOpenChange={open => { if (!open && !busy) setEditing(undefined); }} />
            <TextInput label="Profile name" value={editing.draft} hasAutoFocus isDisabled={busy}
              onChange={draft => setEditing({...editing, draft})} onEnter={saveName} />
            {error && <Text role="alert" className="preferences-error">{error}</Text>}
            <HStack gap={2} hAlign="end">
              <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={() => setEditing(undefined)} />
              <Button label="Save" size="sm" variant="primary" isLoading={busy} isDisabled={!editing.draft.trim()} onClick={saveName} />
            </HStack>
          </VStack>
        </Dialog>
      )}

      {deletingRow && (
        <Dialog aria-label="Delete profile" isOpen width="min(90vw, 26rem)"
          onOpenChange={open => { if (!open && !busy) setDeleting(undefined); }}>
          <VStack gap={3}>
            <DialogHeader title="Delete profile" onOpenChange={open => { if (!open && !busy) setDeleting(undefined); }} />
            <Text as="p">Delete profile {deletingRow.name}?</Text>
            {error && <Text role="alert" className="preferences-error">{error}</Text>}
            <HStack gap={2} hAlign="end">
              <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={() => setDeleting(undefined)} />
              <Button label="Delete" size="sm" variant="destructive" isLoading={busy} onClick={() => remove(deletingRow.slug)} />
            </HStack>
          </VStack>
        </Dialog>
      )}
    </VStack>
  );
}
