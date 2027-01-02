import {useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode} from 'react';
import {Banner, Button, HStack, Text, VStack} from '@astryxdesign/core';
import {TileTabs} from '../../../ui/TileTabs';
import {ActionDialog} from '../../../ui/TileDialog';
import {errorMessage} from '../../../app/shared/errorMessage';
import {BAR_PLACE_LABELS, type ProfileButton, type ProfileControls, type ProfilePlace} from '../../profiles/shared/api';
import {builtinKind, type LayoutState, type Tile, type Tree} from '../../tiling/shared/api';
import {draftSections, type DraftSection, type DraftView, type ProfileDraft} from './profileDraft';
import {useSlots} from './slots';

export type WorkspaceTarget = {field: 'profiles' | 'appearance' | 'buttons'; nonce: number};

const sectionNames: Record<DraftSection, string> = {layout: 'layout', appearance: 'appearance', buttons: 'buttons'};
const views = [
  {value: 'layout', label: 'Layout'}, {value: 'appearance', label: 'Appearance'}, {value: 'buttons', label: 'Buttons'},
] as const;
const banner = {container: 'section', collapsible: false} as const;
const noControls: ProfileControls = {buttons: [], bars: []};

function previewed(layout: LayoutState) {
  const shown = new Map<string, Tile>();
  const visit = (node: Tree): Tree => {
    if (node.type === 'split') return {...node, first: visit(node.first), second: visit(node.second)};
    const others = node.tabs.filter(tab => builtinKind(tab) !== 'profiles');
    const active = builtinKind(node.active) !== 'profiles' || !others.length ? node.active
      : others.find(tab => builtinKind(tab) === 'chat') ?? others[0];
    const kind = builtinKind(active);
    if (kind && !shown.has(kind)) shown.set(kind, active);
    return {...node, active};
  };
  return {layout: {...layout, root: visit(layout.root)}, shown};
}

function useDraftView(draft: ProfileDraft): DraftView {
  useSyncExternalStore(draft.subscribe, draft.getState);
  const {useLiveTheme, useProfilesSnapshot} = useSlots();
  useProfilesSnapshot();
  useLiveTheme();
  return draft.view();
}

