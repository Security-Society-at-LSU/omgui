import {client} from './client';
import {useCallback, useEffect, useRef, useState} from 'react';
import {DropdownMenu, DropdownMenuDivider, DropdownMenuItem} from '@astryxdesign/core/DropdownMenu';
import {Badge} from '@astryxdesign/core/Badge';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '../../../ui/TileDialog';
import {Icon} from '@astryxdesign/core/Icon';
import {FolderIcon, PlusIcon} from 'lucide-react';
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
  filterProjects,
  formatProjectSessionMeta,
  formatProjectSummaryMeta,
  isProjectSettingsDirty,
  projectEditor,
  projectFolderName,
  removePinnedFile,
  sessionCountLabel,
  type ProjectEditor,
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
  const term = query.trim().toLocaleLowerCase();
  const visible = search && term ? projects.filter(project => project.toLocaleLowerCase().includes(term)) : projects;
  const check = <Icon icon="check" size="sm" color="blue" />;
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
        <Text type="supporting" weight="semibold">Projects</Text>
        <Button label="New project" size="sm" variant="ghost" isIconOnly icon={<Icon icon={PlusIcon} size="sm" />}
          onClick={() => { toggle(false); onCreate(); }} />
      </HStack>
      {search && <TextInput label="Search projects" isLabelHidden placeholder="Search projects" size="sm"
        value={query} onChange={setQuery} autoComplete="off" hasSpellCheck={false} />}
    </VStack>}>
    {!term && <DropdownMenuItem label="No project" endContent={!current && check} onClick={() => onSelect()} />}
    {visible.map(project => <DropdownMenuItem key={project} label={<Text type="inherit" maxLines={1}>{project}</Text>}
      endContent={project === current && check} onClick={() => onSelect(project)} />)}
    {!visible.length && term && <DropdownMenuItem label="No matching projects" isDisabled />}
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

function useProjectTask(setError: (message?: string) => void) {
  const [pending, setPending] = useState<string>();
  async function run(id: string, task: () => Promise<void>, prefix = '') {
    if (pending !== undefined) return;
    setPending(id);
    setError(undefined);
    try {
      await task();
    } catch (error) {
      setError(prefix + errorMessage(error));
    } finally {
      setPending(undefined);
    }
  }
  return {busy: pending !== undefined, pending, run};
}

const projectList = remoteFeed(() => client().listProjects(), 'focus');

const overviews = new Map<string, RemoteFeed<ProjectOverview>>();

function CloseProjects({onClose}: Pick<ProjectsScreenProps, 'onClose'>) {
  return onClose && <Button label="Close projects" isIconOnly icon={<Icon icon="close" size="sm" />}
    variant="ghost" size="sm" onClick={onClose} />;
}

