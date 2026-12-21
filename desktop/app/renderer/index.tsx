// Copyright (c) Meta Platforms, Inc. and affiliates.

import type {HostApi, WorkspaceApi, SessionRow} from '../shared/api';
import type {ComposerApi} from '../../features/composer/shared/api';
import type {TranscriptApi} from '../../features/transcript/shared/api';
import type {ProjectsApi, ProjectWorkspace} from '../../features/projects/shared/api';
import type {NotesApi} from '../../features/notes/shared/api';
import {rendererClient} from '../../ui/client';
import {WorkspaceManager, type WorkspaceTarget} from './WorkspaceManager';
import {SessionTile, type SessionTab} from './SessionTile';
import {TerminalTile} from './TerminalTile';
import type {BuiltinInstance} from '../../features/tiling/shared/api';
import {TileTabs} from '../../ui/TileTabs';
import {Activity, useId, createRef, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode} from 'react';
import '@astryxdesign/core/reset.css';
import '@astryxdesign/core/astryx.css';
import '@astryxdesign/theme-neutral/fonts.css';
import '@astryxdesign/theme-neutral/theme.css';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader, PopupPlacementProvider, TileDialogHost, tileDialogHost} from '../../ui/TileDialog';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {NewProjectIcon, PlusIcon} from '../../ui/SidebarIcons';
import {Heading, Text} from '@astryxdesign/core/Text';
import {ProjectFileLink, FilesPanel} from '../../features/files/renderer/wiring';
import {TerminalView, TerminalPanel} from '../../features/terminal/renderer/wiring';
import {DiffPanel} from '../../features/diff/renderer/wiring';
import '../composition/extensions';
import {ExtensionSettings, GrantPrompt, extensionRenderers, useExtensionSettings} from '../../features/extensions/renderer/wiring';
import {jamExtension} from '../../features/jam/renderer/wiring';
import {
  BackgroundJobsPanel, LiveAgentsPanel, SideQuestionsPanel, HarnessesPanel, SessionActivityPanel, useDelegatedChildren, provideSessionActivity,
} from '../../features/session-activity/renderer/wiring';
import {ConversationTile, ConversationTilesProvider, type ActivityChatJump, provideChat} from '../../features/chat/renderer/wiring';
import {InputIcon} from '../../ui/InputIcons';
import type {SessionActionResult} from '../../features/composer/renderer/api';
import {
  Composer, ComposerContext, Elapsed, NewSessionControls, PendingMessage, changeDraftText, type Draft, createDraftStore, createSessionOperations, emptyDraft, useDraftLaunch, provideComposer, useConversationStatus, useOutgoing, imageColor, imageTokens,
} from '../../features/composer/renderer/wiring';
import {
  MessageContent, createTranscriptStore, SelectedTranscript, provideTranscript, useSelectedTranscript, useLiveTranscript, useDelegatedTranscript, copyTranscriptMath,
} from '../../features/transcript/renderer/wiring';
import {SessionFeed} from '../../ui/sessionFeed';
import {sessionTitle} from '../../features/sessions/shared/api';
import type {HistoryState} from '../../features/sessions/renderer/api';
import {
  SessionActionDialog, SessionTitleMenu, createSessionHistoryLoader, groupSessions, sessionSections, showSession, createSessionChangeFeed, sessionDestination, SessionsScreen,
} from '../../features/sessions/renderer/wiring';
import {formatShortcut, KEYMAP, matchCustomShortcut, matchShortcut, type WorkspaceShortcutId} from '../../ui/keymap';
import {
  SheetTitle, MobileHost, MobileNav, MobileChanges, Sidebar, MobileInbox, provideNavigation,
} from '../../features/navigation/renderer/wiring';
import {NotesPanel, NotesProvider} from '../../features/notes/renderer/wiring';
import {
  settingsTabs, configTabs, configTabLabel, type ConfigsTab, type SettingsTab, ModelRoles, PreferencesPanel, useDesktopPreferences, type ChatRulesContext, type SettingsLeaveGuard, providePreferences, stepChatTextSize, useGlowSettings,
} from '../../features/preferences/renderer/wiring';
import {PluginMenu, ToolPreview, SandboxPanel, ToolsPanel, filePreviewLineCounts} from '../../features/tools/renderer/wiring';
import type {ComposerControlAccess} from '../../features/session-controls/shared/api';
import {
  SessionControls, sessionLaunchChoices, clearSessionLaunchChoices, effortLabel, applyModelChoice, invalidateModelCatalog, provideSessionControls,
} from '../../features/session-controls/renderer/wiring';
import type {UsageSelection} from '../../features/usage/renderer/api';
import {UsageSummary, UsagePanel} from '../../features/usage/renderer/wiring';
import {UpdatesButton, UpdatesPanel} from '../../features/updates/renderer/wiring';
import {ProcessManagerTile} from '../../features/process-manager/renderer/wiring';
import {
  SurfaceReference, PreviewScope, SurfaceGallery, useSurfaceWorkspace, ChatSurfaces, turnSurfaceReferences,
} from '../../features/surfaces/renderer/wiring';
import {useCompact, useTabletSidebar} from '../../ui/responsive';
import {ProjectMenu, NewProjectDialog, ProjectActionDialog, ProjectsScreen, useNewProject} from '../../features/projects/renderer/wiring';
import {PeerMenu, PeersTile, providePeers} from '../../features/peers/renderer/wiring';
import {provideRemoteShell, RemoteShellPanel} from '../../features/remote-shell/renderer/wiring';
import {
  TileWorkbench, type TileAuthorStart, type TileRenderers, type TileView, type TileWorkbenchCommands, LayoutTemplates, type PickerAction, electronLayoutToProfileLayout, profileLayoutForSave, profileLayoutToElectronLayout, provideTiling, ompEditorDestination,
} from '../../features/tiling/renderer/wiring';
import type {ProfileButtonContext, ProfileLayout} from '../../features/profiles/shared/api';
import {
  ProfilesPanel, placedButtons, activateProfile, editProfile, refreshProfiles, useProfiles, useProfileEditor,
} from '../../features/profiles/renderer/wiring';
import {
  ButtonsPanel, ProfileButtonBar, useButtonRunner, buttonShortcuts, type RendererActionHost, createActionSession, provideButtons,
} from '../../features/buttons/renderer/wiring';
import {ModelsScreen, AgentDefinitionsScreen, provideDomainScreens} from '../../features/domain-screens/renderer/wiring';
import {UserTileBody, UserTileAuthor, useTileCatalog, provideUserTiles, UnavailableTile} from '../../features/user-tiles/renderer/wiring';
import './workspace.css';
import {ThemeAppearance, editTheme, refreshTheme, attachTheme, useThoughtStream} from '../../features/theme/renderer/wiring';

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
  Pick<ProjectsApi, 'projectWorkspace' | 'chooseProjectFolder'> &
  Pick<NotesApi, 'onNotesCloseRequested' | 'answerNotesClose' | 'listNoteProjects'>>;

