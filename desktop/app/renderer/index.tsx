// Copyright (c) Meta Platforms, Inc. and affiliates.

import type {HostApi, WorkspaceApi, SessionRow} from '../shared/api';
import type {ComposerApi} from '../../features/composer/shared/api';
import type {TranscriptApi} from '../../features/transcript/shared/api';
import type {ProjectsApi} from '../../features/projects/shared/api';
import type {NotesApi} from '../../features/notes/shared/api';
import {useDomainResource} from '../../ui/useDomainResource';
import {rendererClient} from '../../ui/client';
import {createPinStore} from './pins';
import {SessionTile, type SessionTab} from './SessionTile';
import {TerminalTile} from './TerminalTile';
import type {BuiltinInstance, LayoutRecovery} from '../../features/tiling/shared/api';
import {useToast} from '@astryxdesign/core/Toast';
import {TileTabs} from '../../ui/TileTabs';
import {Activity, useId, createRef, useCallback, useEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore, type ComponentProps, type ReactNode} from 'react';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import '@astryxdesign/theme-neutral/fonts.css';
import '@astryxdesign/theme-neutral/theme.css';
import {Button, HStack, Heading, Icon, List, ListItem, Text, VStack} from '@astryxdesign/core';
import {Dialog, DialogHeader, PopupPlacementProvider, TileDialogHost, tileDialogHost} from '../../ui/TileDialog';
import {FolderPlus, PlusIcon} from 'lucide-react';
import {ProjectFileLink, FilesPanel} from '../../features/files/renderer/wiring';
import {TerminalView, TerminalPanel} from '../../features/terminal/renderer/wiring';
import {DiffPanel} from '../../features/diff/renderer/wiring';
import '../composition/extensions';
import {ExtensionSettings, GrantPrompt, extensionRenderers, useExtensionSettings} from '../../features/extensions/renderer/wiring';
import {jamExtension} from '../../features/jam/renderer/wiring';
import {
  BackgroundJobsPanel, LiveAgentsPanel, SideQuestionsPanel, HarnessesPanel, SessionActivityPanel, ActivitySessionProvider, useDelegatedChildren, provideSessionActivity,
} from '../../features/session-activity/renderer/wiring';
import {ConversationTile, ConversationTilesProvider, type ActivityChatJump, provideChat} from '../../features/chat/renderer/wiring';
import {InputIcon} from '../../ui/InputIcons';
import {
  Composer, ComposerContext, Elapsed, NewSessionControls, PendingMessage, changeDraftText, type Draft, createSessionOperations, emptyDraft, useDraftLaunch, provideComposer, useConversationStatus, useOutgoing, imageColor, imageTokens,
} from '../../features/composer/renderer/wiring';
import {
  MessageContent, createTranscriptStore, SelectedTranscript, provideTranscript, useSelectedTranscript, useDelegatedTranscript, copyTranscriptMath,
} from '../../features/transcript/renderer/wiring';
import {SessionFeed} from '../../ui/sessionFeed';
import {sessionTitle} from '../../features/sessions/shared/api';
import {
  SessionActionDialog, SessionTitleMenu, createSessionCatalog, groupSessions, sessionSections, showSession, createSessionChangeFeed, sessionDestination, SessionsScreen,
} from '../../features/sessions/renderer/wiring';
import {formatShortcut, KEYMAP, matchCustomShortcut, type KeyChord, type WorkspaceShortcutId} from '../../ui/keymap';
import {
  SheetTitle, MobileHost, MobileNav, MobileChanges, Sidebar, MobileInbox, provideNavigation,
} from '../../features/navigation/renderer/wiring';
import {NotesPanel, NotesProvider, useProjectNotesGuard} from '../../features/notes/renderer/wiring';
import {
  settingsTabs, configTabs, configTabLabel, type ConfigsTab, type SettingsTab, ModelRoles, PreferencesPanel, useDesktopPreferences, type ChatRulesContext, type SettingsLeaveGuard, providePreferences, stepChatTextSize, useGlowSettings, useBusyMessageMode,
} from '../../features/preferences/renderer/wiring';
import {PluginMenu, ToolPreview, SandboxPanel, ToolsPanel} from '../../features/tools/renderer/wiring';
import type {ComposerControlAccess} from '../../features/session-controls/shared/api';
import {
  SessionControls, sessionLaunchChoices, clearSessionLaunchChoices, effortLabel, applyModelChoice, invalidateModelCatalog, watchModelSettings, provideSessionControls,
} from '../../features/session-controls/renderer/wiring';
import type {UsageSelection} from '../../features/usage/renderer/api';
import {UsageSummary, UsagePanel} from '../../features/usage/renderer/wiring';
import {UpdatesButton, UpdatesPanel} from '../../features/updates/renderer/wiring';
import {ProcessManagerTile} from '../../features/process-manager/renderer/wiring';
import {
  SurfaceReference, PreviewScope, SurfaceGallery, WebLink, useSurfaceWorkspace, ChatSurfaces, turnSurfaceReferences,
} from '../../features/surfaces/renderer/wiring';
import {useCompact, useTabletSidebar} from '../../ui/responsive';
import {ProjectMenu, NewProjectDialog, ProjectActionDialog, ProjectsScreen, provideProjects, useNewProject} from '../../features/projects/renderer/wiring';
import {PeerMenu, PeersTile, providePeers} from '../../features/peers/renderer/wiring';
import {provideRemoteShell, RemoteShellPanel} from '../../features/remote-shell/renderer/wiring';
import {
  TileWorkbench, manageTilesIcon, type TileAuthorStart, type TileRenderers, type TileView, type TileWorkbenchCommands, LayoutTemplates, type PickerAction, provideTiling, ompEditorDestination,
  LayoutInspector, LayoutPreview, editableLayout, matchesSavedLayout, profileLayoutForSave, profileLayoutToElectronLayout,
} from '../../features/tiling/renderer/wiring';
import type {ProfileButtonContext, ProfilesApi} from '../../features/profiles/shared/api';
import {
  placedButtons, activateProfile, applyProfileChange, setProfiles, editProfile, getProfilesSnapshot, refreshProfiles, useProfilesSnapshot, useProfileEditor, ProfilesPanel,
} from '../../features/profiles/renderer/wiring';
import {
  LeaveProfileDialog, WorkspaceManager, createProfileDraft, provideProfileEditor, type WorkspaceTarget,
} from '../../features/profile-editor/renderer/wiring';
import {
  ButtonEditor, PreviewButtons, buttonProblems, createButton, ProfileButtonBar, useButtonRunner, buttonShortcuts, type RendererActionHost, createActionSession,
} from '../../features/buttons/renderer/wiring';
import {ModelsScreen, provideDomainScreens} from '../../features/domain-screens/renderer/wiring';
import {UserTileBody, UserTileAuthor, useTileCatalog, provideUserTiles, UnavailableTile} from '../../features/user-tiles/renderer/wiring';
import './workspace.css';
import {
  ThemeAppearance, ThemePreview, useLiveTheme, editTheme, duringProfileSwitch, attachTheme, useThoughtStream, previewTheme, refreshThemeNow, getLiveTheme,
} from '../../features/theme/renderer/wiring';