export function ProjectsScreen(props: ProjectsScreenProps) {
  const {projectPins, revision, onPinProject, onNewInProject, onProjectChanged} = props;
  const [selected, select] = useState<string>();
  const inList = selected === undefined;
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string>();
  useEffect(() => {
    if (inList) return projectList.subscribe(setProjects, setError, setLoading);
  }, [inList, revision]);
  const {query, setQuery, filtered, now} = useHistoryList(projects, projectPins, filterProjects);
  const [action, setAction] = useState<ProjectAction>();

  function actions(project: string) {
    return <>
      <Button label="New chat" size="sm" variant={inList ? 'ghost' : 'primary'} onClick={() => onNewInProject(project)} />
      <PinButton id={project} pinned={projectPins?.has(project)} onPin={onPinProject} variant={inList ? 'ghost' : 'secondary'} />
      <Button label="Rename…" size="sm" variant={inList ? 'ghost' : 'secondary'} onClick={() => setAction({kind: 'rename', project})} />
    </>;
  }

  const dialog = action && <ProjectActionDialog action={action} onClose={() => setAction(undefined)}
    onChanged={(project, renamedTo) => {
      onProjectChanged(project, renamedTo);
      if (!inList) select(renamedTo || undefined);
    }} />;

  if (!inList) return <ProjectDetail {...props} projectName={selected} now={now} back={() => select(undefined)}
    actions={actions(selected)} onDelete={() => setAction({kind: 'delete', project: selected})} dialog={dialog} />;

  return <VStack as="section" aria-label="Projects" className="standalone-projects" gap={3}>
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
      onEnter={() => { if (filtered[0]) select(filtered[0].name); }}
      loading={loading && projects.length === 0}
      error={error && `Can't list projects: ${error}`}
      onRetry={projectList.refresh}>
      {filtered.map(project => {
        const {name} = project;
        return <ListItem key={name} className="project-summary-row" description={formatProjectSummaryMeta(project, now)}
          label={<HStack gap={2} align="center">
            <Text weight="semibold">{name}</Text>
            {projectPins?.has(name) && <Text type="supporting">Pinned</Text>}
          </HStack>}
          endContent={<HStack gap={1} align="center" wrap="wrap">
            <Button label="Open" size="sm" onClick={() => select(name)} />
            {actions(name)}
            <Button label="Delete…" size="sm" variant="ghost" onClick={() => setAction({kind: 'delete', project: name})} />
          </HStack>} />;
      })}
    </HistoryList>
    {dialog}
  </VStack>;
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
  const {pending, busy, run} = useProjectTask(setError);
  const input = useRef<HTMLInputElement>(null);
  const projectName = name ?? projectFolderName(folder?.folder ?? '');
  const duplicate = projects.includes(projectName.trim());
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
    return run('choose', async () => {
      const next = await client().chooseProjectFolder();
      if (next) setFolder(next);
    });
  }

  function submit() {
    if (!canSubmit || !folder) return;
    return run('create', async () => {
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
          <Button label={folder ? 'Change folder' : 'Choose folder'} size="sm"
            isLoading={pending === 'choose'} isDisabled={pending === 'create'} onClick={changeFolder} />
        </HStack>
        <TextInput ref={input} label="Project name" value={projectName} width="100%" isReadOnly={busy}
          onChange={setName} onEnter={submit} />
        {duplicate && <ListNotice error>A project with this name already exists. Choose another name.</ListNotice>}
        <TextArea label="Shared instructions (optional)" placeholder="What should every chat in this project know?"
          rows={2} width="100%" value={instructions} isReadOnly={busy} onChange={setInstructions} />
        {error && <ListNotice error>{error}</ListNotice>}
        <HStack gap={2} hAlign="end" vAlign="center" wrap="wrap">
          <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={onClose} />
          <Button label="Create project" size="sm" variant="primary" isLoading={pending === 'create'}
            isDisabled={!canSubmit} onClick={submit} />
        </HStack>
      </VStack>
    </Dialog>
  );
}

function ProjectDetail({
  projectName, revision, now, onClose, onSelectSession, onProjectChanged, back, actions, onDelete, dialog,
}: ProjectsScreenProps & {
  projectName: string; now: number; back: () => void; actions: React.ReactNode; onDelete: () => void; dialog: React.ReactNode;
}) {
  const [editor, setEditor] = useState<ProjectEditor>();
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string>();
  const refresh = () => overviews.get(projectName)?.refresh();
  const {overview, draft} = editor ?? {};
  const dirty = editor && isProjectSettingsDirty(editor.overview, editor.draft);
  const [newPin, setNewPin] = useState({path: '', note: ''});
  const [settingsError, setSettingsError] = useState<string>();
  const {busy: savingSettings, run: saveSettings} = useProjectTask(setSettingsError);
  const {busy: changingFolder, run: changeFolder} = useProjectTask(setSettingsError);
  const {pending: togglingSessionId, run: toggleSession} = useProjectTask(setSettingsError);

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
    return changeFolder('folder', async () => {
      const folder = await client().setProjectFolder(projectName);
      if (folder !== null) onProjectChanged(projectName, projectName);
    }, `Can't change the folder of ${projectName}: `);
  }

  function handleSaveSettings() {
    if (!draft || !dirty || conflict) return;
    return saveSettings('save', async () => {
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
    const result = addPinnedFile(draft.pinned, newPin.path, newPin.note);
    if (!result.added) return;
    setDraft({...draft, pinned: result.pinned});
    setNewPin({path: '', note: ''});
  }

  function handleToggleExcluded(sessionId: string, included: boolean) {
    return toggleSession(sessionId, async () => {
      await client().setProjectSessionIncluded(sessionId, included);
      await refresh();
    }, "Can't change the session's context toggle: ");
  }

  function pinInput(field: keyof typeof newPin, label: string, placeholder = label) {
    return <StackItem size="fill">
      <TextInput label={label} placeholder={placeholder} value={newPin[field]} isReadOnly={savingSettings}
        width="100%" onChange={value => setNewPin(current => ({...current, [field]: value}))} onEnter={handleAddPin} />
    </StackItem>;
  }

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
              <Text type="supporting" wordBreak="break-all">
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
          {actions}
          <Button label="Refresh" size="sm" variant="ghost" isLoading={loading} onClick={refresh} />
          <CloseProjects onClose={onClose} />
        </HStack>
      </HStack>

      {error && <VStack gap={2} hAlign="start">
        <ListNotice error>{`Can't load project ${projectName}: ${error}`}</ListNotice>
        <Button label="Retry" size="sm" onClick={refresh} />
      </VStack>}
      {!overview && !error && <Text role="status" type="supporting">Loading project…</Text>}

      {overview && draft && <>
        <Card>
          <VStack gap={3}>
            <VStack gap={1}>
              <Heading level={3}>Shared instructions</Heading>
              <Text type="supporting">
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
              {draft.pinned.length === 0 ? <Text type="supporting">
                No pinned files. Type the path of a file every chat should know about.
              </Text> : <List edge="flush" density="compact" hasDividers>
                {draft.pinned.map((pin, index) => <ListItem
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
                />)}
              </List>}
              <HStack gap={2} align="end" wrap="wrap">
                {pinInput('path', 'File path', 'src/main.ts')}
                {pinInput('note', 'Why it matters (optional)')}
                <Button
                  label="Add pin"
                  size="sm"
                  isDisabled={savingSettings || !newPin.path.trim()}
                  onClick={handleAddPin}
                />
              </HStack>
            </VStack>

            <VStack gap={1}>
              <Heading level={3}>Digest model</Heading>
              <Text type="supporting">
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
            <Text type="supporting">
              Each session’s digest is shared with new chats in this project. Turn a session off to keep it out.
            </Text>
            {overview.sessions.length === 0 ? <Text color="secondary">No sessions in this project yet.</Text>
              : <List edge="flush" density="compact" hasDividers>
                {overview.sessions.map(session => {
                  const status = digestStatusText(session);
                  return <ListItem key={session.id}
                    label={<VStack gap={0.5}>
                      <Text weight="semibold">{session.title?.trim() || 'Untitled session'}</Text>
                      <Text type="supporting"
                        style={status.tone === 'warn' ? {color: 'var(--color-text-warning)'} : undefined}>
                        {formatProjectSessionMeta(session, now, status)}
                      </Text>
                      {session.digestSummary && <Text type="supporting">{session.digestSummary}</Text>}
                      {session.digestDecisions.map((decision, idx) =>
                        <Text key={idx} type="supporting">• {decision}</Text>)}
                    </VStack>}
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
                    } />;
                })}
              </List>}
          </VStack>
        </Card>

        <Card>
          <VStack gap={2}>
            <Heading level={3}>Delete project</Heading>
            <Text type="supporting">{deleteProjectDescription(overview.sessions.length)}</Text>
            <HStack gap={2} hAlign="end" wrap="wrap">
              <Button label="Delete project" size="sm" onClick={onDelete} />
            </HStack>
          </VStack>
        </Card>
      </>}
      {dialog}
    </VStack>
  );
}
