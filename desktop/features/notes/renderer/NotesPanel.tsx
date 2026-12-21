import {client} from './client';
import {createContext, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject} from 'react';
import {createPortal} from 'react-dom';
import {
  Button, CheckboxInput, Dialog, DialogHeader, HStack, Selector, Text, TextArea, VStack,
} from '@astryxdesign/core';
import {PROJECT_NOTE_STALE, type NotesCloseAnswer, type ProjectNote} from '../shared/api';

const followActive = '\0';
const replacementWarning = 'Reload saved notes replaces your unsaved text and sharing setting with the saved version.';

type Editor = {
  project: string;
  base: ProjectNote;
  text: string;
  shared: boolean;
  pending?: 'save' | 'reload';
  error?: string;
};

function opened(project: string, base: ProjectNote): Editor {
  return {project, base, text: base.text, shared: base.shared};
}

function hasChanges(editor: Editor | null) {
  return editor !== null && (editor.text !== editor.base.text || editor.shared !== editor.base.shared);
}

function message(error: unknown) {
  const text = error instanceof Error ? error.message : String(error);
  return text.replace(/^Error invoking remote method '[^']+': (?:Error: )?/, '');
}

function NotesError({children}: {children: string}) {
  return <VStack role="alert" style={{color: 'var(--color-error)'}}>
    <Text type="supporting" color="inherit">{children}</Text>
  </VStack>;
}

type CloseRequest = RefObject<((id: number) => void) | null>;

function useImmediateState<T>(initial: T) {
  const [value, setValue] = useState(initial);
  const ref = useRef(initial);
  const write = useCallback((next: T) => {
    ref.current = next;
    setValue(next);
  }, []);
  return [value, ref, write] as const;
}