import {AccountsPanel} from '../../features/accounts/renderer/wiring';
import {DecisionCards, provideDecisions} from '../../features/decisions/renderer/wiring';
import {FullOutputAction} from '../../features/full-output/renderer/wiring';
import {ImageInspector, ChatImage} from '../../features/images/renderer/wiring';
import {mermaidFences} from '../../features/mermaid/renderer/wiring';
import {LiveVoice, VoiceHistory, useVoiceHistory, voiceAnchors, provideVoice} from '../../features/voice/renderer/wiring';
import {WebAppPanel} from '../../features/web/renderer/wiring';
import type {SidebarPage} from '../../features/navigation/renderer/api';

import type {SessionActionsApi} from '../../features/sessions/shared/api';

const client = rendererClient<Pick<SessionActionsApi, 'listSessions' | 'moveSession'> & HostApi & WorkspaceApi & ComposerApi & TranscriptApi &
  Pick<ProjectsApi, 'projectWorkspace' | 'chooseProjectFolder'> & Pick<ProfilesApi, 'profilesSave' | 'profilesCreate'> &
  Pick<NotesApi, 'listNoteProjects'>>;

const canEditProfiles = () => client().host !== 'browser';

const bundledExtensions = [jamExtension];
const {ExtensionSlot, ExtensionTile} = extensionRenderers(bundledExtensions);

const slots = {
  UnavailableTile,
  ExtensionSettings, GrantPrompt,
  useVoiceHistory, voiceAnchors, useProjectNotesGuard,
  useSelectedTranscript, useDelegatedTranscript, copyTranscriptMath,
  attachTheme, useThoughtStream,
  turnSurfaceReferences,
  applyModelChoice, invalidateModelCatalog, watchModelSettings,
  useDelegatedChildren,
  useProfileEditor, useProfilesSnapshot, useLiveTheme, buttonProblems, createButton,
  stepChatTextSize, useGlowSettings, useBusyMessageMode,
  useConversationStatus, useOutgoing, imageColor, imageTokens,
  AccountsPanel, HarnessesPanel, ChatImage, Composer, DecisionCards, DiffPanel, Elapsed, NewSessionControls, PendingMessage,
  FullOutputAction, ImageInspector, ExtensionSlot, LiveVoice, codeFences: mermaidFences, MessageContent,
  MobileChanges, MobileHost, MobileNav, ModelRoles, NotesPanel, PreviewScope, ProjectActionDialog, ProjectFileLink,
  SessionActionDialog, SessionControls, SheetTitle, SurfaceGallery, SurfaceReference, TerminalView,
  ButtonEditor, LayoutInspector, LayoutPreview, PreviewButtons, ProfilesPanel, ThemePreview,
  ThemeAppearance, ToolPreview, ToolsPanel, UpdatesButton, UsageSummary, VoiceHistory, WebAppPanel, WebLink,
};

const providers = [
  provideUserTiles, provideProjects,
  provideDecisions,
  provideSessionControls,
  provideSessionActivity,
  providePeers,
  provideVoice,
  provideTiling,
  provideProfileEditor,
  provideChat, provideComposer, provideDomainScreens, provideNavigation,
  providePreferences, provideRemoteShell, provideTranscript,
];

type SessionKey = string | null;
const noRows: SessionRow[] = [];
const newSessionIcon = <Icon icon={PlusIcon} size="sm" />;
const projectPanels = {files: FilesPanel, terminal: TerminalPanel, diff: DiffPanel};
type FileView = 'files' | 'diff';
function FilesTile({mode, onChange, ...panels}: Record<FileView, ReactNode> & {
  mode: FileView; onChange: (view: FileView) => void;
}) {
  const id = useId();
  const tabs = [
    {label: 'Browse', value: 'files', panelId: id + '-files'},
    {label: 'Diff', value: 'diff', panelId: id + '-diff'},
  ] as const;
  return <VStack className="files-tile" width="100%" height="100%" minHeight={0} gap={0}>
    <VStack paddingInline={3}>
      <TileTabs label="Project views" value={mode} onChange={onChange} options={tabs} />
    </VStack>
    {tabs.map(({value, label, panelId}) => (
      <Activity key={value} mode={mode === value ? 'visible' : 'hidden'}>
        <VStack role="tabpanel" aria-label={label} id={panelId} minHeight={0} style={{flex: 1}}>{panels[value]}</VStack>
      </Activity>
    ))}
  </VStack>;
}

type WorkspacePage = {
  name: Exclude<SidebarPage, 'Accounts'>;
  host?: HTMLElement | null;
  editorError?: string;
  selection?: UsageSelection;
  rules?: ChatRulesContext;
  config?: ConfigsTab;
  settings?: SettingsTab;
};

type OpenPage = WorkspacePage & {
  host: HTMLElement | null;
  key: number;
  leave: React.RefObject<SettingsLeaveGuard | null>;
};

const workspace = (
  <PopupPlacementProvider>
    {providers.reduceRight<ReactNode>((child, provide) => provide(slots, child), <WorkspaceContent />)}
  </PopupPlacementProvider>
);

export function Workspace() {
  useDesktopPreferences();
  return workspace;
}

function useWorkspacePages(workbench: React.RefObject<TileWorkbenchCommands | null>, compact: boolean, phone: boolean, setPicker: (open: boolean) => void) {
  const activeHost = useCallback(() => workbench.current?.activeTileHost() ?? null, [workbench]);
  const [pages, setPages] = useState<OpenPage[]>([]);
  const pageSequence = useRef(0);
  const [workspaceTarget, setWorkspaceTarget] = useState<WorkspaceTarget & {instance?: BuiltinInstance}>();
  const [editorRequest, setEditorRequest] = useState<{tab: 'roles' | 'agents'; nonce: number}>();
  const changePage = useCallback((next: WorkspacePage | null, then?: () => void, host = next?.host ?? activeHost()) => {
    const go = () => {
      const destination = next && {...next, host, key: ++pageSequence.current, leave: createRef<SettingsLeaveGuard>()};
      setPages(current => {
        const remaining = current.filter(page => page.host !== host);
        return destination ? [...remaining, destination] : remaining;
      });
      then?.();
    };
    const leave = pages.find(page => page.host === host)?.leave.current;
    if (leave) leave(go);
    else go();
  }, [activeHost, pages]);
  const openPage = useCallback((name: SidebarPage, selection?: UsageSelection, host?: HTMLElement | null) => {
    changePage(name === 'Accounts' ? {name: 'Settings', settings: 'Accounts', host} : {name, selection, host}, () => {
      if (name !== 'Usage') setPicker(false);
    });
  }, [changePage, setPicker]);

  function openEditor(page: OpenPage, tab: 'appearance' | 'roles' | 'agents') {
    const bench = workbench.current;
    const instance = tab === 'appearance' ? bench?.instanceFor('profiles') ?? 'profiles' : 'screen.models';
    const host = bench?.tileHost(instance);
    const destination = ompEditorDestination(bench?.snapshot?.layout, compact,
      Boolean(host?.isConnected && host.ownerDocument !== document), instance);
    if ('error' in destination) {
      setPages(current => current.map(item => item === page ? {...item, editorError: destination.error} : item));
      return;
    }
    changePage(null, () => {
      if (tab === 'appearance') {
        setWorkspaceTarget(previous => ({field: tab, instance, nonce: (previous?.nonce ?? 0) + 1}));
      } else {
        setEditorRequest(previous => ({tab, nonce: (previous?.nonce ?? 0) + 1}));
      }
      workbench.current?.openTile(instance, destination.pane);
    }, page.host);
  }

  function renderPages(id: string | null, localHarness: string | null,
    harnesses: React.ComponentProps<typeof PreferencesPanel>['harnesses']) {
    return pages.map(page => {
      const {name, host, key} = page;
      const close = () => changePage(null, undefined, host);
      const onOpenChange = (open: boolean) => { if (!open) close(); };
      const dialog = {host, onOpenChange, isOpen: true, maxHeight: '85dvh'};
      if (name === 'Usage') return (
        <Dialog key={key} {...dialog} data-workspace-page="" aria-label={name} width="min(90vw, 48rem)">
          <section className="page-dialog-body"><UsagePanel selection={page.selection} session={id} /></section>
          <Button label="Close" size="sm" onClick={close} />
        </Dialog>
      );
      return (
        <Dialog key={key} {...dialog} data-workspace-page="" aria-label={name} className="preferences-dialog"
          variant={phone ? 'fullscreen' : 'standard'} width="min(92dvw, 64rem)" padding={0}>
          <DialogHeader title={name} hasDivider className="preferences-dialog-header" onOpenChange={onOpenChange} />
          {host && host.ownerDocument !== document && <Text type="supporting">
            Reattach for native actions.
          </Text>}
          {page.editorError && <Text role="alert" type="supporting">{page.editorError}</Text>}
          {name === 'Updates' ? <section className="page-dialog-body"><UpdatesPanel inDialog /></section> :
            <PreferencesPanel page={name} initialConfig={page.rules ? 'Rules' : page.config}
              chatRules={page.rules} harness={localHarness} harnesses={harnesses}
              onAdvanced={() => openEditor(page, 'appearance')} onOpenOmpEditor={tab => openEditor(page, tab)}
              initialSettings={page.settings} leaveRef={page.leave} />}
        </Dialog>
      );
    });
  }

  return {activeHost, changePage, openPage, workspaceTarget, setWorkspaceTarget, editorRequest, renderPages,
    windowPageOpen: pages.some(page => !page.host)};
}

