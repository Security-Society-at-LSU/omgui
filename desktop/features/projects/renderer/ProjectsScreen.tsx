import {client} from './client';
import {useCallback, useEffect, useRef, useState} from 'react';
import {DropdownMenu, DropdownMenuDivider, DropdownMenuItem} from '@astryxdesign/core/DropdownMenu';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '../../../ui/TileDialog';
import {Icon} from '@astryxdesign/core/Icon';
import {FolderIcon, PlusIcon} from '../../../ui/SidebarIcons';
import {Card} from '@astryxdesign/core/Card';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import type {ChosenProjectFolder, ProjectOverview, ProjectSettingsEdit, ProjectSummary, ProjectWorkspace} from '../shared/api';
import {HistoryList, ListHeader, ListNotice, PinButton, useHistoryList} from '../../../ui/HistoryList';
import {errorMessage} from '../../../app/shared/errorMessage';
import {remoteFeed, type RemoteFeed} from '../../../ui/remoteFeed';
import {ProjectActionDialog} from './ProjectActionDialog';
import type {ProjectAction} from './api';
import {
  addPinnedFile,
  canCreateProject,
  deleteProjectDescription,
  digestStatusText,
  projectEditor,
  projectFolderName,
  type ProjectEditor,
  filterProjects,
  formatProjectSessionMeta,
  formatProjectSummaryMeta,
  isProjectSettingsDirty,
  removePinnedFile,
  sessionCountLabel,
} from './projectsScreenModel';

export function ProjectMenu({projects, current, onSelect, onCreate, onManage, sidebar, disabled, remote, workspace}: {
  workspace?: ProjectWorkspace | null;
  projects: string[]; current?: string | null; onSelect: (project?: string) => void; onCreate: () => void;
  onManage: () => void; sidebar?: boolean; disabled?: boolean; remote?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const label = current || (remote ? 'Remote workspace' : 'No project');
  const folder = workspace === null ? 'Could not read the project folder' : workspace?.available === false
    ? workspace.folder ? `Folder unavailable: ${workspace.folder}` : 'Folder unavailable' : workspace?.folder;
  const search = projects.length > 7;
  const visible = search && query.trim() ? projects.filter(project =>
    project.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())) : projects;
  const toggle = (next: boolean) => {
    setOpen(next);
    if (!next) setQuery('');
  };
  return <DropdownMenu isMenuOpen={open} onOpenChange={toggle} placement={sidebar ? 'below' : 'above'}
    menuWidth="min(18rem, 85vw)" renderTrigger={trigger => sidebar
      ? <Button {...trigger} label="Manage projects" size="sm" variant="ghost" width="100%" className="sidebar-action"
          icon={<Icon icon={FolderIcon} size="sm" />}>
          Projects
        </Button>
      : <Button {...trigger} label="Projects" aria-description={folder ?? label} size="sm" variant="ghost"
          className="composer-project" icon={<Icon icon={FolderIcon} size="sm" />}
          tooltip={folder ?? (current ? label : 'Choose a project')} isDisabled={disabled}>
          <Text type="inherit" maxLines={1} className="session-context-project">{label}</Text>
        </Button>}
    header={<VStack gap={1} className="project-picker">
      <HStack vAlign="center" hAlign="between" paddingInlineStart={2}>
        <Text type="supporting" color="secondary" weight="semibold">Projects</Text>
        <Button label="New project" size="sm" variant="ghost" isIconOnly icon={<Icon icon={PlusIcon} size="sm" />}
          onClick={() => { toggle(false); onCreate(); }} />
      </HStack>
      {search && <TextInput label="Search projects" isLabelHidden placeholder="Search projects" size="sm"
        value={query} onChange={setQuery} autoComplete="off" hasSpellCheck={false} />}
    </VStack>}>
    {!query.trim() && <DropdownMenuItem label="No project" endContent={!current && <Icon icon="check" size="sm" color="blue" />}
      onClick={() => onSelect()} />}
    {visible.map(project => <DropdownMenuItem key={project} label={<Text type="inherit" maxLines={1}>{project}</Text>}
      endContent={project === current && <Icon icon="check" size="sm" color="blue" />} onClick={() => onSelect(project)} />)}
    {!visible.length && query.trim() && <DropdownMenuItem label="No matching projects" isDisabled />}
    <DropdownMenuDivider />
    <DropdownMenuItem label="Manage projects" icon="wrench" onClick={onManage} />
  </DropdownMenu>;
}

