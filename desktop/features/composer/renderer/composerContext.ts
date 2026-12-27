import {createContext, useCallback, useContext, useEffect, useMemo, useSyncExternalStore, type ReactNode} from 'react';
import type {Transcript} from '../../transcript/shared/api';
import type {BusySendMode} from '../../preferences/shared/api';
import type {ComposerControlAccess} from '../../session-controls/shared/api';
import type {SessionKey} from './draftStore';
import type {Draft} from './promptDraft';
import type {createSessionOperations, Operation} from './sessionOperations';
import type {useDraftLaunch} from './useDraftLaunch';
import {reconcileOutgoing, type Submission} from './outgoing';

type Operations = ReturnType<typeof createSessionOperations>;

interface ComposerOptions {
  id: string | null;
  project?: string | null;
  openRules: () => void;
  pluginMenu: ReactNode;
  chooseFolder?: () => Promise<string | undefined>;
  newWithHarness: (harness: string) => void;
  openProjects: () => void;
  openDecisions: () => void;
  projectMenu?: ReactNode;
  peerMenu?: ReactNode;
  commandSearch: ReactNode;
  onControlAccess?: (access: ComposerControlAccess | undefined) => void;
  harness?: string | null;
  updateDraft: (session: string | null, draft: Draft) => void;
  operations: Operations;
  newSession: ReturnType<typeof useDraftLaunch>;
  mobile: boolean;
  waiting: boolean;
  composerControls?: ReactNode;
}

export const BusyMessageModeContext = createContext<BusySendMode>('queue');
export const ComposerContext = createContext<ComposerOptions | null>(null);

export function useComposer() {
  return useContext(ComposerContext)!;
}

function useSelection<T>(id: SessionKey, operations: Operations, select: (state?: Operation) => T) {
  const subscribe = useCallback((notify: () => void) => operations.subscribe(id, notify), [id, operations]);
  const read = () => select(operations.get(id));
  return useSyncExternalStore(subscribe, read, read);
}

export function useSessionStarting(operations: Operations) {
  return useSelection(null, operations, state => Boolean(state?.starting));
}

export function useSessionRevision(id: SessionKey, operations: Operations) {
  return useSelection(id, operations, state => state?.revision);
}

export function useQueuedSubmission(id: SessionKey, operations: Operations, rowId: string) {
  return useSelection(id, operations, (state): Submission | undefined => state?.outgoing?.find(row => row.queueId === rowId && row.submission)?.submission);
}

export function useOutgoing(messages: Transcript['messages'] | undefined) {
  const {id, operations} = useComposer();
  const outgoing = useSelection(id, operations, state => state?.outgoing);
  const projection = useMemo(() => outgoing?.length ? reconcileOutgoing(messages ?? [], outgoing) : undefined,
    [messages, outgoing]);
  useEffect(() => {
    if (id && outgoing && projection?.complete) operations.clearOutgoing(id, outgoing);
  }, [id, outgoing, projection, operations]);
  return projection?.messages ?? messages;
}

function inputStatus(data: Transcript | undefined, waiting: boolean) {
  const needsDecision = data?.decisions.some(decision => decision.status !== 'cancelled');
  const needsInput = Boolean(needsDecision || (data?.working && data.status === 'Waiting') || (!data && waiting));
  return {needsDecision, needsInput};
}

export function useComposerStatus({data}: {data?: Transcript}) {
  const {id, operations, waiting} = useComposer();
  const operation = useSelection(id, operations, state => state);
  return {...inputStatus(data, waiting), operation};
}

export function useConversationStatus({data, error}: {data?: Transcript; error?: string}) {
  const {id, operations, waiting} = useComposer();
  const busy = useSelection(id, operations, state => Boolean(state?.interrupt || state?.send));
  const {needsInput} = inputStatus(data, waiting);
  const status = error ? 'Unavailable' : data?.disconnect ? 'Disconnected' : needsInput ? 'Needs you'
    : busy || data?.working ? undefined : data?.status.trim();
  return {needsInput, status};
}