const sharedTiles: Pick<TileRenderers, 'chat' | 'process-manager' | 'sandbox'> = {
  chat: ({instance, visible, detached}) => <ConversationTile instance={instance} tile="chat" visible={visible} detached={detached} />,
  'process-manager': ({shown, detached}) => <ProcessManagerTile isVisible={shown} isDetached={detached} />,
  sandbox: ({detached}) => <section className="standalone-sandbox tools-panel" aria-label="Sandbox"><SandboxPanel detached={detached} /></section>,
};

function shortcutList(entries: readonly {id: string; label: string; keys: KeyChord; description?: string}[]) {
  return <List edge="flush" density="compact" hasDividers>
    {entries.map(({id, label, keys, description}) => (
      <ListItem key={id} label={label} description={description}
        endContent={<Text type="code" color="secondary">{formatShortcut(keys, navigator.platform)}</Text>} />
    ))}
  </List>;
}

function useRevision() {
  return useReducer((value: number) => value + 1, 0);
}

function useTileViews<T>() {
  const [views, setViews] = useState<ReadonlyMap<BuiltinInstance, T>>(() => new Map());
  const update = useCallback((tile: BuiltinInstance, view: T) => setViews(current => new Map(current).set(tile, view)), []);
  const reset = useCallback(() => setViews(new Map()), []);
  return [views, update, reset] as const;
}

const listProjects = () => client().listNoteProjects();
const emptyProjects: string[] = [];

function createWorkspaceSessions(focusEditor: () => void) {
  const api = client();
  const catalog = createSessionCatalog(() => api.listSessions());
  const transcripts = createTranscriptStore(id => api.transcript(id));
  const operations = createSessionOperations({
    api, transcripts, navigation: catalog.navigation, focusEditor, invalidateHistory: catalog.invalidate,
  });
  const sessionChanges = {...createSessionChangeFeed(transcripts.invalidate), operations};
  function connect() {
    const unsubscribe = sessionChanges.subscribe(catalog.invalidate);
    const disconnect = sessionChanges.connect(listener => api.watchSessionChanges(listener));
    return () => {
      disconnect();
      unsubscribe();
      catalog.cancel();
    };
  }
  return {catalog, transcripts, operations, sessionChanges, connect};
}