export function WorkspaceManager({draft, canEdit, titles, target, switchProfile, saveAs, reopen, toggleLayoutLock, run, workspaceButtons}: {
  draft: ProfileDraft;
  canEdit: boolean;
  reopen: () => void;
  titles: ReadonlyMap<string, string>;
  target?: WorkspaceTarget;
  switchProfile: (slug: string) => Promise<boolean>;
  saveAs: (name: string) => Promise<void>;
  toggleLayoutLock: () => void;
  run: (button: ProfileButton) => void;
  workspaceButtons: ReactNode;
}) {
  const {
    ButtonEditor, LayoutInspector, LayoutPreview, PreviewButtons, ProfilesPanel, ThemeAppearance, ThemePreview,
    buttonProblems, createButton, useProfilesSnapshot,
  } = useSlots();
  const view = useDraftView(draft);
  const saved = useProfilesSnapshot()?.active;
  const origin = saved?.origin ?? 'local';
  const editor = useRef<HTMLElement>(null);
  const handled = useRef<number>(undefined);
  const [selection, setSelection] = useState<DraftSection>('layout');
  const [pane, setPane] = useState<string | null>(null);
  const [button, setButton] = useState<string | null>(null);
  const [failure, setFailure] = useState<string>();
  const {layout, controls = noControls, changed, conflicts, saving} = view;
  const stored = saved ?? noControls;
  const isDisabled = saving || !saved || !canEdit;

  if (target && handled.current !== target.nonce) {
    const next = target.field === 'profiles' ? 'layout' : target.field;
    if (selection !== next) setSelection(next);
  }
  useLayoutEffect(() => {
    if (!target || handled.current === target.nonce) return;
    const field = editor.current?.querySelector<HTMLElement>(`[data-workspace-field="${target.field}"]`);
    if (!field) return;
    handled.current = target.nonce;
    field.scrollIntoView({block: 'nearest', inline: 'nearest'});
    field.focus({preventScroll: true});
  }, [target, selection]);

  const attempt = (work: () => void | Promise<unknown>) => {
    setFailure(undefined);
    void (async () => { await work(); })().catch(cause => setFailure(errorMessage(cause)));
  };
  const showButton = (id: string | null) => {
    setButton(id);
    setSelection('buttons');
  };
  const save = () => {
    const unchanged = new Set(stored.buttons.map(item => JSON.stringify(item)));
    const invalid = controls.buttons.find(item => !unchanged.has(JSON.stringify(item)) &&
      buttonProblems(item, controls, navigator.platform, origin).blocking);
    if (!invalid) return void draft.save().then(reopen, () => {});
    showButton(invalid.id);
    setFailure(`Fix the button “${invalid.label || invalid.id}” before saving.`);
  };
  const place = (where: ProfilePlace) => <PreviewButtons place={where} controls={controls} selected={selection === 'buttons' ? button : null}
    isDisabled={isDisabled} onSelect={showButton} onChange={next => attempt(() => draft.editControls(next))}
    onAdd={() => attempt(() => {
      const next = createButton(controls, where);
      draft.editControls(next.controls);
      showButton(next.id);
    })} />;

  const preview = useMemo(() => layout && previewed(layout), [layout]);
  const chat = preview?.shown.get('chat');
  const manager = preview?.shown.get('profiles');
  const elsewhere: ProfilePlace[] = [...chat ? [] : ['topbar', 'composer'] as const, ...manager ? [] : ['tile'] as const];
  const renderTile = (tile: Tile) => {
    if (tile === chat) return <VStack className="profile-chat" width="100%" height="100%" minHeight={0} padding={2} gap={2}>
      {place('topbar')}
      <VStack className="profile-chat-message" gap={1}>
        <Text type="supporting">You</Text>
        <Text>Review the changes in this project.</Text>
      </VStack>
      <VStack className="profile-chat-composer" padding={2} gap={2} data-omgui-recipe="container.composer">
        <Text type="supporting">Message</Text>
        {place('composer')}
      </VStack>
    </VStack>;
    if (tile === manager) return <VStack padding={2}>{place('tile')}</VStack>;
    return null;
  };

  return <VStack as="section" aria-label="Workspace manager" ref={editor} className="workspace-manager"
    width="100%" height="100%" minHeight={0} gap={0}>
    <VStack as="header" data-workspace-field="profiles" tabIndex={-1} padding={3} gap={2}>
      <ProfilesPanel toggleLayoutLock={toggleLayoutLock} saving={saving} blocked={conflicts.size > 0}
        changes={draftSections.filter(section => changed.has(section)).map(section => sectionNames[section])}
        save={save} discard={() => attempt(() => { draft.discard(); setPane(null); setButton(null); reopen(); })}
        saveAs={async name => { await saveAs(name); reopen(); }}
        switchProfile={async slug => {
          const switched = await switchProfile(slug);
          if (switched) reopen();
          return switched;
        }} />
      {!canEdit && <Text type="supporting">Open OMGUI on the computer to edit profiles.</Text>}
      {workspaceButtons}
      {(failure ?? view.error) && <Banner {...banner} status="error" role="alert" title={failure ?? 'Could not save. Your changes are still here.'}
        description={failure ? undefined : view.error} />}
      {draftSections.filter(section => conflicts.has(section)).map(section => <Banner key={section} {...banner} status="warning" role="alert"
        title={`The ${sectionNames[section]} changed somewhere else while you were editing.`}
        endContent={<HStack gap={1} wrap="wrap">
          <Button label="Use mine" size="sm" isDisabled={saving} onClick={() => attempt(() => draft.useMine(section))} />
          <Button label="Load the saved version" size="sm" variant="ghost" isDisabled={saving} onClick={() => attempt(() => draft.loadSaved(section))} />
        </HStack>} />)}
    </VStack>
    <VStack className="workspace-editor" minHeight={0} gap={3}>
      <VStack className="profile-stage" aria-label="Preview" as="section" gap={2}>
        {preview ? <VStack className="profile-canvas-frame">
          <ThemePreview snapshot={view.themeDraft}>
            <VStack className="profile-canvas" onClick={event => { if (event.target === event.currentTarget) setSelection('appearance'); }}>
              <LayoutPreview label="Workspace preview" layout={preview.layout} titles={titles} renderTile={renderTile}
                selected={selection === 'layout' ? pane : null}
                onSelect={next => { setPane(next); setSelection('layout'); }} />
            </VStack>
          </ThemePreview>
        </VStack> : <Text type="supporting" role="status">Loading the preview…</Text>}
        {elsewhere.length > 0 && <VStack gap={1}>
          <Text type="supporting">Not shown in this preview</Text>
          {elsewhere.map(where => <HStack key={where} gap={2} vAlign="center" wrap="wrap">
            <Text type="supporting">{BAR_PLACE_LABELS[where]}</Text>{place(where)}
          </HStack>)}
        </VStack>}
      </VStack>
      <VStack className="profile-inspector" gap={3} padding={3}>
        <TileTabs label="Edit" value={selection} onChange={setSelection} options={views} />
        <VStack data-workspace-field={selection} tabIndex={-1} gap={3}>
          {selection === 'layout' && layout && <LayoutInspector layout={layout} selected={pane} titles={titles} isDisabled={isDisabled}
            onSelect={setPane} onChange={next => attempt(() => draft.editLayout(next))}
            onUseCurrent={() => attempt(() => { draft.useCurrentLayout(); setPane(null); })} />}
          {selection === 'appearance' && <>
            <ThemeAppearance draft={{snapshot: view.appearance, changed: changed.has('appearance'), isDisabled, edit: draft.editTheme}} />
            <Text type="supporting">Window transparency and title bar colors show after you save.</Text>
          </>}
          {selection === 'buttons' && <ButtonEditor controls={controls} saved={stored} origin={origin} selected={button} isDisabled={isDisabled}
            onSelect={setButton} onChange={next => attempt(() => draft.editControls(next))} run={run} />}
        </VStack>
      </VStack>
    </VStack>
  </VStack>;
}