function useProjectNotes(project: string | null, closeRequest?: CloseRequest) {
  const [visited, setVisited] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const [projects, setProjects] = useState<string[]>([]);
  const [listError, setListError] = useState<string>();
  const [listAttempt, setListAttempt] = useState(0);
  const [choosing, picking, setChoosing] = useImmediateState(false);
  const [changing, changingProject, setChanging] = useImmediateState<string | null>(null);
  const [chooseError, setChooseError] = useState<string>();
  const [editor, currentEditor, writeEditor] = useImmediateState<Editor | null>(null);
  const promptDescription = useId();
  const operation = useRef<Promise<boolean> | null>(null);
  const [request, closeId, setRequest] = useImmediateState<number | null>(null);
  const [answering, resolving, setAnswering] = useImmediateState(false);
  const [prompt, setPrompt] = useState(false);
  const [closeError, setCloseError] = useState<string>();
  const [loadError, setLoadError] = useState<{project: string; text: string}>();
  const [loadAttempt, setLoadAttempt] = useState(0);

  const dirty = hasChanges(editor);
  const requested = visited ? selected ?? project : null;
  const target = editor && (dirty || editor.pending) ? editor.project : requested;
  const note = editor?.project === target ? editor : null;
  const closing = request !== null;
  const readOnly = !!note?.pending || choosing || closing || (changing !== null && changing === target);
  const locked = dirty || !!note?.pending || closing || changing !== null;
  const unavailable = loadError?.project === target ? loadError.text : undefined;

  const blocked = useCallback((duringClose = false) =>
    picking.current || operation.current || (!duringClose && closeId.current !== null), [picking, closeId]);

  async function guardProjectChange(name: string, renamedTo: string | undefined, change: () => Promise<void>) {
    if (changingProject.current || picking.current) throw new Error('Wait for the current project action to finish.');
    const current = currentEditor.current;
    if (current?.project === name) {
      if (current.pending) throw new Error('Wait for Notes to finish saving or reloading, then try again.');
      if (hasChanges(current)) throw new Error(`Save or reload your unsaved notes for “${name}” in Session → Notes first.`);
    }
    setChanging(name);
    try {
      await change();
      setSelected(value => value === name ? renamedTo ?? null : value);
      setProjects(values => values.filter(value => value !== name));
      setListAttempt(n => n + 1);
    } finally {
      setChanging(null);
    }
  }

  const selectProject = useCallback((value: string) => {
    if (changingProject.current || blocked() || hasChanges(currentEditor.current)) return;
    setChooseError(undefined);
    setSelected(value === followActive ? null : value);
  }, [blocked, changingProject, currentEditor]);

  const visit = useCallback((requestedProject?: string | null) => {
    setVisited(true);
    if (requestedProject) selectProject(requestedProject);
  }, [selectProject]);

  useEffect(() => {
    if (!visited) return;
    let cancelled = false;
    setListError(undefined);
    void client().listNoteProjects().then(found => {
      if (!cancelled) setProjects(current => [...new Set([...found, ...current])]);
    }, error => {
      if (!cancelled) setListError(`Could not list projects. ${message(error)}`);
    });
    return () => { cancelled = true; };
  }, [visited, listAttempt]);

  useEffect(() => {
    let cancelled = false;
    writeEditor(null);
    setLoadError(undefined);
    if (target === null) return;
    void client().loadProjectNote(target).then(base => {
      if (!cancelled) writeEditor(opened(target, base));
    }, error => {
      if (!cancelled) setLoadError({project: target, text: `Could not load notes. ${message(error)}`});
    });
    return () => { cancelled = true; };
  }, [target, loadAttempt, writeEditor]);

  const options = useMemo(() => {
    const known = new Set(projects);
    if (project) known.add(project);
    if (selected) known.add(selected);
    return [
      {label: 'Follow active project', value: followActive, description: project ?? undefined},
      ...Array.from(known, value => ({value, label: value})),
    ];
  }, [project, projects, selected]);

  async function choose() {
    if (changingProject.current || blocked() || hasChanges(currentEditor.current)) return;
    setChoosing(true);
    setChooseError(undefined);
    try {
      const folder = await client().chooseNoteProject();
      if (folder !== null) {
        setProjects(current => current.includes(folder) ? current : [...current, folder]);
        setSelected(folder);
      }
    } catch (error) {
      setChooseError(`Could not open the project folder. ${message(error)}`);
    } finally {
      setChoosing(false);
    }
  }

  function edit(values: Partial<Pick<Editor, 'text' | 'shared'>>) {
    const current = currentEditor.current;
    if (current && current.project === target && changingProject.current !== target && !blocked()) {
      writeEditor({...current, ...values});
    }
  }

  function finish(action: 'save' | 'reload', duringClose = false): Promise<boolean> | undefined {
    const current = currentEditor.current;
    if (!current || current.project !== target || changingProject.current === target || blocked(duringClose) ||
        (!hasChanges(current) && (action === 'save' || !current.error))) return;
    const working = {...current, pending: action, error: undefined};
    writeEditor(working);
    const run = (async () => {
      try {
        const base = action === 'save'
          ? await client().saveProjectNote(current.project, current.base.revision, current.text, current.shared)
          : await client().loadProjectNote(current.project);
        if (currentEditor.current === working) writeEditor(opened(current.project, base));
        return true;
      } catch (error) {
        const details = message(error);
        const text = action === 'save' && details.endsWith(PROJECT_NOTE_STALE) ? PROJECT_NOTE_STALE
          : `Could not ${action} notes. ${details}`;
        if (currentEditor.current === working) writeEditor({...current, error: text});
        return false;
      } finally {
        operation.current = null;
      }
    })();
    operation.current = run;
    return run;
  }

  const answerClose = useCallback(async (answer: NotesCloseAnswer) => {
    const id = closeId.current;
    if (id === null || resolving.current) return;
    setAnswering(true);
    try {
      await client().answerNotesClose(id, answer);
      if (answer === 'allow') return;
      if (answer === 'cancel') {
        setRequest(null);
        setPrompt(false);
        setCloseError(undefined);
      }
    } catch (error) {
      setCloseError(`Could not complete the window close request. ${message(error)}`);
    }
    setAnswering(false);
  }, [closeId, resolving, setAnswering, setRequest]);

  useLayoutEffect(() => {
    if (!visited || !closeRequest) return;
    closeRequest.current = async id => {
      setRequest(id);
      await operation.current;
      if (!hasChanges(currentEditor.current)) {
        void answerClose('allow');
        return;
      }
      setPrompt(true);
      await answerClose('prompt');
    };
    return () => { closeRequest.current = null; };
  }, [visited, closeRequest, answerClose, setRequest, currentEditor]);

  const status = note?.pending === 'save' ? 'Saving notes…'
    : note?.pending === 'reload' ? 'Reloading notes…'
    : dirty ? 'Unsaved changes. Save or reload saved notes before switching projects.'
    : note ? 'All changes saved' : 'Loading notes…';
  const closeBusy = !!operation.current || answering;
  const promptError = closeError ?? editor?.error;
  const closeDialog = prompt && editor && createPortal(
    <Dialog aria-label="Unsaved project notes" aria-describedby={promptDescription} isOpen purpose="info" width="min(90vw, 30rem)"
      onOpenChange={open => { if (!open && !closeBusy) void answerClose('cancel'); }}>
      <VStack gap={3}>
        <DialogHeader title="Unsaved project notes" />
        <Text id={promptDescription} as="p" style={{overflowWrap: 'anywhere'}}>Save your changes to the notes for {editor.project} before closing?</Text>
        {editor.shared && !editor.base.shared &&
          <Text as="p">Saving will also share these notes with new chats in this project.</Text>}
        {promptError && <>
          <NotesError>{promptError}</NotesError>
          <Text as="p" type="supporting">Choose Keep editing to return to your draft in Notes.</Text>
        </>}
        <HStack gap={2} hAlign="end" wrap="wrap">
          <Button label="Keep editing" variant="ghost" isDisabled={closeBusy} onClick={() => void answerClose('cancel')} />
          <Button label="Discard" variant="destructive" isDisabled={closeBusy} onClick={() => void answerClose('allow')} />
          <Button label="Save" variant="primary" isDisabled={closeBusy} isLoading={editor.pending === 'save'}
            onClick={async () => {
              if (resolving.current) return;
              if (await finish('save', true)) await answerClose('allow');
            }} />
        </HStack>
      </VStack>
    </Dialog>, document.body);

  return {
    visit, selected, selectProject, options, locked, choosing, choose, chooseError,
    listError, setListAttempt, target, unavailable, setLoadAttempt, note, dirty,
    edit, finish, status, closeDialog, guardProjectChange, readOnly,
  };
}