function WorkspaceContent() {
  const compact = useCompact();
  const mobileWeb = compact && client().host === 'browser';
  const tabletSidebar = useTabletSidebar();
  const phone = mobileWeb && !tabletSidebar;
  useExtensionSettings();
  const [sessionTabs, setSessionTab] = useTileViews<SessionTab>();
  const [picker, setPicker] = useState(false);
  const workbench = useRef<TileWorkbenchCommands>(null);
  const {activeHost, changePage, openPage, workspaceTarget, setWorkspaceTarget, editorRequest, renderPages, windowPageOpen} =
    useWorkspacePages(workbench, compact, phone, setPicker);
  const {draft: projectDraft, open: createProject, close: closeProjectDraft} = useNewProject();
  const [inboxOpen, setInboxOpen] = useState(false);
  const [projects, setProjects] = useState<{host: HTMLElement | null}>();
  const openProjects = useCallback((host?: HTMLElement | null) => setProjects({host: host ?? activeHost()}), [activeHost]);
  const sessionsPicker = useRef<HTMLDialogElement>(null);
  const [sidebars] = useState(() => new Map<string | undefined, {host?: HTMLElement; order: readonly string[]}>());
  const [focusRequest, focusEditor] = useRevision();
  const [{catalog, transcripts, operations, sessionChanges, connect}] = useState(() => createWorkspaceSessions(focusEditor));
  useEffect(connect, [connect]);
  const {selection, navigation, claimDraft, selectSession, setCreated, invalidate: invalidateHistory} = catalog;
  const {history, historyRows, listed, rows, hasDelegated, active, selectedId, newProject} =
    useSyncExternalStore(catalog.subscribe, catalog.getSnapshot);
  const id = selectedId ?? null;
  const {drafts, send, invalidate, control} = operations;
  const [pinStore] = useState(() => createPinStore(client()));
  const {loadPins, changePin, removeSessionPin} = pinStore;
  const {pins, projectPins, pinError} = useSyncExternalStore(pinStore.subscribe, pinStore.getSnapshot);
  useEffect(() => { void loadPins(); }, [loadPins]);
  const projectList = useDomainResource(listProjects);
  const {value: projectNames = emptyProjects, error: projectListError, reload: loadProjects, setValue: setProjectNames} = projectList;
  const [activityChatJump, setActivityChatJump] = useState<ActivityChatJump>();
  const {value: folder, error: folderError, reload: reloadFolder, setValue: setFolder} =
    useDomainResource(useCallback(() => newProject ? client().projectWorkspace(newProject) : undefined, [newProject]));
  const composerEditor = useRef<HTMLTextAreaElement>(null);
  const [controlAccess, setControlAccess] = useState<ComposerControlAccess>();
  const {tileCatalog, retryTiles, reloadTiles} = useTileCatalog();
  const [tileAuthor, setTileAuthor] = useState<{initial?: TileAuthorStart; host: HTMLElement | null}>();
  const [shortcuts, setShortcuts] = useState<{host: HTMLElement | null}>();
  const onShortcutsChange = (open: boolean) => { if (!open) setShortcuts(undefined); };
  const [templates, setTemplates] = useState<{name: string; host: HTMLElement | null}>();
  const [revealSidebarRequest, revealSidebar] = useRevision();
  const [searchFocusRequest, focusSearch] = useRevision();
  const [projectsRevision, bumpProjects] = useRevision();
  const refreshProjects = useCallback(() => {
    bumpProjects();
    reloadFolder();
  }, [bumpProjects, reloadFolder]);

  const showTileAuthor = useCallback((initial?: TileAuthorStart, host?: HTMLElement | null) => {
    if (tileCatalog.status === 'error') retryTiles();
    setTileAuthor({initial, host: host ?? activeHost()});
  }, [activeHost, tileCatalog.status, retryTiles]);

  const activateSession = useCallback((session: SessionKey, project?: string) => {
    selectSession(session, project);
    setActivityChatJump(undefined);
    setPicker(false);
  }, [selectSession]);

  const select = useCallback((session: SessionKey, project?: string) => {
    activateSession(session, project);
    if (!mobileWeb) focusEditor();
  }, [activateSession, focusEditor, mobileWeb]);

  const refreshHistory = useCallback(() => { void catalog.refresh({background: true}); }, [catalog]);
  const newSession = useCallback(() => select(null), [select]);
  const closePicker = useCallback(() => setPicker(false), []);

  useEffect(() => {
    if (history.status !== 'ready' || catalog.getSnapshot().selectedId !== undefined) return;
    const initial = history.rows.find(row => !row.delegated);
    if (initial) activateSession(initial.id);
    else claimDraft();
  }, [history, catalog, activateSession, claimDraft]);

  useEffect(() => {
    if (!compact || tabletSidebar) setPicker(false);
    if (!mobileWeb) setInboxOpen(false);
  }, [compact, mobileWeb, tabletSidebar]);

  const [search, setSearch] = useState('');
  const [showDelegated, setShowDelegated] = useState(true);
  const visibleRows = useMemo(() => showDelegated || !hasDelegated ? rows : rows.filter(row => showSession(row, pins, false)),
    [rows, pins, showDelegated, hasDelegated]);
  const [expanded, setExpanded] = useState(new Map<string, boolean>());
  const setProjectExpanded = useCallback((project: string, open: boolean) => {
    setExpanded(current => new Map(current).set(project, open));
  }, []);
  const terms = useMemo(() => search.toLocaleLowerCase().match(/\S+/g) ?? [], [search]);
  const searching = terms.length > 0;
  const selectedProject = id === null ? newProject : active?.project?.trim();
  const groups = useMemo(() => {
    const groups = groupSessions(rows, terms, pins, showDelegated);
    for (const row of groups.pinned) {
      const project = row.project?.trim();
      if (project && !groups.projects.has(project)) groups.projects.set(project, []);
    }
    for (const project of projectNames) {
      if (groups.projects.has(project)) continue;
      const name = project.toLocaleLowerCase();
      if (terms.every(term => name.includes(term))) groups.projects.set(project, []);
    }
    return groups;
  }, [rows, terms, pins, projectNames, showDelegated]);
  const sections = useMemo(() => {
    const result = sessionSections(groups, searching, expanded, id, selectedProject || undefined);
    if (projectPins?.size) result.projects.sort((a, b) => Number(projectPins.has(b.project)) - Number(projectPins.has(a.project)));
    return result;
  }, [groups, searching, expanded, id, projectPins, selectedProject]);

  const showPicker = useCallback(() => setPicker(true), []);
  const focusSidebarSearch = useCallback(() => {
    if (!compact) revealSidebar();
    else if (!tabletSidebar) showPicker();
    focusSearch();
  }, [compact, tabletSidebar, revealSidebar, showPicker, focusSearch]);
  const inbox = useMemo(() => mobileWeb ? historyRows.filter(row => row.waiting) : noRows, [mobileWeb, historyRows]);

  const {chatSurfaces, surfaces, overlay} = useSurfaceWorkspace(id, selection, workbench);
  const otherDialogOpen = Boolean(overlay || picker || inboxOpen) || [projectDraft, projects, tileAuthor, shortcuts, templates].some(view => view && !view.host);
  const dialogOpen = windowPageOpen || otherDialogOpen;

  const getActivitySessions = useMemo(() => {
    const project = (row: SessionRow) => ({id: row.id, title: sessionTitle(row), harness: row.harness ?? ''});
    let sessions: ReturnType<typeof project>[];
    return () => sessions ??= visibleRows.map(project);
  }, [visibleRows]);
  const jumpToActivitySource = useCallback((sessionId: string, anchor: string) => {
    if (selection.current !== sessionId) return;
    workbench.current?.openTile('chat');
    setActivityChatJump({sessionId, anchor});
  }, [selection]);
  const selectChat = useCallback((session: SessionKey, project?: string) => {
    if (!compact) workbench.current?.openTile('chat');
    select(session, project);
  }, [compact, select]);
  const selectFromSidebar = useCallback((session: SessionKey) =>
    session === null ? selectChat(null) : select(session), [select, selectChat]);
  const newInProject = useCallback((project?: string) => selectChat(null, project), [selectChat]);
  const profiles = useProfilesSnapshot();
  const activeProfile = profiles?.active ?? null;
  useEffect(() => {
    void refreshProfiles();
    function refresh(event: Event) {
      sessionChanges.resync();
      loadProjects();
      if (event.type === 'focus') {
        void refreshProfiles();
        reloadFolder();
      } else void loadPins();
    }
    window.addEventListener('focus', refresh);
    window.addEventListener('omgui-workspace-changed', refresh);
    return () => {
      window.removeEventListener('focus', refresh);
      window.removeEventListener('omgui-workspace-changed', refresh);
    };
  }, [loadPins, loadProjects, reloadFolder, sessionChanges]);
  const [fileViews, setFileView, resetFileViews] = useTileViews<FileView>();
  const openFiles = useCallback((view: FileView) => {
    const bench = workbench.current;
    if (!bench) return;
    const instance = bench.instanceFor('files');
    setFileView(instance, view);
    bench.openTile(instance);
  }, [setFileView]);
  const toast = useToast();
  const [layoutRecovery, setLayoutRecovery] = useState<LayoutRecovery>();
  useEffect(() => {
    if (!layoutRecovery) return;
    const kept = layoutRecovery.backup
      ? ` The old file was kept at ${layoutRecovery.backup}.`
      : ' A copy of the old file couldn’t be made, so it was left in place and layout changes won’t be saved.';
    const body = layoutRecovery.kind === 'unreadable'
      ? `Your saved pane layout couldn’t be read, so the default layout is shown.${kept}`
      : `Parts of your saved pane layout couldn’t be restored and were left out.${kept}`;
    const dismiss = toast({
      body, type: layoutRecovery.kind === 'unreadable' ? 'error' : 'info', isAutoHide: false,
      endContent: <Button label="Apply profile layout" size="sm" variant="secondary" onClick={() => {
        const profile = getProfilesSnapshot()?.active;
        if (profile) workbench.current?.applyLayout(profile);
        else workbench.current?.openTile('profiles');
        dismiss();
      }} />,
    });
    setLayoutRecovery(undefined);
  }, [layoutRecovery, toast]);
  const [profileDraft] = useState(() => createProfileDraft({
    sources() {
      const live = workbench.current?.snapshot;
      return {profile: getProfilesSnapshot()?.active, theme: getLiveTheme(), live: live && canEditProfiles() ? live : live && {...live, dirty: false}};
    },
    toProfileLayout: profileLayoutForSave,
    fromProfileLayout: layout => profileLayoutToElectronLayout(layout),
    editable: editableLayout,
    matchesSaved: matchesSavedLayout,
    previewTheme,
    save: input => applyProfileChange(() => client().profilesSave(input)),
    async create(input) {
      const result = await client().profilesCreate(input);
      setProfiles(result.snapshot);
      return result;
    },
    adoptLayout: (layout, slug) => workbench.current?.adoptLayout(layout, slug),
    markSaved: () => workbench.current?.markSaved(),
    refreshTheme: refreshThemeNow,
  }));
  const openProfile = useCallback((slug: string) => duringProfileSwitch(() => activateProfile(slug, workbench)), []);
  const switchProfile = useCallback((slug: string) => profileDraft.switchTo(() => openProfile(slug)), [profileDraft, openProfile]);
  const saveProfileAs = useCallback((name: string) => profileDraft.saveAs(name, openProfile), [profileDraft, openProfile]);
  const confirmQuit = useCallback((prompting: () => Promise<void>) => profileDraft.confirmLeave('quit', prompting), [profileDraft]);
  const tileTitles = useMemo(() => new Map(tileCatalog.definitions.map(({id, title}) => [id, title])), [tileCatalog.definitions]);

  const runWorkspaceCommand = useCallback((command: WorkspaceShortcutId, host?: HTMLElement | null, current = id) => {
    switch (command) {
      case 'project.create':
        return void createProject(host ?? activeHost());
      case 'input.focus':
        changePage(null, () => {
          if (composerEditor.current?.checkVisibility({visibilityProperty: true})) focusEditor();
        }, host);
        return;
      case 'sidebar.search':
        return void focusSidebarSearch();
      case 'keymap.show':
        return void setShortcuts({host: host ?? activeHost()});
    }
    const project = current === id || !command.startsWith('project.') ? undefined
      : catalog.getRow(current)?.project?.trim() ?? null;
    const doc = host?.ownerDocument ?? document;
    const sidebar = Array.from(workbench.current?.visible ?? [], tile => sidebars.get(tile))
      .find(view => view?.host?.ownerDocument === doc);
    const order = sidebar?.order ?? (doc === document ? sidebars.get(undefined)?.order : undefined);
    const destination = sessionDestination(sections, current, command, project, order);
    if (command === 'session.new') selectChat(null);
    else if (destination !== undefined) select(destination);
    return destination;
  }, [activeHost, catalog, changePage, createProject, focusEditor, focusSidebarSearch, id, sections, select, selectChat, sidebars]);

  const [buttonHost, setButtonHost] = useState<HTMLElement | null>(null);
  const {run: runButton, dialog: buttonDialog} = useButtonRunner(createActionHost, activeProfile);
  const {bindings: buttonBindings, notices, topbar, workspaceButtons, composerButtons} = useMemo(() => {
    const placed = (place: 'topbar' | 'tile' | 'composer') =>
      activeProfile ? placedButtons(activeProfile.bars, activeProfile.buttons, place) : [];
    return {
      ...buttonShortcuts(activeProfile?.buttons ?? [], navigator.platform, activeProfile?.origin),
      topbar: placed('topbar'), workspaceButtons: placed('tile'), composerButtons: placed('composer'),
    };
  }, [activeProfile]);

  useEffect(() => {
    if (!buttonBindings.length) return;
    function onKeyDown(event: KeyboardEvent) {
      const options = {platform: navigator.platform, dialogOpen};
      const button = matchCustomShortcut(event, buttonBindings, options);
      if (!button) return;
      event.preventDefault();
      runButton(button);
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [buttonBindings, dialogOpen, runButton]);

  const updateDraft = useCallback((session: SessionKey, draft: Draft) => {
    claimDraft();
    drafts.setDraft(session, draft);
  }, [claimDraft, drafts]);

  const draftLaunch = useDraftLaunch({
    newProject, projectsRevision, historyLoading: history.status === 'loading', operations, navigation,
    claimDraft, select, setCreated, focusEditor, invalidateHistory, sessionLaunchChoices, clearSessionLaunchChoices,
    projectRepaired(project, folder, stillHere) {
      refreshProjects();
      loadProjects();
      if (stillHere && project) setFolder({folder, available: true});
    },
  });
  const {harnesses} = draftLaunch;
  const harness = id ? active?.harness : draftLaunch.harness;
  const localHarness = harness ?? null;
  const remote = id?.startsWith('peer:') ?? false;

  const pinSession = useCallback(async (session: string, pinned: boolean) => { await changePin('session', session, pinned); }, [changePin]);
  const pinProject = useCallback(async (project: string, pinned: boolean) => { await changePin('project', project, pinned); }, [changePin]);
  const projectChanged = useCallback((project: string, renamedTo?: string) => {
    setExpanded(current => {
      const wasOpen = current.get(project);
      if (wasOpen === undefined) return current;
      const next = new Map(current);
      next.delete(project);
      if (renamedTo) next.set(renamedTo, wasOpen);
      return next;
    });
    catalog.projectChanged(project, renamedTo);
    if (project !== renamedTo && projectNames.length) {
      setProjectNames(renamedTo ? projectNames.map(name => name === project ? renamedTo : name) : projectNames.filter(name => name !== project));
    }
    invalidateHistory();
    void loadPins();
    loadProjects();
    refreshProjects();
  }, [catalog, invalidateHistory, loadPins, loadProjects, projectNames, setProjectNames, refreshProjects]);

  const sessionRemoved = useCallback((session: string) => {
    if (selection.current === session) select(null);
    sessionChanges.publish({resync: false, changed: [], removed: [session]});
  }, [select, sessionChanges, selection]);
  useEffect(() => catalog.onRemoved(sessionRemoved), [catalog, sessionRemoved]);

  const sessionForked = useCallback((session: string) => {
    select(session);
    invalidateHistory();
  }, [select, invalidateHistory]);

  const sessionChanged = useCallback((kind: 'rename' | 'move' | 'delete', session: string) => {
    if (kind === 'delete') {
      catalog.remove(session);
      operations.clear(session);
      removeSessionPin(session);
      sessionRemoved(session);
    } else {
      invalidateHistory();
    }
    if (kind !== 'rename') loadProjects();
    refreshProjects();
  }, [catalog, operations, removeSessionPin, sessionRemoved, invalidateHistory, loadProjects, refreshProjects]);

  const openRules = useCallback(() => {
    changePage({name: 'Configs', rules: {harness, project: selectedProject, remote}});
  }, [changePage, harness, selectedProject, remote]);
  const answer = useCallback(async (decision: string, values: string[], reason: string) => {
    if (!id) return;
    await client().answer(id, decision, values, reason);
    invalidate(id);
    invalidateHistory();
  }, [id, invalidate, invalidateHistory]);

  function createActionHost(): Omit<RendererActionHost, 'notify' | 'runShell'> & {context: ProfileButtonContext} {
    const target = createActionSession(id);
    const host = activeHost();
    setButtonHost(host);
    return {
      context: {session: id, project: selectedProject ?? null},
      openWorkspace: field => {
        setWorkspaceTarget(previous => ({field, nonce: (previous?.nonce ?? 0) + 1}));
        workbench.current?.openTile('profiles');
      },
      openDiff: () => openFiles('diff'),
      openTile: tile => workbench.current?.openTile(tile),
      closeTile: tile => workbench.current?.closeTile(tile),
      focusTile: tile => { workbench.current?.focusTile(tile); },
      closeActiveTile: () => workbench.current?.closeActiveTile(),
      maximizeActivePane: () => workbench.current?.maximizeActivePane(),
      resetLayout: () => workbench.current?.resetLayout(),
      runLayoutCommand: command => workbench.current?.runLayoutCommand(command),
      navigate: command => target.move(runWorkspaceCommand(command, host, command === 'session.new' ? null : target.resolve())),
      interruptSession: async () => {
        const session = target.resolve();
        if (!session) return 'No active session to interrupt.';
        return control(session, 'interrupt');
      },
      focusComposer: focusEditor,
      focusSidebarSearch,
      toggleSessionPin: async () => {
        const session = target.resolve();
        if (!session) return 'No active session to pin.';
        const pinned = (await client().listSessionPins()).includes(session);
        return changePin('session', session, !pinned);
      },
      showKeymap: () => runWorkspaceCommand('keymap.show', host),
      openPage: name => {
        if (name === 'Harnesses') changePage({name: 'Settings', settings: 'Harnesses', host});
        else if (name === 'Projects') openProjects(host);
        else openPage(name, undefined, host);
      },
      insertDraft: text => {
        if (!text) return;
        const session = target.resolve();
        const {draft} = drafts.getSnapshot(session);
        updateDraft(session, changeDraftText(draft, draft.text + text));
        focusEditor();
      },
      sendPrompt: async text => {
        const session = await target.promptTarget(draftLaunch.startForPrompt);
        return send(session, {...emptyDraft, text});
      },
      selectTheme: theme => editTheme({kind: 'select', id: theme}),
      setThemeOverride: (key, value) => editTheme({kind: 'override', key, value}),
      switchProfile: slug => editProfile(async () => { await switchProfile(slug); }),
      copyText: text => navigator.clipboard.writeText(text),
    };
  }

  function addWorkspaceActions(actions: PickerAction[], host?: HTMLElement) {
    const settingsScope: Record<SettingsTab, string> = {
      General: 'App', Harnesses: 'App', Extensions: 'App', 'Web app': 'Connections', Appearance: 'Profile', Accounts: 'Harness accounts', Interop: 'Across harnesses',
    };
    function destination(page: WorkspacePage) {
      const tab = page.settings ?? page.config;
      actions.push({
        id: ['page', page.name, tab].join('.'),
        label: page.config ? configTabLabel(page.config) : tab ?? page.name,
        description: page.settings ? `Settings: ${settingsScope[page.settings]}`
          : page.config ? 'Configs' : page.name === 'Configs' ? 'Harness and project configuration'
          : page.name === 'Settings' ? 'Application and connections' : 'Workspace',
        run: () => changePage({...page, host}),
      });
    }
    if (!id && draftLaunch.readiness.ready) actions.push({
      id: 'session.start', label: 'Start session', description: 'Start without sending your draft',
      run: () => { void draftLaunch.start(false); },
    });
    actions.push({id: 'projects.browse', label: 'Manage projects', run: () => openProjects(host)});
    destination({name: 'Settings'});
    destination({name: 'Configs'});
    destination({name: 'Usage'});
    destination({name: 'Updates'});
    for (const settings of settingsTabs) destination({name: 'Settings', settings});
    for (const config of configTabs) destination({name: 'Configs', config});
    if (!controlAccess || controlAccess.disabled) return;
    for (const level of controlAccess.efforts) {
      if (level === controlAccess.effort) continue;
      actions.push({
        id: `composer.effort.${level}`,
        label: `Effort: ${effortLabel(level)}`,
        description: 'Change reasoning effort for this model',
        run: () => { void controlAccess.select('effort', level); },
      });
    }
  }

  const historyProps = {history, hasDelegated, showDelegated, onShowDelegated: setShowDelegated, pins, onSessionChanged: sessionChanged};
  const projectProps = {projectPins, onPinProject: pinProject, onProjectChanged: projectChanged};
  const sidebarProps = {
    ...historyProps, ...projectProps, historyRows, listed, sections,
    search, searching, onSearch: setSearch, onSetProjectExpanded: setProjectExpanded,
    selection: id, newSessionIcon, searchFocusRequest, pinError, onRetryPins: loadPins,
    projectListError: projectListError !== undefined, onRetryProjects: loadProjects, onPin: pinSession, onNewInProject: newInProject,
    onMoveSession: useCallback(async (session: string, project: string | null) => {
      await client().moveSession(session, project);
      sessionChanged('move', session);
      if (project) setProjectExpanded(project, true);
    }, [sessionChanged, setProjectExpanded]),
    onSelect: selectFromSidebar, onNewProject: createProject, onOpenProjects: openProjects,
    onRetry: refreshHistory, onOpenPage: openPage,
  };
  const mobileTools = useMemo(() => ({
    waiting: inbox.length,
    onInbox: () => setInboxOpen(true),
  }), [inbox.length]);

  const workspace = folderError === undefined ? folder : null;
  const sessionContext = {
    id,
    project: id === null ? newProject : active?.project,
    harness,
    openProjects: () => openProjects(),
  };
  const [pluginsRequest, setPluginsRequest] = useState<{project: string}>();
  const openSessionTab = useCallback((tab: SessionTab) => {
    const bench = workbench.current;
    if (!bench) return;
    const instance = bench.instanceFor('session');
    setSessionTab(instance, tab);
    bench.openTile(instance);
  }, [setSessionTab]);
  const openFromTitle = useCallback<ComponentProps<typeof SessionTitleMenu>['onOpen']>(tile => tile === 'session-activity'
    ? openSessionTab('activity') : tile === 'session' ? openSessionTab('branches')
    : tile === 'files' || tile === 'diff' ? openFiles(tile) : workbench.current?.openTile(tile), [openFiles, openSessionTab]);
  const [peerRequest, setPeerRequest] = useState<{manage: boolean}>();
  const desktop = client().host === 'desktop';
  const projectWorkspace = id ? undefined : workspace;
  const composerOptions = {
    ...sessionContext,
    openRules,
    pluginMenu: useMemo(() => desktop && <PluginMenu key={JSON.stringify([harness, selectedProject])}
      harness={harness} project={selectedProject ?? ''} onAccounts={() => openPage('Accounts')}
      onManage={() => {
        setPluginsRequest({project: selectedProject ?? ''});
        workbench.current?.openTile('tools');
      }} />, [desktop, harness, selectedProject, openPage]),
    chooseFolder: desktop ? async () => (await client().chooseProjectFolder())?.folder : undefined,
    openDecisions: () => openSessionTab('decisions'),
    onControlAccess: setControlAccess,
    waiting: active?.waiting ?? false,
    updateDraft, operations,
    newSession: draftLaunch,
    newWithHarness: useCallback((choice: string) => {
      draftLaunch.chooseHarness(choice);
      selectChat(null, selectedProject);
    }, [draftLaunch.chooseHarness, selectChat, selectedProject]),
    mobile: mobileWeb,
    projectMenu: useMemo(() => desktop ? <ProjectMenu projects={projectNames} current={selectedProject}
      onSelect={newInProject} onCreate={() => createProject(activeHost())} onManage={() => openProjects()}
      workspace={projectWorkspace} disabled={draftLaunch.starting} remote={remote} /> : undefined,
    [desktop, projectNames, selectedProject, newInProject, createProject, activeHost, openProjects, projectWorkspace, draftLaunch.starting, remote]),
    peerMenu: useMemo(() => {
      function openPeers(manage: boolean) {
        setPeerRequest({manage});
        workbench.current?.openTile('peers');
      }
      return !mobileWeb && <PeerMenu remote={remote} onNew={() => selectChat(null)}
        onManage={() => openPeers(true)} onOpen={() => openPeers(false)} />;
    }, [mobileWeb, remote, selectChat]),
    commandSearch: useMemo(() => <Button label="Command palette" className="command-trigger" aria-haspopup="dialog" tooltip="Command palette" variant="ghost" size="sm" isIconOnly
      icon={<InputIcon name="search" />}
      onClick={event => workbench.current?.openCommandPalette(event.currentTarget.ownerDocument)} />, []),
    composerControls: composerButtons.length > 0 && <ProfileButtonBar label="Composer buttons" buttons={composerButtons} run={runButton} />,
  };
  const conversationOptions = {
    ...sessionContext,
    title: active ? sessionTitle(active) : id ? 'Session' : 'New session',
    renderTitle: active && !remote ? (cwd?: string, branch?: string) =>
      <SessionTitleMenu key={active.id} id={active.id} title={active.title} project={active.project}
        cwd={cwd} branch={branch} pinned={pins?.has(active.id)} onPin={pinSession} onChanged={sessionChanged}
        onOpen={openFromTitle} /> : undefined,
    activityChatJump,
    openChildSession: select,
    focusRequest,
    editor: composerEditor,
    workspace,
    answer,
    topbarControls: topbar.length > 0 && <ProfileButtonBar label="Topbar buttons" buttons={topbar} run={runButton} />,
    mobileActions: mobileWeb ? {openPage, openRules, manageTiles: () => showTileAuthor(),
      openCommands: () => workbench.current?.openCommandPalette(document)} : undefined,
    compactNav: mobileWeb ? phone && (
      <Button label="Sessions" aria-haspopup="dialog" aria-expanded={picker} isIconOnly variant="ghost"
        className={inbox.length ? 'mobile-sessions-pending' : undefined}
        aria-description={inbox.length ? `Inbox: ${inbox.length} waiting` : undefined}
        icon={<Icon icon="menu" />} onClick={showPicker} />
    ) : compact && (
      <HStack className="compact-navigation" gap={1} vAlign="center">
        <Button label="Sessions" size="sm" variant="ghost" icon={<Icon icon="viewColumns" size="sm" />} onClick={showPicker} />
        <Button label="New project" tooltip="New project" size="sm" variant="ghost" isIconOnly
          icon={<Icon icon={FolderPlus} size="sm" />} onClick={event => createProject(tileDialogHost(event.currentTarget))} />
        <Button label="Manage tiles" tooltip="Manage tiles" size="sm" variant="ghost" isIconOnly
          icon={manageTilesIcon} onClick={() => showTileAuthor()} />
      </HStack>
    ),
    compactNew: compact && (
      <Button label="New session" tooltip="New session" size="sm" variant="ghost" isIconOnly
        icon={newSessionIcon}
        onClick={newSession} />
    ),
  };

  const projectTool = useCallback((tile: keyof typeof projectPanels, {detached}: TileView, revision: number | '', isVisible = true) => {
    if (!active?.project || active.id.startsWith('peer:')) {
      const action = tile === 'files' ? 'browse files' : tile === 'diff' ? 'view changes' : 'start a shell';
      return <Text role="status" color="secondary">Open a local chat in a registered project to {action}.</Text>;
    }
    const Panel = projectPanels[tile];
    return <Panel key={`${active.id}:${active.project}:${detached}:${revision}`} session={active.id} project={active.project} isVisible={isVisible} />;
  }, [active?.id, active?.project]);
  const tiles: TileRenderers = {
    ...sharedTiles,
    sidebar: ({host, instance}) => <Sidebar {...sidebarProps} host={host} instance={instance} orders={sidebars} />,
    files: useCallback(view => <FilesTile mode={fileViews.get(view.instance) ?? 'files'} onChange={mode => setFileView(view.instance, mode)}
      files={projectTool('files', view, projectsRevision)} diff={projectTool('diff', view, projectsRevision)} />, [fileViews, setFileView, projectTool, projectsRevision]),
    terminal: useCallback(view => <TerminalTile shown={view.shown} detached={view.detached}
      local={isVisible => projectTool('terminal', view, '', isVisible)} remote={<RemoteShellPanel />} />, [projectTool]),
    surfaces,
    'screen.models': useCallback(({instance}) => (
      <ModelsScreen session={id} project={newProject} harness={localHarness} sessionProject={active?.project}
        request={instance === 'screen.models' ? editorRequest : undefined} />
    ), [id, newProject, localHarness, active?.project, editorRequest]),
    extensionTile: useCallback(tile => <ExtensionTile tile={tile} sessionId={id} />, [id]),
    agents: useCallback(({shown}) => <LiveAgentsPanel sessionId={id} shown={shown} onSelectSession={select} />, [id, select]),
    session: ({instance, shown, visible, detached}) => {
      const sessionTab = sessionTabs.get(instance) ?? 'decisions';
      const activitySession = active && showSession(active, pins, showDelegated) ? active : undefined;
      const selectTab = (tab: SessionTab) => setSessionTab(instance, tab);
      return (
        <SessionTile tab={sessionTab} onSelect={selectTab}
          decisions={<ConversationTile instance={instance} tile="session" visible={visible} detached={detached} />}
          activity={<SessionActivityPanel branchesOpen={sessionTab === 'branches'}
            title={activitySession && conversationOptions.title} sessionHarness={activitySession?.harness}
            onBranchesChange={open => selectTab(open ? 'branches' : 'activity')} sessionId={id} shown={shown} getSessions={getActivitySessions}
            onOpenTimeline={activateSession} onJumpToChat={jumpToActivitySource}
            onForked={sessionForked}
            onRewound={(session, {draft, status}) => {
              const recovery = draft && status === 'recovery';
              if (draft) updateDraft(recovery ? null : session, {...emptyDraft, text: draft});
              if (recovery) select(null, active?.project ?? undefined);
              else {
                invalidate(session);
                if (draft) focusEditor();
              }
              invalidateHistory();
            }}
            onOpenDecisions={() => selectTab('decisions')} />}
          jobs={<BackgroundJobsPanel sessionId={id} shown={shown} />}
          notes={<NotesPanel />}
          history={<SessionsScreen {...historyProps} rows={visibleRows} activeSessionId={id}
            onSelectSession={selectChat} onNewSession={() => selectChat(null)} onPinSession={pinSession} onRefresh={refreshHistory} />}
        />
      );
    },
    btw: useCallback(({shown}) => (
      <SideQuestionsPanel sessionId={id} shown={shown} onFindSession={focusSidebarSearch} />
    ), [id, focusSidebarSearch]),
    profiles: useCallback(({instance}) => <WorkspaceManager
      target={instance === (workspaceTarget?.instance ?? 'profiles') ? workspaceTarget : undefined}
      draft={profileDraft} canEdit={canEditProfiles()} reopen={() => workbench.current?.openTile(instance)} titles={tileTitles} switchProfile={switchProfile} saveAs={saveProfileAs} run={runButton}
      toggleLayoutLock={() => workbench.current?.runLayoutCommand('layout.lock.toggle')}
      workspaceButtons={<ProfileButtonBar label="Workspace buttons" buttons={workspaceButtons} run={runButton} />}
    />, [workspaceTarget, profileDraft, tileTitles, switchProfile, saveProfileAs, workspaceButtons, runButton]),
    peers: useCallback(({instance}) => <PeersTile request={instance === 'peers' ? peerRequest : undefined}
      navigation={navigation} select={select} invalidateHistory={invalidateHistory} />, [peerRequest, navigation, select, invalidateHistory]),
    tools: useCallback(({detached, instance}) => <section className="standalone-tools" aria-label="Tools">
      <ToolsPanel detached={detached} pluginsRequest={instance === 'tools' ? pluginsRequest : undefined} harness={localHarness} harnesses={harnesses} />
    </section>, [pluginsRequest, localHarness, harnesses]),
  };
  const workbenchView = (
      <TileWorkbench profileSlug={profiles?.activeSlug} compact={compact} definitions={tileCatalog.definitions} unavailable={tileCatalog.unavailable}
        initialSessionReady={selectedId !== undefined || history.status === 'error'} commandsRef={workbench}
        revealSidebarRequest={revealSidebarRequest} dialogOpen={dialogOpen}
        workspaceDialogOpen={otherDialogOpen} runWorkspaceCommand={runWorkspaceCommand}
        openTemplates={host => setTemplates({name: '', host: host ?? activeHost()})}
        sessionsPicker={sessionsPicker}
        addWorkspaceActions={addWorkspaceActions}
        onLayoutChange={profileDraft.sourcesChanged} onLayoutRecovery={setLayoutRecovery} onApplyProfile={resetFileViews}
        author={{status: tileCatalog.status, open: showTileAuthor, retry: retryTiles}}
        tiles={tiles}
        renderUserTile={(instance, definition) =>
          <UserTileBody instance={instance} definition={definition} session={id} />} />
  );
  return (
    <section className="workspace" data-mobile-nav={mobileWeb || undefined}>
      <NotesProvider project={active?.project ?? null} projects={projectList} confirmClose={confirmQuit}>
      <SessionFeed value={sessionChanges}>
      <ActivitySessionProvider>
        {tabletSidebar && <Sidebar {...sidebarProps} mobile={mobileTools} />}
        <ChatSurfaces.Provider value={chatSurfaces}>
          <SelectedTranscript store={transcripts} id={id}>
            <ComposerContext value={composerOptions}>
              <ConversationTilesProvider options={conversationOptions} sessionTabs={sessionTabs}>{workbenchView}</ConversationTilesProvider>
            </ComposerContext>
          </SelectedTranscript>
        </ChatSurfaces.Provider>
        {overlay}
        {compact && !tabletSidebar && <Dialog ref={sessionsPicker} aria-label="Sessions" isOpen={picker} onOpenChange={setPicker}
          variant={phone ? 'fullscreen' : 'standard'} width="min(90vw, 23rem)" maxHeight="min(75dvh, 38rem)" padding={0}>
          <Sidebar {...sidebarProps} mobile={phone ? mobileTools : undefined} onClose={closePicker}
            orders={picker && !phone ? sidebars : undefined} />
        </Dialog>}
      </ActivitySessionProvider>
      {mobileWeb && inboxOpen && <MobileInbox inbox={inbox} onClose={() => setInboxOpen(false)}
        onSelect={session => { setInboxOpen(false); select(session); }} />}
      {renderPages(id, localHarness, harnesses)}
      </SessionFeed>
      <LeaveProfileDialog draft={profileDraft} />
      {templates && <TileDialogHost.Provider value={templates.host}>
        <LayoutTemplates initialName={templates.name} switchProfile={async (slug, review) => {
          const switched = await switchProfile(slug);
          if (switched && review) setFileView('files', 'diff');
          return switched;
        }} onClose={() => setTemplates(undefined)} />
      </TileDialogHost.Provider>}
      {projects && <Dialog host={projects.host} aria-label="Projects" isOpen width="min(92dvw, 56rem)" maxHeight="85dvh" padding={0}
        onOpenChange={open => { if (!open) setProjects(undefined); }}>
        <ProjectsScreen {...projectProps} revision={projectsRevision} onClose={() => setProjects(undefined)} onNewProject={() => createProject(projects.host)}
          onNewInProject={project => { setProjects(undefined); newInProject(project); }}
          onSelectSession={session => { setProjects(undefined); selectChat(session); }} />
      </Dialog>}
      </NotesProvider>
      {projectDraft && <TileDialogHost.Provider value={projectDraft.host}>
        <NewProjectDialog initial={projectDraft} projects={projectNames} onClose={closeProjectDraft}
          onCreated={name => {
            closeProjectDraft();
            if (projects?.host === projectDraft.host) setProjects(undefined);
            setSearch('');
            projectChanged(name, name);
            newInProject(name);
          }} />
      </TileDialogHost.Provider>}
      {shortcuts && <Dialog host={shortcuts.host} aria-label="Keyboard shortcuts" isOpen width="min(90vw, 34rem)" maxHeight="85dvh"
        onOpenChange={onShortcutsChange}>
        <DialogHeader title="Keyboard shortcuts" onOpenChange={onShortcutsChange} />
        <VStack className="page-dialog-body" gap={3}>
          {shortcutList(KEYMAP)}
          {buttonBindings.length > 0 && <VStack gap={1}>
            <Heading level={3}>Profile buttons</Heading>
            {shortcutList(buttonBindings.map(({value, keys, eligibility}) => ({
              id: value.id, label: `Button: ${value.label}`, keys, description: eligibility.summary,
            })))}
          </VStack>}
          {notices.map(notice => (
            <Text key={notice} type="supporting">{notice}</Text>
          ))}
        </VStack>
        <HStack hAlign="end">
          <Button label="Close" size="sm" onClick={() => setShortcuts(undefined)} />
        </HStack>
      </Dialog>}
      {tileAuthor && <TileDialogHost.Provider value={tileAuthor.host}>
        <UserTileAuthor definitions={tileCatalog.definitions} unavailable={tileCatalog.unavailable} catalogNotices={tileCatalog.notices}
          initial={tileAuthor.initial} onChanged={reloadTiles} onClose={() => setTileAuthor(undefined)} />
      </TileDialogHost.Provider>}
      {buttonDialog && <TileDialogHost.Provider value={buttonHost}>{buttonDialog}</TileDialogHost.Provider>}
    </section>
  );
}
