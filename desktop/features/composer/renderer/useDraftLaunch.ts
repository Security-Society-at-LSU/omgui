import {client} from './client';
import type {SessionLaunchChoices} from '../../sessions/shared/api';
import {useCallback, useEffect, useMemo, useRef, useState, type RefObject} from 'react';
import type {SessionRow} from '../../../app/shared/api';
import {
  applyHarnessProbe, draftHarness, draftLaunchReadiness, draftModelReady, recordDraftModelReady,
  type DraftModelReady, type DraftScope, type HarnessProbeUpdate,
} from './draftLaunch';
import type {DraftStore} from './draftStore';
import {outgoingMessage} from './outgoing';
import {hasDraftContent} from './promptDraft';
import {explain, type createSessionOperations} from './sessionOperations';

type Choices = SessionLaunchChoices | undefined;

function probeHarness(id: string) {
  return client().harnesses(id === 'omp2' ? 'omp2' : undefined).then(
    rows => ({rows, failure: undefined}),
    error => ({rows: null, failure: error instanceof Error ? error.message : String(error)}),
  );
}

export function useDraftLaunch({newProject, projectsRevision, historyLoading, drafts, operations, navigation,
  didSelectInitial, select, setCreated, focusEditor, invalidateHistory, projectRepaired, sessionLaunchChoices, clearSessionLaunchChoices}: {
  newProject?: string;
  projectsRevision: number;
  historyLoading: boolean;
  drafts: DraftStore;
  operations: ReturnType<typeof createSessionOperations>;
  navigation: RefObject<number>;
  didSelectInitial: RefObject<boolean>;
  select(session: string): void;
  setCreated(row: SessionRow): void;
  focusEditor(): void;
  invalidateHistory(): void;
  projectRepaired(project: string | undefined, folder: string, stillHere: boolean): void;
  sessionLaunchChoices(harness: string, project?: string): Choices;
  clearSessionLaunchChoices(harness: string, choices: Choices, project?: string): void;
}) {
  const {launch, send} = operations;
  const launching = useRef(false);
  const [{harnesses, harnessCheck}, setCatalog] = useState<HarnessProbeUpdate>({harnesses: null});
  const [preferredHarness, setHarness] = useState('');
  const [loadFailed, setLoadFailed] = useState(false);
  const [harnessRequest, requestHarnesses] = useState(0);
  const harnessLoadRequest = useRef(-1);
  const harnessCheckRequest = useRef(0);
  const [starting, setStarting] = useState(false);
  const harness = draftHarness(harnesses, preferredHarness);
  const draftScope = useMemo<DraftScope>(() => ({
    harness,
    project: newProject ?? null,
    workspaceRevision: newProject ? projectsRevision : undefined,
  }), [harness, newProject, projectsRevision]);
  const draftScopeRef = useRef(draftScope);
  draftScopeRef.current = draftScope;
  const [draftModelState, setDraftModelState] = useState<DraftModelReady>();
  const modelReady = draftModelReady(draftModelState, draftScope);
  const onModelReady = useCallback((ready: boolean) => {
    setDraftModelState(current => recordDraftModelReady(current, draftScopeRef.current, draftScope, ready));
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
    didSelectInitial.current = true;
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
  }, [harnesses, harnessCheck, didSelectInitial]);

  const start = useCallback(async (sendDraft: boolean) => {
    if (launching.current) return;
    const scope = draftScope;
    if (draftScopeRef.current !== scope) return;
    const current = readinessRef.current;
    if (!current.ready) {
      const message = current.block ?? 'The session is not ready to start.';
      if (sendDraft) launch({sendFeedback: {failed: true, message: `Session not started. ${message} Your draft remains.`}});
      else drafts.setError(null, message);
      return;
    }
    const {draft} = drafts.getSnapshot(null);
    if (sendDraft && !hasDraftContent(draft)) return;
    launching.current = true;
    didSelectInitial.current = true;
    const request = navigation.current;
    const submitted = sendDraft ? draft : undefined;
    if (submitted) drafts.take(null, submitted);
    drafts.setError(null, undefined);
    const outgoing = submitted ? [outgoingMessage(submitted)] : undefined;
    launch({outgoing, sendFeedback: undefined});
    setStarting(true);
    try {
      const choices = sessionLaunchChoices(harness, newProject);
      if (draftScopeRef.current !== scope) {
        if (submitted) drafts.restore(null, submitted);
        return;
      }
      const result = await client().startSession(harness, choices, newProject);
      const stillHere = navigation.current === request && draftScopeRef.current === scope;
      if (result.status !== 'started') {
        if (submitted) drafts.restore(null, submitted);
        if (result.status === 'project-repaired') {
          projectRepaired(newProject, result.folder, stillHere);
        }
        if (stillHere) {
          const message = result.status === 'project-repaired'
            ? 'Project folder updated. Review the new folder, then start or send again.'
            : submitted ? 'Session not started. Your message remains in the draft.' : 'Session not started.';
          launch({sendFeedback: {message}});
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
      if (submitted) void send(session, submitted);
      return session;
    } catch (error) {
      const stillHere = navigation.current === request && draftScopeRef.current === scope;
      if (submitted) {
        drafts.restore(null, submitted);
        if (stillHere) {
          launch({sendFeedback: {failed: true,
            message: explain('Session did not start. Your message was not sent.', error)}});
        }
      } else if (stillHere) {
        drafts.setError(null, explain('Could not start the session.', error));
      }
      if (stillHere) focusEditor();
    } finally {
      launching.current = false;
      launch({outgoing: undefined});
      setStarting(false);
    }
  }, [draftScope, harness, drafts, launch, newProject, focusEditor, select, invalidateHistory, projectRepaired, send,
    sessionLaunchChoices, clearSessionLaunchChoices, navigation, didSelectInitial, setCreated]);

  async function startForPrompt() {
    if (hasDraftContent(drafts.getSnapshot(null).draft)) throw new Error('Send or clear the new session draft first.');
    if (draftScopeRef.current !== draftScope) throw new Error('The draft changed. Try again.');
    const current = readinessRef.current;
    if (!current.ready) {
      const message = current.block ?? 'The session is not ready to start.';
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