const NotesContext = createContext<ReturnType<typeof useProjectNotes> | null>(null);

export function useProjectNotesGuard() {
  const workspace = useContext(NotesContext);
  if (!workspace) throw new Error('Project actions require a NotesProvider');
  return workspace.guardProjectChange;
}

export function NotesProvider({project, closeRequest, children}: {
  project: string | null; closeRequest?: CloseRequest; children: ReactNode;
}) {
  const workspace = useProjectNotes(project, closeRequest);
  return <NotesContext.Provider value={workspace}>
    {children}
    {workspace.closeDialog}
  </NotesContext.Provider>;
}

export function NotesPanel({project, onClose, closeRequest}: {
  project?: string | null; onClose?: () => void; closeRequest?: CloseRequest;
}) {
  const workspace = useContext(NotesContext);
  const visit = workspace?.visit;
  const openedFor = useRef<string | null | undefined>(undefined);
  useLayoutEffect(() => {
    if (!visit || openedFor.current === (project ?? null)) return;
    openedFor.current = project ?? null;
    visit(project);
  }, [visit, project]);
  if (!workspace) return <NotesProvider project={project ?? null} closeRequest={closeRequest}>
    <NotesPanel onClose={onClose} />
  </NotesProvider>;

  const {
    selected, selectProject, options, locked, choosing, choose, chooseError,
    listError, setListAttempt, target, unavailable, setLoadAttempt, note, dirty, readOnly, edit, finish, status,
  } = workspace;
  return (
    <VStack as="section" aria-label="Project notes" width="100%" minHeight={0} isScrollable padding={3} gap={3}
      style={{minWidth: 0, overflowWrap: 'anywhere'}}>
      {project && project !== target && options.some(option => option.value === project) && <VStack gap={1} hAlign="start">
        <Text type="supporting">All Notes views share one project. {locked && 'Finish editing the current note before switching.'}</Text>
        <Button label={`Open notes for ${project}`} size="sm" isDisabled={locked || choosing} onClick={() => workspace.visit(project)} />
      </VStack>}
      <Selector label="Project" value={selected ?? followActive} options={options} width="100%" size="sm"
        isDisabled={locked || choosing || options.length === 1} hasSearch={options.length > 8} onChange={selectProject} />
      <HStack gap={2} wrap="wrap">
        {client().host === 'desktop' && <Button label="Choose project folder…" size="sm" isDisabled={locked} isLoading={choosing} onClick={() => void choose()} />}
        {listError && <Button label="Retry listing projects" size="sm" variant="ghost" onClick={() => setListAttempt(n => n + 1)} />}
      </HStack>
      {listError && <NotesError>{listError}</NotesError>}
      {chooseError && <NotesError>{chooseError}</NotesError>}
      {target === null ? <Text as="p" color="secondary">Select a project or choose a folder to write notes without starting a session.</Text> : <>
        <Text as="p" type="supporting" maxLines={2} wordBreak="break-all">Notes for {target}</Text>
        {unavailable ? <VStack gap={2} align="start">
          <NotesError>{unavailable}</NotesError>
          <Button label="Retry loading notes" size="sm" onClick={() => setLoadAttempt(n => n + 1)} />
        </VStack> : <>
          {note && <>
            <TextArea key={note.project} label="Project notes" isLabelHidden width="100%" rows={8}
              placeholder="Features to try, open questions, plans…" value={note.text} isReadOnly={readOnly}
              onChange={text => edit({text})} />
            <CheckboxInput label="Use notes as agent context" size="sm" value={note.shared} isDisabled={readOnly}
              description="Only saved notes with this setting enabled are shared with the agent."
              onChange={shared => edit({shared})} />
            <HStack gap={2} wrap="wrap">
              <Button label="Save" size="sm" variant="primary" isDisabled={!dirty || readOnly}
                isLoading={note.pending === 'save'} onClick={() => void finish('save')} />
              <Button label="Reload saved notes" size="sm" variant="ghost"
                isDisabled={(!dirty && !note.error) || readOnly} onClick={() => void finish('reload')} />
            </HStack>
            {dirty && note.error !== PROJECT_NOTE_STALE && <Text type="supporting">{replacementWarning}</Text>}
          </>}
          <VStack role="status"><Text type="supporting">{status}</Text></VStack>
          {note?.error && <NotesError>{note.error === PROJECT_NOTE_STALE && dirty
            ? `${note.error} Copy any text you want to keep. ${replacementWarning}`
            : note.error}</NotesError>}
        </>}
      </>}
      {onClose && <HStack hAlign="end">
        <Button label="Close" isDisabled={locked || choosing} onClick={onClose} />
      </HStack>}
    </VStack>
  );
}
