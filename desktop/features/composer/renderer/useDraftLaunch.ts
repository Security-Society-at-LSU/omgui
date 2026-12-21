import {client} from './client';
import type {SessionLaunchChoices} from '../../sessions/shared/api';
import {useCallback, useEffect, useMemo, useRef, useState, type RefObject} from 'react';
import type {SessionRow} from '../../../app/shared/api';
import {
  applyHarnessProbe, draftHarness, draftLaunchReadiness, draftModelReady, recordDraftModelReady,
  type DraftScope, type HarnessProbeUpdate,
} from './draftLaunch';
import {hasDraftContent} from './promptDraft';
import {useSessionStarting} from './composerContext';
import {explain, type createSessionOperations} from './sessionOperations';

type Choices = SessionLaunchChoices | undefined;

function probeHarness(id: string) {
  return client().harnesses(id === 'omp2' ? 'omp2' : undefined).then(
    rows => ({rows, failure: undefined}),
    error => ({rows: null, failure: error instanceof Error ? error.message : String(error)}),
  );
}

export function useDraftLaunch({newProject, projectsRevision, historyLoading, operations, navigation,
  claimDraft, select, setCreated, focusEditor, invalidateHistory, projectRepaired, sessionLaunchChoices, clearSessionLaunchChoices}: {
  newProject?: string;
  projectsRevision: number;
  historyLoading: boolean;
  operations: ReturnType<typeof createSessionOperations>;
  navigation: RefObject<number>;
  claimDraft(): void;
  select(session: string): void;
  setCreated(row: SessionRow): void;
  focusEditor(): void;
  invalidateHistory(): void;
  projectRepaired(project: string | undefined, folder: string, stillHere: boolean): void;
  sessionLaunchChoices(harness: string, project?: string): Choices;
  clearSessionLaunchChoices(harness: string, choices: Choices, project?: string): void;
}) {
  const {drafts, get, beginLaunch, finishLaunch, send} = operations;
  const [{harnesses, harnessCheck}, setCatalog] = useState<HarnessProbeUpdate>({harnesses: null});
  const [preferredHarness, setHarness] = useState('');
  const [loadFailed, setLoadFailed] = useState(false);
  const [harnessRequest, requestHarnesses] = useState(0);
  const harnessLoadRequest = useRef(-1);
  const harnessCheckRequest = useRef(0);
  const starting = useSessionStarting(operations);
  const harness = draftHarness(harnesses, preferredHarness);
  const draftScope = useMemo<DraftScope>(() => ({
    harness,
    project: newProject ?? null,
    workspaceRevision: newProject ? projectsRevision : undefined,
  }), [harness, newProject, projectsRevision]);
  const draftScopeRef = useRef(draftScope);
  draftScopeRef.current = draftScope;
  const [readyScope, setReadyScope] = useState<DraftScope>();
  const modelReady = draftModelReady(readyScope, draftScope);
  const onModelReady = useCallback((ready: boolean) => {
    setReadyScope(current => recordDraftModelReady(current, draftScopeRef.current, draftScope, ready));
  }, [draftScope]);
  const readiness = useMemo(() => draftLaunchReadiness({
    harness, harnesses, loadFailed, starting, modelReady, harnessCheck,
  }), [harness, harnesses, loadFailed, starting, modelReady, harnessCheck]);
  const readinessRef = useRef(readiness);
  readinessRef.current = readiness;

  const retryHarnesses = useCallback(() => {
    harnessCheckRequest.current++;
    setCatalog(({harnesses}) => ({harnesses}));
    requestHarnesses(request => request + 1);
  }, []);
  useEffect(() => client().onHarnessesChanged(() => {
    setHarness('');
    retryHarnesses();
  }), [retryHarnesses]);

  useEffect(() => {
    if (historyLoading || harnessLoadRequest.current === harnessRequest) return;
    harnessLoadRequest.current = harnessRequest;
    harnessCheckRequest.current++;
    const probe = (preferredHarness || harness) === 'omp2' ? 'omp2' : undefined;
    setCatalog({harnesses: null, harnessCheck: probe ? {id: probe, status: 'checking'} : undefined});
    setLoadFailed(false);
    const probeRequest = probe && probeHarness(probe);
    Promise.all([client().harnesses(), probeRequest]).then(([available, probed]) => {
      if (harnessLoadRequest.current !== harnessRequest) return;
      setCatalog(probe && probed
        ? applyHarnessProbe(available, probe, probed.rows, probed.failure)
        : {harnesses: available});
    }, () => {
      if (harnessLoadRequest.current !== harnessRequest) return;
      setCatalog({harnesses: null});
      setLoadFailed(true);
    });
  }, [historyLoading, harnessRequest, preferredHarness, harness]);

  const chooseHarness = useCallback((choice: string) => {
    claimDraft();
    setHarness(choice);
    const row = harnesses?.find(entry => entry.id === choice);
    if (row?.deferred !== true) {
      if (harnessCheck && harnessCheck.id !== choice) {
        harnessCheckRequest.current++;
        setCatalog(({harnesses}) => ({harnesses}));
      }
      return;
    }
    if (harnessCheck?.id === choice && harnessCheck.status === 'checking') return;
    const request = ++harnessCheckRequest.current;
    setCatalog(({harnesses}) => ({harnesses, harnessCheck: {id: choice, status: 'checking'}}));
    probeHarness(choice).then(({rows, failure}) => {
      if (request !== harnessCheckRequest.current) return;
      setCatalog(({harnesses}) => applyHarnessProbe(harnesses, choice, rows, failure));
    });
  }, [harnesses, harnessCheck, claimDraft]);

  const start = useCallback(async (sendDraft: boolean) => {
    if (get(null)?.starting) return;
    if (draftScopeRef.current !== draftScope) return;
    const message = readinessRef.current.block;
    if (message !== undefined) {
      if (sendDraft) finishLaunch({failed: true, message: `Session not started. ${message} Your draft remains.`});
      else drafts.setError(null, message);
      return;
    }
    const {draft} = drafts.getSnapshot(null);
    if (sendDraft && !hasDraftContent(draft)) return;
    claimDraft();
    const request = navigation.current;
    const submitted = sendDraft ? draft : undefined;
    if (!beginLaunch(submitted)) return;
    let restore = submitted;
    let feedback: Parameters<typeof finishLaunch>[0];
    let failure: string | undefined;
    try {
      const choices = sessionLaunchChoices(harness, newProject);
      if (draftScopeRef.current !== draftScope) return;
      const result = await client().startSession(harness, choices, newProject);
      const stillHere = navigation.current === request && draftScopeRef.current === draftScope;
      if (result.status !== 'started') {
        if (result.status === 'project-repaired') {
          projectRepaired(newProject, result.folder, stillHere);
        }
        if (stillHere) {
          const message = result.status === 'project-repaired'
            ? 'Project folder updated. Review the new folder, then start or send again.'
            : submitted ? 'Session not started. Your message remains in the draft.' : 'Session not started.';
          feedback = {message};
          focusEditor();
        }
        return;
      }
      const {session} = result;
      clearSessionLaunchChoices(harness, choices, newProject);
      setCreated({id: session, title: 'New session', project: newProject ?? null, harness, node: 'local', waiting: false, bound: true, updated: Date.now()});
      drafts.moveNewDraft(session, draft, stillHere);
      if (stillHere) select(session);
      invalidateHistory();
      restore = undefined;
      if (submitted) void send(session, submitted);
      return session;
    } catch (error) {
      const stillHere = navigation.current === request && draftScopeRef.current === draftScope;
      if (!stillHere) return;
      if (submitted) {
        const message = explain('Session did not start. Your message was not sent.', error);
        feedback = {failed: true, message};
      } else failure = explain('Could not start the session.', error);
      focusEditor();
    } finally {
      finishLaunch(feedback, restore, failure);
    }
  }, [draftScope, harness, drafts, get, beginLaunch, finishLaunch, newProject, focusEditor, select, invalidateHistory, projectRepaired, send,
    sessionLaunchChoices, clearSessionLaunchChoices, navigation, claimDraft, setCreated]);

  async function startForPrompt() {
    if (hasDraftContent(drafts.getSnapshot(null).draft)) throw new Error('Send or clear the new session draft first.');
    if (draftScopeRef.current !== draftScope) throw new Error('The draft changed. Try again.');
    const message = readinessRef.current.block;
    if (message !== undefined) {
      drafts.setError(null, message);
      throw new Error(message);
    }
    const started = await start(false);
    if (!started) throw new Error('The session did not start.');
    return started;
  }

  return {harness, harnesses, harnessCheck, loadFailed, starting, chooseHarness, retryHarnesses, start, startForPrompt,
    scope: draftScope, onModelReady, readiness};
}