const bundledExtensions = [jamExtension];
const {ExtensionSlot, useExtensionTiles} = extensionRenderers(bundledExtensions);

const slots = {
  UnavailableTile,
  ExtensionSettings, GrantPrompt,
  useVoiceHistory, voiceAnchors,
  useSelectedTranscript, useLiveTranscript, useDelegatedTranscript, copyTranscriptMath,
  filePreviewLineCounts,
  attachTheme, useThoughtStream,
  turnSurfaceReferences,
  applyModelChoice, invalidateModelCatalog,
  useDelegatedChildren,
  useProfileEditor,
  stepChatTextSize, useGlowSettings,
  useConversationStatus, useOutgoing, imageColor, imageTokens,
  AccountsPanel, HarnessesPanel, AgentDefinitionsScreen, ChatImage, Composer, DecisionCards, DiffPanel, Elapsed, NewSessionControls, PendingMessage,
  FullOutputAction, ImageInspector, ExtensionSlot, LiveVoice, codeFences: mermaidFences, MessageContent,
  MobileChanges, MobileHost, MobileNav, ModelRoles, NotesPanel, PreviewScope, ProjectActionDialog, ProjectFileLink,
  SessionActionDialog, SessionControls, SheetTitle, SurfaceGallery, SurfaceReference, TerminalView,
  ThemeAppearance, ToolPreview, ToolsPanel, UpdatesButton, UsageSummary, VoiceHistory, WebAppPanel,
};

const providers = [
  provideUserTiles,
  provideDecisions,
  provideSessionControls,
  provideSessionActivity,
  providePeers,
  provideVoice,
  provideTiling,
  provideButtons,
  provideChat, provideComposer, provideDomainScreens, provideNavigation,
  providePreferences, provideRemoteShell, provideTranscript,
];

function WorkspaceSlots({children}: {children: ReactNode}) {
  return providers.reduceRight<ReactNode>((content, provide) => provide(slots, content), children);
}

type SessionKey = string | null;
const noRows: SessionRow[] = [];
const newSessionIcon = <Icon icon={PlusIcon} size="sm" />;
const manageTilesIcon = (
  <svg aria-hidden="true" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeLinecap="round" strokeLinejoin="round">
    <path d="M6 4 2 8l4 4m4-8 4 4-4 4" />
  </svg>
);

const projectPanels = {files: FilesPanel, terminal: TerminalPanel, diff: DiffPanel};

function ProjectTool({tile, active, detached, projectsRevision}: {
  tile: keyof typeof projectPanels; active?: SessionRow; detached: boolean; projectsRevision: number;
}) {
  if (!active?.project || active.id.startsWith('peer:')) {
    const action = tile === 'files' ? 'browse files' : tile === 'diff' ? 'view changes' : 'start a shell';
    return <Text role="status" color="secondary">Open a local chat in a registered project to {action}.</Text>;
  }
  const Panel = projectPanels[tile];
  const revision = tile === 'terminal' ? '' : projectsRevision;
  return <Panel key={`${active.id}:${active.project}:${detached}:${revision}`} session={active.id} project={active.project} />;
}