export function LeaveProfileDialog({draft}: {draft: ProfileDraft}) {
  const {useLiveTheme, useProfilesSnapshot} = useSlots();
  const view = useDraftView(draft);
  const profile = useProfilesSnapshot()?.active;
  const {snapshot: theme} = useLiveTheme();
  useEffect(() => { void draft.syncTheme().catch(() => {}); }, [draft, theme]);
  useEffect(() => { draft.sourcesChanged(); }, [draft, profile]);
  const {leaving} = draft.getState();
  if (!leaving) return null;
  const sections = leaving.reason === 'quit' ? view.pending : view.changed;
  const unsaved = draftSections.filter(section => sections.has(section)).map(section => sectionNames[section]).join(', ');
  return <ActionDialog title="Save changes to this profile?" aria-label="Unsaved profile changes" width="min(90vw, 28rem)" busy={view.saving}
    onCancel={() => void draft.leave('cancel')}
    extraAction={<Button label={leaving.reason === 'quit' ? 'Quit without saving' : 'Switch without saving'} variant="destructive"
      isDisabled={view.saving} onClick={() => void draft.leave('discard')} />}
    confirm={{label: 'Save', variant: 'primary', isLoading: view.saving, isDisabled: view.conflicts.size > 0, onClick: () => void draft.leave('save')}}>
    <Text as="p">{profile?.name ?? 'This profile'} has unsaved changes: {unsaved}.</Text>
    {view.conflicts.size > 0 && <Text as="p">Part of it also changed somewhere else. Cancel to choose which version to keep.</Text>}
    {view.error && <Text as="p" role="alert">{view.error}</Text>}
  </ActionDialog>;
}