interface ProjectsScreenProps {
  projectPins: ReadonlySet<string> | null;
  revision: number;
  onPinProject: (project: string, pinned: boolean) => Promise<void>;
  onSelectSession: (id: string) => void;
  onClose?: () => void;
  onNewProject: () => void;
  onNewInProject: (project: string) => void;
  onProjectChanged: (project: string, renamedTo?: string) => void;
}

type ScreenMode =
  | {kind: 'list'}
  | {kind: 'detail'; project: string};

function useProjectTask(setError: (message?: string) => void) {
  const [busy, setBusy] = useState(false);
  async function run(task: () => Promise<void>, prefix = '') {
    if (busy) return;
    setBusy(true);
    setError(undefined);
    try {
      await task();
    } catch (error) {
      setError(prefix + errorMessage(error));
    } finally {
      setBusy(false);
    }
  }
  return [busy, run] as const;
}

const projectList = remoteFeed(() => client().listProjects(), 'focus');

const overviews = new Map<string, RemoteFeed<ProjectOverview>>();

function CloseProjects({onClose}: Pick<ProjectsScreenProps, 'onClose'>) {
  return onClose && <Button label="Close projects" isIconOnly icon={<Icon icon="close" size="sm" />}
    variant="ghost" size="sm" onClick={onClose} />;
}

export function ProjectsScreen(props: ProjectsScreenProps) {
  const {projectPins, revision, onPinProject, onNewInProject, onProjectChanged} = props;
  const [mode, setMode] = useState<ScreenMode>({kind: 'list'});
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string>();
  useEffect(() => {
    if (mode.kind === 'list') return projectList.subscribe(setProjects, setError, setLoading);
  }, [mode.kind, revision]);
  const {query, setQuery, filtered, now} = useHistoryList(projects, projectPins, filterProjects);
  const [action, setAction] = useState<ProjectAction>();

  function openProjectDetail(project: string) {
    setMode({kind: 'detail', project});
  }

  const back = () => setMode({kind: 'list'});

  const dialog = action && (
    <ProjectActionDialog
      action={action}
      onChanged={(project, renamedTo) => {
        onProjectChanged(project, renamedTo);
        if (mode.kind === 'detail') {
          if (renamedTo) openProjectDetail(renamedTo);
          else back();
        }
      }}
      onClose={() => setAction(undefined)}
    />
  );

  if (mode.kind === 'detail') {
    return <ProjectDetail {...props} projectName={mode.project} now={now} back={back}
      setAction={setAction} dialog={dialog} />;
  }

  return (
    <VStack as="section" aria-label="Projects" className="standalone-projects" gap={3}>
      <ListHeader title="Projects" count={projects.length} onRefresh={projectList.refresh} loading={loading}>
        {client().host === 'desktop' && <Button label="New project" tooltip="New project" size="sm" variant="ghost" isIconOnly
          icon={<Icon icon={PlusIcon} size="sm" />} onClick={props.onNewProject} />}
        <CloseProjects onClose={props.onClose} />
      </ListHeader>

      <HistoryList
        title="Projects"
        placeholder="Filter projects by name or folder…"
        query={query}
        setQuery={setQuery}
        autoFocus={!!props.onClose}
        onEnter={() => { if (filtered[0]) openProjectDetail(filtered[0].name); }}
        loading={loading && projects.length === 0}
        error={error && `Can't list projects: ${error}`}
        onRetry={projectList.refresh}
      >
        {filtered.map(project => {
          const {name} = project;
          const isPinned = projectPins?.has(name);
          return (
            <ListItem
              key={name}
              className="project-summary-row"
              label={
                <HStack gap={2} align="center">
                  <Text weight="semibold">{name}</Text>
                  {isPinned && <Text type="supporting" color="secondary">Pinned</Text>}
                </HStack>
              }
              description={formatProjectSummaryMeta(project, now)}
              endContent={
                <HStack gap={1} align="center" wrap="wrap">
                  <Button label="Open" size="sm" variant="secondary" onClick={() => openProjectDetail(name)} />
                  <Button label="New chat" size="sm" variant="ghost" onClick={() => onNewInProject(name)} />
                  <PinButton id={name} pinned={isPinned} onPin={onPinProject} />
                  <Button label="Rename…" size="sm" variant="ghost" onClick={() => setAction({kind: 'rename', project: name})} />
                  <Button label="Delete…" size="sm" variant="ghost" onClick={() => setAction({kind: 'delete', project: name})} />
                </HStack>
              }
            />
          );
        })}
      </HistoryList>
      {dialog}
    </VStack>
  );
}