type FileView = 'files' | 'diff';
function FilesTile({mode, onChange, browse, diff}: {
  mode: FileView; onChange: (view: FileView) => void; browse: ReactNode; diff: ReactNode;
}) {
  const id = useId();
  return <VStack className="files-tile" width="100%" height="100%" minHeight={0} gap={0}>
    <VStack paddingInline={3}>
      <TileTabs label="Project views" value={mode} onChange={onChange} options={[
        {label: 'Browse', value: 'files', panelId: id + '-files'}, {label: 'Diff', value: 'diff', panelId: id + '-diff'},
      ]} />
    </VStack>
    <Activity mode={mode === 'files' ? 'visible' : 'hidden'}>
      <VStack role="tabpanel" aria-label="Browse" id={id + '-files'} minHeight={0} style={{flex: 1}}>{browse}</VStack>
    </Activity>
    <Activity mode={mode === 'diff' ? 'visible' : 'hidden'}>
      <VStack role="tabpanel" aria-label="Diff" id={id + '-diff'} minHeight={0} style={{flex: 1}}>{diff}</VStack>
    </Activity>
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

export function Workspace() {
  return <PopupPlacementProvider><WorkspaceSlots><WorkspaceContent /></WorkspaceSlots></PopupPlacementProvider>;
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

  function renderPages(id: string | null, revision: number | undefined, localHarness: string | null,
    harnesses: React.ComponentProps<typeof PreferencesPanel>['harnesses']) {
    return pages.map(page => page.name !== 'Usage' ? (
      <Dialog key={page.key} host={page.host} data-workspace-page="" aria-label={page.name} className="preferences-dialog" isOpen variant={phone ? 'fullscreen' : 'standard'}
        width="min(92dvw, 64rem)" maxHeight="85dvh" padding={0}
        onOpenChange={open => { if (!open) changePage(null, undefined, page.host); }}>
        <DialogHeader title={page.name} hasDivider className="preferences-dialog-header"
          onOpenChange={open => { if (!open) changePage(null, undefined, page.host); }} />
        {page.host && page.host.ownerDocument !== document && <Text type="supporting">
          Reattach for native actions.
        </Text>}
        {page.editorError && <Text role="alert" type="supporting">{page.editorError}</Text>}
        {page.name === 'Updates' ? (
          <section className="page-dialog-body"><UpdatesPanel inDialog /></section>
        ) : (
          <PreferencesPanel page={page.name} initialConfig={page.rules ? 'Rules' : page.config}
            chatRules={page.rules} harness={localHarness} harnesses={harnesses}
            onAdvanced={() => openEditor(page, 'appearance')} onOpenOmpEditor={tab => openEditor(page, tab)}
            initialSettings={page.settings} leaveRef={page.leave} />
        )}
      </Dialog>
    ) : (
      <Dialog key={page.key} host={page.host} data-workspace-page="" aria-label={page.name} isOpen width="min(90vw, 48rem)" maxHeight="85dvh"
        onOpenChange={open => { if (!open) changePage(null, undefined, page.host); }}>
        <section className="page-dialog-body">
          <UsagePanel selection={page.selection} session={id} revision={revision} />
        </section>
        <Button label="Close" size="sm" variant="secondary" onClick={() => changePage(null, undefined, page.host)} />
      </Dialog>
    ));
  }

  return {activeHost, changePage, openPage, workspaceTarget, setWorkspaceTarget, editorRequest, renderPages,
    windowPageOpen: pages.some(page => !page.host)};
}

const sharedTiles: Pick<TileRenderers, 'chat' | 'process-manager' | 'sandbox'> = {
  chat: ({instance, visible, detached}) => <ConversationTile instance={instance} tile="chat" visible={visible} detached={detached} />,
  'process-manager': ({shown, detached}) => <ProcessManagerTile isVisible={shown} isDetached={detached} />,
  sandbox: ({detached}) => <section className="standalone-sandbox tools-panel" aria-label="Sandbox"><SandboxPanel detached={detached} /></section>,
};

function WorkspaceContent() {
  const compact = useCompact();
  const mobileWeb = compact && client().host === 'browser';
  const tabletSidebar = useTabletSidebar();
  const phone = mobileWeb && !tabletSidebar;
  const busyMessageMode = useDesktopPreferences();
  useExtensionSettings();
  const [sessionTabs, setSessionTabs] = useState<ReadonlyMap<BuiltinInstance, SessionTab>>(() => new Map());
  const notesCloseRequest = useRef<((id: number) => void) | null>(null);
  useLayoutEffect(() => client().onNotesCloseRequested(id => {
    if (notesCloseRequest.current) notesCloseRequest.current(id);
    else void client().answerNotesClose(id, 'allow');
  }), []);
  const [picker, setPicker] = useState(false);
  const workbench = useRef<TileWorkbenchCommands>(null);
  const {activeHost, changePage, openPage, workspaceTarget, setWorkspaceTarget, editorRequest, renderPages, windowPageOpen} =
    useWorkspacePages(workbench, compact, phone, setPicker);
  const {draft: projectDraft, open: createProject, close: closeProjectDraft} = useNewProject();
  const [inboxOpen, setInboxOpen] = useState(false);
  const [projects, setProjects] = useState<{host: HTMLElement | null}>();
  const openProjects = useCallback((host?: HTMLElement | null) => setProjects({host: host ?? activeHost()}), [activeHost]);
  const sessionsPicker = useRef<HTMLDialogElement>(null);
  const [history, setHistory] = useState<HistoryState>({status: 'loading'});
  const [{refresh, invalidate: invalidateHistory, cancel, markSeen, remove}] = useState(() =>
    createSessionHistoryLoader(() => client().listSessions(), setHistory));
  const [sessionChanges] = useState(createSessionChangeFeed);
  const [transcripts] = useState(() => createTranscriptStore(session => client().transcript(session)));
  const [pins, setPins] = useState<Set<string> | null>(null);
  const [projectPins, setProjectPins] = useState<Set<string> | null>(null);
  const [pinError, setPinError] = useState<string | null>(null);
  const [projectNames, setProjectNames] = useState<string[]>([]);
  const [projectListError, setProjectListError] = useState(false);
  const projectListRequest = useRef(0);
  const loadProjects = useCallback(async () => {
    const request = ++projectListRequest.current;
    try {
      const names = await client().listNoteProjects();
      if (request !== projectListRequest.current) return;
      setProjectNames(names);
      setProjectListError(false);
    } catch {
      if (request === projectListRequest.current) setProjectListError(true);
    }
  }, []);
  const loadPins = useCallback(async () => {
    try {
      const [sessions, projects] = await Promise.all([client().listSessionPins(), client().listProjectPins()]);
      setPins(new Set(sessions));
      setProjectPins(new Set(projects));
      setPinError(null);
    } catch {
      setPinError('Could not load pins.');
    }
  }, []);
  useEffect(() => { void loadPins(); }, [loadPins]);
  const changePin = useCallback(async (kind: 'session' | 'project', name: string, pinned: boolean): Promise<SessionActionResult> => {
    try {
      if (kind === 'session') await client().setSessionPinned(name, pinned);
      else await client().setProjectPinned(name, pinned);
      const update = kind === 'session' ? setPins : setProjectPins;
      update(current => {
        const next = new Set(current);
        if (pinned) next.add(name);
        else next.delete(name);
        return next;
      });
      setPinError(null);
      return true;
    } catch {
      const message = `Could not ${pinned ? 'pin' : 'unpin'} the ${kind}.`;
      setPinError(message);
      return message;
    }
  }, []);
  const [created, setCreated] = useState<SessionRow>();
  const [selectedId, setId] = useState<SessionKey>();
  const [activityChatJump, setActivityChatJump] = useState<ActivityChatJump>();
  const id = selectedId ?? null;
  const selection = useRef<SessionKey>(null);
  const listedSelection = useRef<SessionKey>(null);
  const [newProject, setNewProject] = useState<string>();
  const [draftWorkspace, setDraftWorkspace] = useState<{project: string; folder?: ProjectWorkspace}>();
  const navigation = useRef(0);
  const didSelectInitial = useRef(false);
  const [focusRequest, setFocusRequest] = useState(0);
  const composerEditor = useRef<HTMLTextAreaElement>(null);
  const [controlAccess, setControlAccess] = useState<ComposerControlAccess>();
  const composerActions = useMemo((): PickerAction[] | undefined => {
    if (!controlAccess || controlAccess.disabled) return;
    return controlAccess.efforts.filter(level => level !== controlAccess.effort).map(level => ({
      id: `composer.effort.${level}`,
      label: `Effort: ${effortLabel(level)}`,
      description: 'Change reasoning effort for this model',
      run: () => { void controlAccess.select('effort', level); },
    }));
  }, [controlAccess]);
  const [drafts] = useState(createDraftStore);
  const {tileCatalog, retryTiles, reloadTiles} = useTileCatalog();
  const [tileAuthor, setTileAuthor] = useState<{initial?: TileAuthorStart; host: HTMLElement | null}>();
  const [shortcuts, setShortcuts] = useState<{host: HTMLElement | null}>();
  const [templates, setTemplates] = useState<{name: string; host: HTMLElement | null}>();
  const [revealSidebarRequest, setRevealSidebarRequest] = useState(0);
  const [searchFocusRequest, setSearchFocusRequest] = useState(0);
  const [projectsRevision, setProjectsRevision] = useState(0);
  useEffect(() => {
    if (!newProject) return;
    let request = 0;
    const load = async () => {
      const revision = ++request;
      try {
        const folder = await client().projectWorkspace(newProject);
        if (revision === request) setDraftWorkspace({project: newProject, folder});
      } catch {
        if (revision === request) setDraftWorkspace({project: newProject});
      }
    };
    void load();
    window.addEventListener('focus', load);
    return () => {
      request++;
      window.removeEventListener('focus', load);
    };
  }, [newProject, projectsRevision]);

  const showTileAuthor = useCallback((initial?: TileAuthorStart, host?: HTMLElement | null) => {
    if (tileCatalog.status === 'error') retryTiles();
    setTileAuthor({initial, host: host ?? activeHost()});
  }, [activeHost, tileCatalog.status, retryTiles]);

  const focusEditor = useCallback(() => {
    setFocusRequest(request => request + 1);
  }, []);
  const [operations] = useState(() => createSessionOperations({
    api: client(), drafts, transcripts, navigation, focusEditor, invalidateHistory,
  }));
  const {send, invalidate, control} = operations;
  const operation = useSyncExternalStore(operations.subscribe, () => operations.get(id));

  const activateSession = useCallback((session: SessionKey, project?: string) => {
    didSelectInitial.current = true;
    navigation.current++;
    selection.current = session;
    markSeen(session);
    setId(session);
    setActivityChatJump(undefined);
    setNewProject(project);
    setPicker(false);
  }, [markSeen]);

  const select = useCallback((session: SessionKey, project?: string) => {
    activateSession(session, project);
    if (!mobileWeb) focusEditor();
  }, [activateSession, focusEditor, mobileWeb]);

  const refreshHistory = useCallback(() => { void refresh({background: true}); }, [refresh]);
  const newSession = useCallback(() => select(null), [select]);
  const closePicker = useCallback(() => setPicker(false), []);

  useEffect(() => {
    const unsubscribe = sessionChanges.subscribe(invalidateHistory);
    const disconnect = sessionChanges.connect(listener => client().watchSessionChanges(listener));
    void loadProjects();
    const refreshSidebar = () => { sessionChanges.resync(); void loadProjects(); };
    const workspaceChanged = () => { refreshSidebar(); void loadPins(); };
    window.addEventListener('focus', refreshSidebar);
    window.addEventListener('omgui-workspace-changed', workspaceChanged);
    return () => {
      window.removeEventListener('omgui-workspace-changed', workspaceChanged);
      disconnect();
      unsubscribe();
      window.removeEventListener('focus', refreshSidebar);
      projectListRequest.current++;
      cancel();
    };
  }, [invalidateHistory, cancel, loadProjects, loadPins, sessionChanges]);

  useEffect(() => {
    if (didSelectInitial.current || history.status !== 'ready') return;
    didSelectInitial.current = true;
    const initial = history.rows.find(row => !row.delegated);
    if (initial) activateSession(initial.id);
    else setId(null);
  }, [history, activateSession]);

  useEffect(() => {
    if (!compact || tabletSidebar) setPicker(false);
    if (!mobileWeb) setInboxOpen(false);
  }, [compact, mobileWeb, tabletSidebar]);

  const historyRows = history.status === 'loading' ? noRows : history.rows ?? noRows;
  const rows = useMemo(() => created && !historyRows.some(row => row.id === created.id)
    ? [created, ...historyRows] : historyRows, [created, historyRows]);
  const [search, setSearch] = useState('');
  const [showDelegated, setShowDelegated] = useState(false);
  const hasDelegated = useMemo(() => rows.some(row => row.delegated), [rows]);
  const visibleRows = useMemo(() => showDelegated ? rows : rows.filter(row => showSession(row, pins, false)),
    [rows, pins, showDelegated]);
  const [expanded, setExpanded] = useState(new Map<string, boolean>());
  const setProjectExpanded = useCallback((project: string, open: boolean) => {
    setExpanded(current => new Map(current).set(project, open));
  }, []);
  const terms = useMemo(() => search.toLocaleLowerCase().trim().split(/\s+/).filter(Boolean), [search]);
  const searching = terms.length > 0;
  const active = rows.find(row => row.id === id);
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
    const result = sessionSections(groups, searching, expanded, id);
    if (selectedProject) {
      const selected = result.projects.find(entry => entry.project === selectedProject);
      if (selected && !selected.active) {
        selected.active = true;
        selected.open = searching || (expanded.get(selectedProject) ?? true);
      }
    }
    if (projectPins?.size) {
      result.projects.sort((a, b) => Number(projectPins.has(b.project)) - Number(projectPins.has(a.project)));
    }
    return result;
  }, [groups, searching, expanded, id, projectPins, selectedProject]);

  const showPicker = useCallback(() => setPicker(true), []);
  const inbox = useMemo(() => mobileWeb ? historyRows.filter(row => row.waiting) : noRows, [mobileWeb, historyRows]);

  const {chatSurfaces, surfaces, overlay} = useSurfaceWorkspace(id, selection, workbench);
  const otherDialogOpen = Boolean(overlay || picker || inboxOpen) || [projectDraft, projects, tileAuthor, shortcuts, templates].some(view => view && !view.host);
  const dialogOpen = windowPageOpen || otherDialogOpen;

  const openCommands = useCallback((owner: Document) => workbench.current?.openCommandPalette(owner), []);
  const activitySessions = useMemo(() => visibleRows.map(row => ({
    id: row.id, title: sessionTitle(row), harness: row.harness ?? '',
  })), [visibleRows]);
  const jumpToActivitySource = useCallback((sessionId: string, anchor: string) => {
    if (selection.current !== sessionId) return;
    workbench.current?.openTile('chat');
    setActivityChatJump({sessionId, anchor});
  }, []);
  const selectChat = useCallback((session: SessionKey, project?: string) => {
    if (!compact) workbench.current?.openTile('chat');
    select(session, project);
  }, [compact, select]);
  const selectFromSidebar = useCallback((session: SessionKey) => {
    if (session === null) selectChat(null);
    else select(session);
  }, [select, selectChat]);
  const newInProject = useCallback((project: string) => selectChat(null, project), [selectChat]);
  const activeProfile = useProfiles().snapshot?.active ?? null;
  useEffect(() => {
    const reload = () => void refreshProfiles();
    reload();
    window.addEventListener('focus', reload);
    return () => window.removeEventListener('focus', reload);
  }, []);
  const [fileViews, setFileViews] = useState<ReadonlyMap<BuiltinInstance, FileView>>(() => new Map());
  const setFileView = useCallback((tile: BuiltinInstance, view: FileView) =>
    setFileViews(current => new Map(current).set(tile, view)), []);
  function openFiles(view: FileView) {
    setFileView('files', view);
    workbench.current?.openTile('files');
  }
  const applyProfileLayout = useCallback((layout: ProfileLayout) => {
    setFileViews(new Map());
    workbench.current?.applyLayout(profileLayoutToElectronLayout(layout));
  }, []);
  const currentProfileLayout = useCallback(() => {
    const layout = workbench.current?.snapshot?.layout;
    return layout && electronLayoutToProfileLayout(layout);
  }, []);
  const switchProfile = useCallback(async (slug: string) => {
    const next = await activateProfile(slug, () => profileLayoutForSave(workbench.current?.snapshot));
    if (!next) return;
    refreshTheme();
    if (next.active) applyProfileLayout(next.active.layout);
  }, [applyProfileLayout]);

  const runWorkspaceCommand = useCallback((command: WorkspaceShortcutId, host?: HTMLElement | null, current = id) => {
    switch (command) {
      case 'project.create':
        void createProject(host ?? activeHost());
        break;
      case 'input.focus':
        changePage(null, () => {
          if (composerEditor.current?.checkVisibility({visibilityProperty: true})) focusEditor();
        }, host);
        break;
      case 'sidebar.search':
        if (!compact) setRevealSidebarRequest(request => request + 1);
        else if (!tabletSidebar) showPicker();
        setSearchFocusRequest(request => request + 1);
        break;
      case 'keymap.show':
        setShortcuts({host: host ?? activeHost()});
        break;
      case 'session.new':
      case 'session.first':
      case 'session.next':
      case 'session.previous':
      case 'project.next':
      case 'project.previous': {
        const project = current === id || !command.startsWith('project.') ? undefined
          : rows.find(row => row.id === current)?.project?.trim() ?? null;
        const destination = sessionDestination(sections, current, command, project);
        if (command === 'session.new') selectChat(null);
        else if (destination !== undefined) select(destination);
        return destination;
      }
      default: command satisfies never;
    }
  }, [activeHost, changePage, compact, createProject, focusEditor, id, rows, sections, select, selectChat, showPicker, tabletSidebar]);

  const actionHost = useRef(createActionHost);
  const [buttonHost, setButtonHost] = useState<HTMLElement | null>(null);
  actionHost.current = createActionHost;
  const getActionHost = useCallback(() => actionHost.current(), []);
  const buttonContext = useCallback((): ProfileButtonContext => ({
    session: id,
    project: selectedProject ?? null,
  }), [id, selectedProject]);
  const {run: runButton, dialog: buttonDialog} = useButtonRunner(getActionHost, activeProfile, buttonContext);
  const buttonShortcutState = useMemo(
    () => buttonShortcuts(activeProfile?.buttons ?? [], navigator.platform, activeProfile?.origin),
    [activeProfile],
  );
  const buttonBindings = buttonShortcutState.bindings;
  const topbarButtons = useMemo(() => activeProfile ? placedButtons(activeProfile.bars, activeProfile.buttons, 'topbar') : [], [activeProfile]);
  const workspaceButtons = useMemo(() => activeProfile ? placedButtons(activeProfile.bars, activeProfile.buttons, 'tile') : [], [activeProfile]);
  const composerButtons = useMemo(() => activeProfile ? placedButtons(activeProfile.bars, activeProfile.buttons, 'composer') : [], [activeProfile]);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      const options = {platform: navigator.platform, dialogOpen};
      if (matchShortcut(event, options)) return;
      const button = matchCustomShortcut(event, buttonBindings, options);
      if (!button) return;
      event.preventDefault();
      runButton(button);
    }
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [buttonBindings, dialogOpen, runButton]);

  const updateDraft = useCallback((session: SessionKey, draft: Draft) => {
    didSelectInitial.current = true;
    drafts.setDraft(session, draft);
  }, [drafts]);

  const draftLaunch = useDraftLaunch({
    newProject, projectsRevision, historyLoading: history.status === 'loading', drafts, operations, navigation,
    didSelectInitial, select, setCreated, focusEditor, invalidateHistory, sessionLaunchChoices, clearSessionLaunchChoices,
    projectRepaired(project, folder, stillHere) {
      setProjectsRevision(value => value + 1);
      void loadProjects();
      if (stillHere && project) setDraftWorkspace({project, folder: {folder, available: true}});
    },
  });
  const {harness, harnesses} = draftLaunch;
  const localHarness = id ? active?.harness ?? null : harness;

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
    setNewProject(current => current === project ? renamedTo : current);
    setCreated(current => current?.project?.trim() === project ? {...current, project: renamedTo ?? null} : current);
    invalidateHistory();
    void loadPins();
    void loadProjects();
    setProjectsRevision(value => value + 1);
  }, [invalidateHistory, loadPins, loadProjects]);

  const clearSession = useCallback((session: string) => {
    operations.clear(session);
    setCreated(current => current?.id === session ? undefined : current);
    setPins(current => {
      if (!current?.has(session)) return current;
      const next = new Set(current);
      next.delete(session);
      return next;
    });
    drafts.clear(session);
    if (selection.current === session) select(null);
    sessionChanges.publish({resync: false, changed: [], removed: [session]});
  }, [operations, drafts, select, sessionChanges]);

  const sessionForked = useCallback((session: string) => {
    select(session);
    invalidateHistory();
  }, [select, invalidateHistory]);

  const sessionChanged = useCallback((kind: 'rename' | 'move' | 'delete', session: string) => {
    if (kind === 'delete') {
      remove(session);
      clearSession(session);
    } else {
      invalidateHistory();
    }
    if (kind !== 'rename') void loadProjects();
    setProjectsRevision(value => value + 1);
  }, [remove, clearSession, invalidateHistory, loadProjects]);

  useEffect(() => {
    if (history.status !== 'ready') return;
    if (created && history.rows.some(row => row.id === created.id)) {
      setCreated(current => current === created ? undefined : current);
    }
    if (id && history.rows.some(row => row.id === id)) listedSelection.current = id;
    else if (id && listedSelection.current === id) {
      listedSelection.current = null;
      if (selection.current === id) select(null);
      sessionChanges.publish({resync: false, changed: [], removed: [id]});
    } else {
      listedSelection.current = null;
    }
  }, [history, created, id, select, sessionChanges]);

  const openRules = useCallback(() => {
    changePage({name: 'Configs', host: activeHost(), rules: {
      harness: id ? active?.harness : harness,
      project: selectedProject,
      remote: id?.startsWith('peer:') ?? false,
    }});
  }, [activeHost, changePage, id, active?.harness, harness, selectedProject]);
  const answer = useCallback(async (decision: string, values: string[], reason: string) => {
    if (!id) return;
    await client().answer(id, decision, values, reason);
    invalidate(id);
    invalidateHistory();
  }, [id, invalidate, invalidateHistory]);

  function createActionHost(): Omit<RendererActionHost, 'notify' | 'runShell'> {
    const target = createActionSession(id);
    const host = activeHost();
    setButtonHost(host);
    return {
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
      focusSidebarSearch: () => runWorkspaceCommand('sidebar.search'),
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
      switchProfile: slug => editProfile(() => switchProfile(slug)),
      copyText: text => navigator.clipboard.writeText(text),
    };
  }

  const workspaceActions = useMemo((): PickerAction[] => {
    const settingsScope: Record<SettingsTab, string> = {
      General: 'App', Harnesses: 'App', Extensions: 'App', 'Web app': 'Connections', Appearance: 'Profile', Accounts: 'Harness accounts', Interop: 'Across harnesses',
    };
    const destination = (page: WorkspacePage): PickerAction => {
      const tab = page.settings ?? page.config;
      return {
        id: ['page', page.name, tab].join('.'),
        label: page.config ? configTabLabel(page.config) : tab ?? page.name,
        description: page.settings ? `Settings · ${settingsScope[page.settings]}`
          : page.config ? 'Configs' : page.name === 'Configs' ? 'Harness and project configuration'
          : page.name === 'Settings' ? 'Application and connections' : 'Workspace',
        run: host => changePage({...page, host}),
      };
    };
    return [
      ...(!id && draftLaunch.readiness.ready ? [{
        id: 'session.start', label: 'Start session', description: 'Start without sending your draft',
        run: () => { void draftLaunch.start(false); },
      }] : []),
      {id: 'projects.browse', label: 'Manage projects', run: openProjects},
      destination({name: 'Settings'}), destination({name: 'Configs'}),
      destination({name: 'Usage'}), destination({name: 'Updates'}),
      ...settingsTabs.map(settings => destination({name: 'Settings', settings})),
      ...configTabs.map(config => destination({name: 'Configs', config})),
      ...(composerActions ?? []),
    ];
  }, [changePage, composerActions, draftLaunch.readiness.ready, draftLaunch.start, id, openProjects]);

  const projectMenu = client().host === 'desktop' && !mobileWeb ? {
    projects: projectNames, current: selectedProject, onSelect: (project?: string) => selectChat(null, project),
    onCreate: () => createProject(activeHost()), onManage: () => openProjects(),
  } : undefined;

  const sidebarProps = (host?: HTMLElement) => ({
    history, sections, search, searching, onSearch: setSearch, onSetProjectExpanded: setProjectExpanded,
    hasDelegated, showDelegated, onShowDelegated: setShowDelegated,
    selection: id, newSessionIcon, searchFocusRequest,
    pins, pinError, projectPins, onRetryPins: loadPins,
    projectListError, onRetryProjects: loadProjects,
    onPin: pinSession, onPinProject: pinProject, onNewInProject: newInProject,
    onProjectChanged: projectChanged, onSessionChanged: sessionChanged,
    onMoveSession: async (session: string, project: string | null) => {
      await client().moveSession(session, project);
      sessionChanged('move', session);
      if (project) setProjectExpanded(project, true);
    },
    onSelect: selectFromSidebar, onNewProject: () => createProject(host), onOpenProjects: () => openProjects(host),
    onRetry: refreshHistory,
    onOpenPage: (name: SidebarPage, selection?: UsageSelection) => openPage(name, selection, host ?? null),
  });
  const mobileTools = useMemo(() => ({
    waiting: inbox.length,
    onInbox: () => setInboxOpen(true),
  }), [inbox.length]);

  const workspace = draftWorkspace && draftWorkspace.project === newProject ? draftWorkspace.folder ?? null : undefined;
  const sessionContext = {
    id,
    project: id === null ? newProject : active?.project,
    harness: id ? active?.harness : harness,
    openProjects: () => openProjects(),
  };
  const [pluginsRequest, setPluginsRequest] = useState<{project: string}>();
  function openSessionTab(tab: SessionTab) {
    setSessionTabs(current => new Map(current).set('session', tab));
    workbench.current?.openTile('session');
  }
  const [peerRequest, setPeerRequest] = useState<{manage: boolean}>();
  function openPeers(manage: boolean) {
    setPeerRequest({manage});
    workbench.current?.openTile('peers');
  }
  const composerOptions = {
    ...sessionContext,
    openRules,
    pluginMenu: client().host === 'desktop' && <PluginMenu key={JSON.stringify([sessionContext.harness, selectedProject])}
      harness={sessionContext.harness} project={selectedProject ?? ''} onAccounts={() => openPage('Accounts')}
      onManage={() => {
        setPluginsRequest({project: selectedProject ?? ''});
        workbench.current?.openTile('tools');
      }} />,
    chooseFolder: client().host === 'desktop' ? async () => (await client().chooseProjectFolder())?.folder : undefined,
    openDecisions: () => openSessionTab('decisions'),
    onControlAccess: setControlAccess,
    waiting: active?.waiting ?? false,
    drafts, updateDraft, operations, operation,
    newSession: draftLaunch,
    newWithHarness: (choice: string) => {
      draftLaunch.chooseHarness(choice);
      selectChat(null, selectedProject);
    },
    busyMessageMode,
    mobile: mobileWeb,
    projectMenu: projectMenu && <ProjectMenu {...projectMenu} workspace={id ? undefined : workspace}
      disabled={draftLaunch.starting} remote={Boolean(id?.startsWith('peer:'))} />,
    peerMenu: !mobileWeb && <PeerMenu remote={Boolean(id?.startsWith('peer:'))}
      onNew={() => selectChat(null)} onManage={() => openPeers(true)}
      onOpen={() => openPeers(false)} />,
    commandSearch: <Button label="Command palette" className="command-trigger" aria-haspopup="dialog" tooltip="Command palette" variant="ghost" size="sm" isIconOnly
      icon={<InputIcon name="search" />}
      onClick={event => openCommands(event.currentTarget.ownerDocument)} />,
    composerControls: <ProfileButtonBar label="Composer buttons" buttons={composerButtons} run={runButton} />,
  };
  const conversationOptions = {
    ...sessionContext,
    title: active ? sessionTitle(active) : id ? 'Session' : 'New session',
    renderTitle: active && !active.id.startsWith('peer:') ? (cwd?: string, branch?: string) =>
      <SessionTitleMenu key={active.id} row={active} cwd={cwd} branch={branch} pinned={pins?.has(active.id)}
        onPin={pinSession} onChanged={sessionChanged} onOpen={tile => tile === 'session-activity'
          ? openSessionTab('activity') : tile === 'session' ? openSessionTab('branches')
          : tile === 'files' || tile === 'diff' ? openFiles(tile) : workbench.current?.openTile(tile)} /> : undefined,
    activityChatJump,
    openChildSession: select,
    focusRequest,
    editor: composerEditor,
    workspace,
    answer,
    topbarControls: topbarButtons.length > 0 && <ProfileButtonBar label="Topbar buttons" buttons={topbarButtons} run={runButton} />,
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
          icon={<Icon icon={NewProjectIcon} size="sm" />} onClick={event => createProject(tileDialogHost(event.currentTarget))} />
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

  const projectsProps = {
    projectPins, revision: projectsRevision, onPinProject: pinProject,
    onNewProject: () => createProject(activeHost()),
    onSelectSession: selectChat, onNewInProject: newInProject, onProjectChanged: projectChanged,
  };
  const projectTool = useCallback((tile: keyof typeof projectPanels, {detached}: TileView) =>
    <ProjectTool tile={tile} active={active} detached={detached} projectsRevision={projectsRevision} />, [active, projectsRevision]);
  const tiles: TileRenderers = {
    ...sharedTiles,
    sidebar: ({host}) => <Sidebar {...sidebarProps(host)} />,
    files: useCallback(view => <FilesTile mode={fileViews.get(view.instance) ?? 'files'} onChange={mode => setFileView(view.instance, mode)}
      browse={projectTool('files', view)} diff={projectTool('diff', view)} />, [fileViews, setFileView, projectTool]),
    terminal: useCallback(view => <TerminalTile shown={view.shown} detached={view.detached}
      local={projectTool('terminal', view)} remote={<RemoteShellPanel />} />, [projectTool]),
    surfaces,
    'screen.models': useCallback(({instance}) => (
      <ModelsScreen session={id} project={newProject} harness={localHarness} sessionProject={active?.project}
        request={instance === 'screen.models' ? editorRequest : undefined} />
    ), [id, newProject, localHarness, active?.project, editorRequest]),
    extensionTile: useExtensionTiles(id),
    agents: useCallback(({shown}) => <LiveAgentsPanel sessionId={id} shown={shown} onSelectSession={select} />, [id, select]),
    session: ({instance, shown, visible, detached}) => {
      const sessionTab = sessionTabs.get(instance) ?? 'decisions';
      const setSessionTab = (tab: SessionTab) => setSessionTabs(current => new Map(current).set(instance, tab));
      return (
        <SessionTile tab={sessionTab} onSelect={setSessionTab}
          decisions={<ConversationTile instance={instance} tile="session" visible={visible} detached={detached} />}
          activity={<SessionActivityPanel branchesOpen={sessionTab === 'branches'}
            onBranchesChange={open => setSessionTab(open ? 'branches' : 'activity')} sessionId={id} shown={shown} sessions={activitySessions}
            onOpenTimeline={activateSession} onJumpToChat={jumpToActivitySource}
            onForked={sessionForked}
            onRewound={(rewoundSessionId, result) => {
              if (result.draft) {
                if (result.status === 'recovery') {
                  updateDraft(null, {...emptyDraft, text: result.draft});
                  select(null, active?.project ?? undefined);
                } else {
                  updateDraft(rewoundSessionId, {...emptyDraft, text: result.draft});
                  invalidate(rewoundSessionId);
                  focusEditor();
                }
              } else {
                invalidate(rewoundSessionId);
              }
              invalidateHistory();
            }}
            onOpenDecisions={() => setSessionTab('decisions')} />}
          jobs={<BackgroundJobsPanel sessionId={id} shown={shown} />}
          notes={<NotesPanel />}
          history={<SessionsScreen
            history={history}
            rows={visibleRows}
            hasDelegated={hasDelegated}
            showDelegated={showDelegated}
            onShowDelegated={setShowDelegated}
            pins={pins}
            activeSessionId={id}
            onSelectSession={selectChat}
            onNewSession={() => selectChat(null)}
            onPinSession={pinSession}
            onSessionChanged={sessionChanged}
            onRefresh={refreshHistory}
          />}
        />
      );
    },
    btw: useCallback(({shown}) => (
      <SideQuestionsPanel sessionId={id} shown={shown} onFindSession={() => runWorkspaceCommand('sidebar.search')} />
    ), [id, runWorkspaceCommand]),
    profiles: useCallback(({host, instance}) => <WorkspaceManager
      target={instance === (workspaceTarget?.instance ?? 'profiles') ? workspaceTarget : undefined}
      profiles={<ProfilesPanel
        switchProfile={switchProfile}
        applyLayout={applyProfileLayout}
        currentLayout={currentProfileLayout}
        openTemplates={name => setTemplates({name, host})}
        toggleLayoutLock={() => workbench.current?.runLayoutCommand('layout.lock.toggle')}
      />}
      appearance={<ThemeAppearance inWorkspace />}
      buttons={<>
        <ProfileButtonBar label="Workspace buttons" buttons={workspaceButtons} run={runButton} />
        <ButtonsPanel run={runButton} />
      </>}
    />, [workspaceTarget, switchProfile, applyProfileLayout, currentProfileLayout, workspaceButtons, runButton]),
    peers: useCallback(({instance}) => <PeersTile request={instance === 'peers' ? peerRequest : undefined}
      onSessionForked={sessionForked} />, [peerRequest, sessionForked]),
    tools: useCallback(({detached, instance}) => <section className="standalone-tools" aria-label="Tools">
      <ToolsPanel detached={detached} pluginsRequest={instance === 'tools' ? pluginsRequest : undefined} harness={localHarness} harnesses={harnesses} />
    </section>, [pluginsRequest, localHarness, harnesses]),
  };
  const workbenchView = (
      <TileWorkbench compact={compact} definitions={tileCatalog.definitions} unavailable={tileCatalog.unavailable}
        initialSessionReady={selectedId !== undefined || history.status === 'error'} commandsRef={workbench}
        revealSidebarRequest={revealSidebarRequest} dialogOpen={dialogOpen}
        workspaceDialogOpen={otherDialogOpen} runWorkspaceCommand={runWorkspaceCommand}
        openTemplates={host => setTemplates({name: '', host: host ?? activeHost()})}
        sessionsPicker={sessionsPicker}
        workspaceActions={workspaceActions}
        author={{status: tileCatalog.status, open: showTileAuthor, retry: retryTiles}}
        tiles={tiles}
        renderUserTile={(instance, definition) =>
          <UserTileBody instance={instance} definition={definition} session={id} revision={operation?.revision} />} />
  );
  return (
    <section className="workspace" data-mobile-nav={mobileWeb || undefined}>
      <NotesProvider project={active?.project ?? null} closeRequest={notesCloseRequest}>
      <SessionFeed value={sessionChanges}>
        {tabletSidebar && <Sidebar {...sidebarProps()} mobile={mobileTools} />}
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
          <Sidebar {...sidebarProps()} mobile={phone ? mobileTools : undefined} onClose={closePicker} />
        </Dialog>}
      </SessionFeed>
      </NotesProvider>
      {mobileWeb && inboxOpen && <MobileInbox inbox={inbox} onClose={() => setInboxOpen(false)}
        onSelect={session => { setInboxOpen(false); select(session); }} />}
      {renderPages(id, operation?.revision, localHarness, harnesses)}
      {templates && <TileDialogHost.Provider value={templates.host}>
        <LayoutTemplates initialName={templates.name} switchProfile={async (slug, review) => {
          await switchProfile(slug);
          if (review) setFileView('files', 'diff');
        }} onClose={() => setTemplates(undefined)} />
      </TileDialogHost.Provider>}
      {projects && <Dialog host={projects.host} aria-label="Projects" isOpen width="min(92dvw, 56rem)" maxHeight="85dvh" padding={0}
        onOpenChange={open => { if (!open) setProjects(undefined); }}>
        <ProjectsScreen {...projectsProps} onClose={() => setProjects(undefined)} onNewProject={() => createProject(projects.host)}
          onNewInProject={project => { setProjects(undefined); newInProject(project); }}
          onSelectSession={session => { setProjects(undefined); selectChat(session); }} />
      </Dialog>}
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
        onOpenChange={open => { if (!open) setShortcuts(undefined); }}>
        <DialogHeader title="Keyboard shortcuts" onOpenChange={open => { if (!open) setShortcuts(undefined); }} />
        <VStack className="page-dialog-body" gap={3}>
          <List edge="flush" density="compact" hasDividers>
            {KEYMAP.map(entry => (
              <ListItem key={entry.id} label={entry.label}
                endContent={<Text type="code" color="secondary">{formatShortcut(entry.keys, navigator.platform)}</Text>} />
            ))}
          </List>
          {buttonBindings.length > 0 && (
            <VStack gap={1}>
              <Heading level={3}>Profile buttons</Heading>
              <List edge="flush" density="compact" hasDividers>
                {buttonBindings.map(binding => (
                  <ListItem key={binding.value.id} label={`Button: ${binding.value.label}`}
                    description={binding.eligibility.summary}
                    endContent={<Text type="code" color="secondary">
                      {formatShortcut(binding.keys, navigator.platform)}
                    </Text>} />
                ))}
              </List>
            </VStack>
          )}
          {buttonShortcutState.notices.map(notice => (
            <Text key={notice} type="supporting" color="secondary">{notice}</Text>
          ))}
        </VStack>
        <HStack hAlign="end">
          <Button label="Close" size="sm" variant="secondary" onClick={() => setShortcuts(undefined)} />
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