type NewProjectDraft = {host: HTMLElement | null; folder: ChosenProjectFolder | null; error?: string};

export function useNewProject() {
  const [draft, setDraft] = useState<NewProjectDraft>();
  const choosing = useRef(false);
  const open = useCallback(async (host: HTMLElement | null = null) => {
    if (choosing.current || client().host !== 'desktop') return;

    if (!document.hasFocus()) {
      window.focus();
      setDraft({host, folder: null});
      return;
    }
    choosing.current = true;
    try {
      const folder = await client().chooseProjectFolder();
      if (folder) setDraft({host, folder});
    } catch (error) {
      setDraft({host, folder: null, error: errorMessage(error)});
    } finally {
      choosing.current = false;
    }
  }, []);
  return {draft, open, close: () => setDraft(undefined)};
}

export function NewProjectDialog({initial, projects, onClose, onCreated}: {
  initial: NewProjectDraft;
  projects: readonly string[];
  onClose: () => void;
  onCreated: (name: string) => void;
}) {
  const [folder, setFolder] = useState(initial.folder);
  const [name, setName] = useState<string>();
  const [instructions, setInstructions] = useState('');
  const [error, setError] = useState(initial.error);
  const [choosing, choose] = useProjectTask(setError);
  const [creating, create] = useProjectTask(setError);
  const input = useRef<HTMLInputElement>(null);
  const projectName = name ?? projectFolderName(folder?.folder ?? '');
  const duplicate = projects.includes(projectName.trim());
  const busy = choosing || creating;
  const canSubmit = !duplicate && canCreateProject(projectName, folder?.folder ?? '', folder?.token ?? null, busy);

  useEffect(() => {
    if (!folder) return;
    const frame = requestAnimationFrame(() => {
      input.current?.focus();
      input.current?.select();
    });
    return () => cancelAnimationFrame(frame);
  }, [folder]);

  function changeFolder() {
    return choose(async () => {
      const next = await client().chooseProjectFolder();
      if (next) setFolder(next);
    });
  }

  function submit() {
    if (!canSubmit || !folder) return;
    return create(async () => {
      let created: string;
      try {
        created = await client().createProject({name: projectName, token: folder.token, instructions});
      } catch (failure) {

        setName(projectName);
        setFolder(null);
        throw failure;
      }
      onCreated(created);
    });
  }

  return (
    <Dialog aria-label="New project" isOpen purpose={busy ? 'required' : 'form'}
      width="min(92dvw, 32rem)" maxHeight="90dvh" onOpenChange={open => { if (!open && !busy) onClose(); }}>
      <VStack gap={3} className="page-dialog-body">
        <Heading level={2}>New project</Heading>
        <HStack gap={2} vAlign="center">
          <Icon icon={FolderIcon} size="sm" color="secondary" />
          <StackItem size="fill">
            <Text wordBreak="break-word" color="secondary">{folder?.folder ?? 'Choose a working folder for this project.'}</Text>
          </StackItem>
          <Button label={folder ? 'Change folder' : 'Choose folder'} size="sm" variant="secondary"
            isLoading={choosing} isDisabled={creating} onClick={changeFolder} />
        </HStack>
        <TextInput ref={input} label="Project name" value={projectName} width="100%" isReadOnly={busy}
          onChange={setName} onEnter={submit} />
        {duplicate && <ListNotice error>A project with this name already exists. Choose another name.</ListNotice>}
        <TextArea label="Shared instructions (optional)" placeholder="What should every chat in this project know?"
          rows={2} width="100%" value={instructions} isReadOnly={busy} onChange={setInstructions} />
        {error && <ListNotice error>{error}</ListNotice>}
        <HStack gap={2} hAlign="end" vAlign="center" wrap="wrap">
          <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={onClose} />
          <Button label="Create project" size="sm" variant="primary" isLoading={creating}
            isDisabled={!canSubmit} onClick={submit} />
        </HStack>
      </VStack>
    </Dialog>
  );
}

function ProjectDetail({
  projectName, revision, now, onClose, projectPins, onPinProject, onNewInProject, onSelectSession, onProjectChanged, back, setAction, dialog,
}: ProjectsScreenProps & {
  projectName: string; now: number; back: () => void; setAction: (action: ProjectAction) => void; dialog: React.ReactNode;
}) {
  const [editor, setEditor] = useState<ProjectEditor>();
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string>();
  const refresh = () => overviews.get(projectName)?.refresh();
  const {overview, draft} = editor ?? {};
  const dirty = editor && isProjectSettingsDirty(editor.overview, editor.draft);
  const [newPinPath, setNewPinPath] = useState('');
  const [newPinNote, setNewPinNote] = useState('');
  const [settingsError, setSettingsError] = useState<string>();
  const [savingSettings, saveSettings] = useProjectTask(setSettingsError);
  const [changingFolder, changeFolder] = useProjectTask(setSettingsError);
  const [togglingSessionId, setTogglingSessionId] = useState<string | null>(null);

  useEffect(() => {
    const feed = overviews.get(projectName) ?? remoteFeed(() => client().projectOverview(projectName), 'focus');
    overviews.set(projectName, feed);
    const leave = feed.subscribe(next => setEditor(current => projectEditor(next, current)), setError, setLoading);
    return () => {
      leave();
      if (!feed.observed) overviews.delete(projectName);
    };
  }, [projectName, revision]);

  function setDraft(draft: ProjectSettingsEdit) {
    setEditor(current => {
      if (!current) return current;
      const {overview} = current;
      return {overview, draft: draft.revision !== overview.revision && !isProjectSettingsDirty(overview, draft)
        ? {...draft, revision: overview.revision} : draft};
    });
  }

  function handleChangeFolder() {
    return changeFolder(async () => {
      const folder = await client().setProjectFolder(projectName);
      if (folder !== null) onProjectChanged(projectName, projectName);
    }, `Can't change the folder of ${projectName}: `);
  }

  function handleSaveSettings() {
    if (!draft || !dirty || conflict) return;
    return saveSettings(async () => {
      const feed = overviews.get(projectName);
      const started = feed?.version;
      const updated = await client().saveProjectSettings(projectName, draft);
      setEditor(current => current?.draft === draft && current.overview.revision === draft.revision
        ? projectEditor(updated) : current);
      if (feed && started !== undefined && feed === overviews.get(projectName)) void feed.commit(started, updated);
      else void refresh();
    });
  }

  function handleRevertSettings() {
    if (!overview || savingSettings) return;
    setEditor(projectEditor(overview));
    setSettingsError(undefined);
  }

  function handleAddPin() {
    if (!draft) return;
    const result = addPinnedFile(draft.pinned, newPinPath, newPinNote);
    if (!result.added) return;
    setDraft({...draft, pinned: result.pinned});
    setNewPinPath('');
    setNewPinNote('');
  }

  async function handleToggleExcluded(sessionId: string, included: boolean) {
    if (togglingSessionId) return;
    setTogglingSessionId(sessionId);
    setSettingsError(undefined);
    try {
      await client().setProjectSessionIncluded(sessionId, included);
      await refresh();
    } catch (error) {
      setSettingsError(`Can't change the session's context toggle: ${errorMessage(error)}`);
    } finally {
      setTogglingSessionId(null);
    }
  }

  const sessionsCount = overview?.sessions.length ?? null;
  const conflict = dirty && draft?.revision !== overview?.revision;
  const statusText = settingsError ?? (conflict
    ? 'Settings changed elsewhere. Revert to load the latest version.'
    : savingSettings
      ? 'Saving…'
      : dirty
        ? 'Unsaved changes'
        : 'All changes saved');

  return (
    <VStack as="section" aria-label={`Project ${projectName}`} className="standalone-projects" gap={3}>
      <HStack gap={2} align="center" justify="between" wrap="wrap">
        <VStack gap={1}>
          <HStack gap={2} align="center" wrap="wrap">
            <Button label="← All projects" size="sm" variant="ghost" onClick={back} />
            <Heading level={2}>{projectName}</Heading>
          </HStack>
          {overview && (
            <HStack gap={2} align="center" wrap="wrap">
              <Text type="supporting" color="secondary" wordBreak="break-all">
                {overview.cwd ?? 'No folder'} · {sessionCountLabel(overview.sessions.length)}
              </Text>
              {client().host === 'desktop' && <Button
                label={overview.cwd ? 'Change folder…' : 'Set folder…'}
                size="sm"
                variant="ghost"
                isLoading={changingFolder}
                onClick={handleChangeFolder}
              />}
            </HStack>
          )}
        </VStack>
        <HStack gap={2} align="center" wrap="wrap">
          <Button label="New chat" size="sm" variant="primary" onClick={() => onNewInProject(projectName)} />
          <PinButton id={projectName} pinned={projectPins?.has(projectName)} onPin={onPinProject} variant="secondary" />
          <Button label="Rename…" size="sm" variant="secondary" onClick={() => setAction({kind: 'rename', project: projectName})} />
          <Button label="Refresh" size="sm" variant="ghost" isLoading={loading} onClick={refresh} />
          <CloseProjects onClose={onClose} />
        </HStack>
      </HStack>

      {error && (
        <VStack gap={2} hAlign="start">
          <ListNotice error>{`Can't load project ${projectName}: ${error}`}</ListNotice>
          <Button label="Retry" size="sm" variant="secondary" onClick={refresh} />
        </VStack>
      )}

      {!overview && !error && (
        <Text role="status" type="supporting" color="secondary">Loading project…</Text>
      )}

      {overview && draft && (
        <>
          <Card>
            <VStack gap={3}>
              <VStack gap={1}>
                <Heading level={3}>Shared instructions</Heading>
                <Text type="supporting" color="secondary">
                  Given to every chat in this project, like a CLAUDE.md for the whole project.
                </Text>
                <TextArea
                  label="Shared instructions"
                  isLabelHidden
                  placeholder="Conventions, constraints, where things live…"
                  rows={5}
                  width="100%"
                  value={draft.instructions}
                  isReadOnly={savingSettings}
                  onChange={instructions => setDraft({...draft, instructions})}
                />
              </VStack>

              <VStack gap={2}>
                <Heading level={3}>Pinned files</Heading>
                {draft.pinned.length === 0 ? (
                  <Text type="supporting" color="secondary">
                    No pinned files. Type the path of a file every chat should know about.
                  </Text>
                ) : (
                  <List edge="flush" density="compact" hasDividers>
                    {draft.pinned.map((pin, index) => (
                      <ListItem
                        key={pin.path}
                        label={pin.note ? `${pin.path} · ${pin.note}` : pin.path}
                        endContent={
                          <Button
                            label="Remove"
                            size="sm"
                            variant="ghost"
                            isDisabled={savingSettings}
                            onClick={() => setDraft({...draft, pinned: removePinnedFile(draft.pinned, index)})}
                          />
                        }
                      />
                    ))}
                  </List>
                )}
                <HStack gap={2} align="end" wrap="wrap">
                  <StackItem size="fill">
                    <TextInput
                      label="File path"
                      placeholder="src/main.ts"
                      value={newPinPath}
                      isReadOnly={savingSettings}
                      width="100%"
                      onChange={setNewPinPath}
                      onEnter={handleAddPin}
                    />
                  </StackItem>
                  <StackItem size="fill">
                    <TextInput
                      label="Why it matters (optional)"
                      placeholder="Why it matters (optional)"
                      value={newPinNote}
                      isReadOnly={savingSettings}
                      width="100%"
                      onChange={setNewPinNote}
                      onEnter={handleAddPin}
                    />
                  </StackItem>
                  <Button
                    label="Add pin"
                    size="sm"
                    variant="secondary"
                    isDisabled={savingSettings || !newPinPath.trim()}
                    onClick={handleAddPin}
                  />
                </HStack>
              </VStack>

              <VStack gap={1}>
                <Heading level={3}>Digest model</Heading>
                <Text type="supporting" color="secondary">
                  Model or role that writes session digests. Empty uses omp’s smol role.
                </Text>
                <TextInput
                  label="Digest model"
                  isLabelHidden
                  placeholder="@smol"
                  value={draft.digestModel ?? ''}
                  isReadOnly={savingSettings}
                  width="100%"
                  onChange={value => setDraft({...draft, digestModel: value || null})}
                />
              </VStack>

              <HStack gap={2} align="center" justify="between" wrap="wrap">
                <ListNotice error={!!settingsError || !!conflict}>{statusText}</ListNotice>
                <HStack gap={2}>
                  <Button
                    label="Revert"
                    size="sm"
                    variant="ghost"
                    isDisabled={!dirty || savingSettings}
                    onClick={handleRevertSettings}
                  />
                  <Button
                    label={savingSettings ? 'Saving…' : 'Save'}
                    size="sm"
                    variant="primary"
                    isLoading={savingSettings}
                    isDisabled={!dirty || savingSettings || conflict}
                    onClick={handleSaveSettings}
                  />
                </HStack>
              </HStack>
            </VStack>
          </Card>

          <Card>
            <VStack gap={2}>
              <HStack gap={2} align="center">
                <Heading level={3}>Sessions</Heading>
                <Badge label={overview.sessions.length} />
              </HStack>
              <Text type="supporting" color="secondary">
                Each session’s digest is shared with new chats in this project. Turn a session off to keep it out.
              </Text>
              {overview.sessions.length === 0 ? (
                <Text color="secondary">No sessions in this project yet.</Text>
              ) : (
                <List edge="flush" density="compact" hasDividers>
                  {overview.sessions.map(session => {
                    const title = session.title?.trim() || 'Untitled session';
                    const status = digestStatusText(session);
                    return (
                      <ListItem
                        key={session.id}
                        label={
                          <VStack gap={0.5}>
                            <Text weight="semibold">{title}</Text>
                            <Text type="supporting" color="secondary"
                              style={status.tone === 'warn' ? {color: 'var(--color-text-warning)'} : undefined}>
                              {formatProjectSessionMeta(session, now, status)}
                            </Text>
                            {session.digestSummary && (
                              <Text type="supporting" color="secondary">{session.digestSummary}</Text>
                            )}
                            {session.digestDecisions.map((decision, idx) => (
                              <Text key={idx} type="supporting" color="secondary">• {decision}</Text>
                            ))}
                          </VStack>
                        }
                        endContent={
                          <HStack gap={2} align="center" wrap="wrap">
                            <CheckboxInput
                              label="In context"
                              size="sm"
                              value={!session.excluded}
                              isDisabled={togglingSessionId === session.id}
                              onChange={included => void handleToggleExcluded(session.id, included)}
                            />
                            <Button label="Open" size="sm" variant="ghost" onClick={() => onSelectSession(session.id)} />
                          </HStack>
                        }
                      />
                    );
                  })}
                </List>
              )}
            </VStack>
          </Card>

          <Card>
            <VStack gap={2}>
              <Heading level={3}>Delete project</Heading>
              <Text type="supporting" color="secondary">{deleteProjectDescription(sessionsCount)}</Text>
              <HStack gap={2} hAlign="end" wrap="wrap">
                <Button label="Delete project" size="sm" variant="secondary"
                  onClick={() => setAction({kind: 'delete', project: projectName})} />
              </HStack>
            </VStack>
          </Card>
        </>
      )}

      {dialog}
    </VStack>
  );
}
