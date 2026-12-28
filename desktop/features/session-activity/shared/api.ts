import {int, isPlainRecord, isInt, nullableString, nonBlankInput} from '../../../app/shared/validation';
import {parseSessionId} from '../../../app/shared/sessionId';
import {decodeTranscript, parseFullOutputRef, parseTranscriptMessages, type Transcript} from '../../transcript/shared/api';
import {defineRequests, request, type ApiFor} from '../../../app/shared/request';

export type AgentPresence = 'live' | 'idle' | 'asleep';
export type ActivityTone = 'accent' | 'ok' | 'warn' | 'danger' | 'muted';

export interface AgentSummary {
  model?: string;
  modelShort?: string;
  totalTokens?: number;
  contextTokens?: number;
  contextWindow?: number;
  contextPercent?: number;
  cost?: number;
  costLabel?: string;
  activity?: string;
}

export type AgentDetailsView = NonNullable<ReturnType<typeof parseAgentDetails>>;
export type AgentItem = ReturnType<typeof parseAgentItem>;
export type BackgroundJobItem = ReturnType<typeof parseBackgroundJobItem>;
export type SessionActivitySnapshot = ReturnType<typeof parseSessionActivitySnapshot>;
export type AgentTranscriptPayload = ReturnType<typeof parseAgentTranscriptPayload>;

export type SessionTreeRowKind = 'session' | 'forkPoint' | 'turn';
export type SessionTreeRow = SessionTreeSnapshot['rows'][number];
export type SessionTreeSnapshot = ReturnType<typeof parseSessionTreeSnapshot>;

export interface RewindResult {
  status: 'ok' | 'recovery';
  draft: string | null;
  message: string | null;
}

export type BtwTurn = ReturnType<typeof parseBtwTurn>;
export type BtwRecord = ReturnType<typeof parseBtwRecordValue>;
export type BtwSnapshot = ReturnType<typeof parseBtwSnapshot>;

export type HarnessAvailabilityStatus =
  | 'ready'
  | 'notInstalled'
  | 'unreachable'
  | 'incompatible'
  | 'failed'
  | 'unknown';

export type HarnessesOverview = ReturnType<typeof parseHarnessesOverview>;

export type SessionActivityApi = ApiFor<typeof sessionActivityRequests>;

export interface ActivityRow {
  id: string;
  kind: 'turn' | 'model' | 'call' | 'job' | 'decision' | 'error' | 'compaction';
  turn?: string;
  parent?: string;
  chat?: string;
  ancestors: string[];
  label: string;
  status?: string;
  started?: number;
  ended?: number;
  durationMs?: number;
  detail?: string;
  covers?: string[];
  context?: {used?: number; window?: number; estimated?: boolean};
  usageGroup?: string;
  usage?: {mode: 'step' | 'cumulative'; input?: number; output?: number; total?: number; cacheRead?: number; cacheWrite?: number};
}

export interface TimelineUpdate {
  revision: string;
  reset: boolean;
  rows: ActivityRow[];
  removed: string[];
  live: boolean;
  harness: string;
}

export const SESSION_ACTIVITY_MAX_QUESTION_LENGTH = 65_536;

export function parseNodeId(value: unknown): number {
  return int(value, 1, Number.MAX_SAFE_INTEGER, 'node ID');
}

function parseHarnessId(value: unknown): string {
  if (typeof value !== 'string' || value.length === 0 || value.length > 64 || /[^A-Za-z0-9_-]/.test(value)) {
    throw new TypeError('Invalid harness ID');
  }
  return value;
}

function optionalString(value: unknown): value is string | undefined {
  return value === undefined || typeof value === 'string';
}

function optionalInt(value: unknown): value is number | undefined {
  return value === undefined || (typeof value === 'number' && Number.isSafeInteger(value));
}

function optionalNumber(value: unknown): value is number | undefined {
  return value === undefined || (typeof value === 'number' && Number.isFinite(value));
}

function isAgentPresence(value: unknown): value is AgentPresence {
  return value === 'live' || value === 'idle' || value === 'asleep';
}

function isActivityTone(value: unknown): value is ActivityTone {
  return value === 'accent' || value === 'ok' || value === 'warn' || value === 'danger' || value === 'muted';
}

function parseAgentSummary(value: unknown): AgentSummary | undefined {
  if (value === undefined) return undefined;
  if (!isPlainRecord(value) ||
      !optionalString(value.model) || !optionalString(value.modelShort) ||
      !optionalInt(value.totalTokens) || !optionalInt(value.contextTokens) ||
      !optionalInt(value.contextWindow) || !optionalInt(value.contextPercent) ||
      !optionalNumber(value.cost) || !optionalString(value.costLabel) ||
      !optionalString(value.activity)) {
    throw new TypeError('Invalid agent summary');
  }
  return value as AgentSummary;
}

function parseAgentDetails(value: unknown) {
  if (value === undefined) return undefined;
  if (!isPlainRecord(value) || !Array.isArray(value.sections)) {
    throw new TypeError('Invalid agent details');
  }
  const sections = value.sections.map((section, sectionIndex) => {
    if (!isPlainRecord(section) || typeof section.title !== 'string' || !Array.isArray(section.fields)) {
      throw new TypeError(`Invalid agent detail section at index ${sectionIndex}`);
    }
    const fields = section.fields.map((field, fieldIndex) => {
      if (!isPlainRecord(field) || typeof field.label !== 'string' || typeof field.value !== 'string' ||
          !optionalInt(field.timestampMs)) {
        throw new TypeError(`Invalid agent detail field at index ${fieldIndex}`);
      }
      return {
        label: field.label,
        value: field.value,
        ...(field.timestampMs === undefined ? {} : {timestampMs: field.timestampMs}),
      };
    });
    return {title: section.title, fields};
  });
  return {sections};
}

function parseAgentItem(value: unknown, index: number) {
  if (!isPlainRecord(value) || !isAgentPresence(value.presence) || !isActivityTone(value.tone) ||
      typeof value.title !== 'string' || !optionalString(value.fullTitle) ||
      !optionalString(value.id) || !optionalString(value.childSessionId) || !optionalString(value.harness) ||
      typeof value.statusLabel !== 'string' || typeof value.running !== 'boolean' ||
      typeof value.pending !== 'boolean' || typeof value.waitingForInput !== 'boolean' ||
      typeof value.waitingOn !== 'boolean' || !optionalString(value.delegatedAccess) ||
      typeof value.detached !== 'boolean' || !optionalInt(value.exitCode) ||
      !optionalInt(value.elapsedMs) || typeof value.output !== 'string' ||
      !optionalString(value.outputPreview) || typeof value.canOpen !== 'boolean' ||
      typeof value.canOpenSession !== 'boolean' || typeof value.hasTranscript !== 'boolean' ||
      typeof value.canDetach !== 'boolean' || typeof value.canStop !== 'boolean') {
    throw new TypeError(`Invalid agent item at index ${index}`);
  }
  return {
    nodeId: parseNodeId(value.nodeId),
    ...(value.id === undefined ? {} : {id: value.id}),
    ...(value.childSessionId === undefined ? {} : {childSessionId: parseSessionId(value.childSessionId)}),
    ...(value.harness === undefined ? {} : {harness: value.harness}),
    presence: value.presence,
    title: value.title,
    ...(value.fullTitle === undefined ? {} : {fullTitle: value.fullTitle}),
    statusLabel: value.statusLabel,
    tone: value.tone,
    running: value.running,
    pending: value.pending,
    waitingForInput: value.waitingForInput,
    waitingOn: value.waitingOn,
    ...(value.delegatedAccess === undefined ? {} : {delegatedAccess: value.delegatedAccess}),
    detached: value.detached,
    ...(value.exitCode === undefined ? {} : {exitCode: value.exitCode}),
    ...(value.elapsedMs === undefined ? {} : {elapsedMs: value.elapsedMs}),
    output: value.output,
    ...(value.outputPreview === undefined ? {} : {outputPreview: value.outputPreview}),
    canOpen: value.canOpen,
    canOpenSession: value.canOpenSession,
    hasTranscript: value.hasTranscript,
    canDetach: value.canDetach,
    canStop: value.canStop,
    ...(value.summary === undefined ? {} : {summary: parseAgentSummary(value.summary)}),
    ...(value.details === undefined ? {} : {details: parseAgentDetails(value.details)}),
  };
}

function parseBackgroundJobItem(value: unknown, index: number) {
  if (!isPlainRecord(value) || !isActivityTone(value.tone) ||
      typeof value.title !== 'string' || !optionalString(value.fullTitle) ||
      typeof value.statusLabel !== 'string' || typeof value.running !== 'boolean' ||
      !optionalInt(value.exitCode) || !optionalInt(value.elapsedMs) ||
      typeof value.detached !== 'boolean' || typeof value.waitingOn !== 'boolean' ||
      typeof value.canStop !== 'boolean' || typeof value.output !== 'string' ||
      !optionalString(value.outputPreview)) {
    throw new TypeError(`Invalid background job item at index ${index}`);
  }
  return {
    nodeId: parseNodeId(value.nodeId),
    title: value.title,
    ...(value.fullTitle === undefined ? {} : {fullTitle: value.fullTitle}),
    statusLabel: value.statusLabel,
    tone: value.tone,
    running: value.running,
    ...(value.exitCode === undefined ? {} : {exitCode: value.exitCode}),
    ...(value.elapsedMs === undefined ? {} : {elapsedMs: value.elapsedMs}),
    detached: value.detached,
    waitingOn: value.waitingOn,
    canStop: value.canStop,
    output: value.output,
    ...(value.outputPreview === undefined ? {} : {outputPreview: value.outputPreview}),
    ...(value.fullOutput === undefined ? {} : {fullOutput: parseFullOutputRef(value.fullOutput)}),
  };
}

export function parseSessionActivitySnapshot(json: string) {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || typeof parsed.waitBlocked !== 'boolean' ||
      typeof parsed.nowMs !== 'number' || !Number.isSafeInteger(parsed.nowMs) ||
      !Array.isArray(parsed.agents) || !Array.isArray(parsed.jobs)) {
    throw new TypeError('Invalid session activity snapshot');
  }
  return {
    sessionId: parseSessionId(parsed.sessionId),
    waitBlocked: parsed.waitBlocked,
    nowMs: parsed.nowMs,
    agents: parsed.agents.map(parseAgentItem),
    jobs: parsed.jobs.map(parseBackgroundJobItem),
  };
}

export function parseAgentTranscriptPayload(json: string) {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || typeof parsed.title !== 'string' || !isPlainRecord(parsed.transcript)) {
    throw new TypeError('Invalid subagent transcript payload');
  }
  return {
    title: parsed.title,
    transcript: decodeTranscript(parsed.transcript),
  };
}

export function parseAgentTranscriptPreview(json: string): Transcript['messages'] {
  return parseTranscriptMessages(JSON.parse(json));
}

function isTreeRowKind(value: unknown): value is SessionTreeRowKind {
  return value === 'session' || value === 'forkPoint' || value === 'turn';
}

export function parseSessionTreeSnapshot(json: string) {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || !Array.isArray(parsed.rows)) {
    throw new TypeError('Invalid session tree snapshot');
  }
  return {
    currentId: parseSessionId(parsed.currentId),
    rows: parsed.rows.map((row, index) => {
      if (!isPlainRecord(row) || typeof row.rowId !== 'string' || !isTreeRowKind(row.kind) ||
          !isInt(row.depth) ||
          typeof row.label !== 'string' || !optionalString(row.harness) ||
          typeof row.delegated !== 'boolean' || typeof row.isCurrent !== 'boolean' ||
          typeof row.onPath !== 'boolean' || typeof row.hasChildren !== 'boolean' ||
          (row.turnNodeId !== undefined && !isInt(row.turnNodeId, 1, Number.MAX_SAFE_INTEGER)) ||
          (row.seq !== undefined && !isInt(row.seq, 0, Number.MAX_SAFE_INTEGER))) {
        throw new TypeError(`Invalid session tree row at index ${index}`);
      }
      return {
        rowId: row.rowId,
        kind: row.kind,
        depth: row.depth,
        sessionId: parseSessionId(row.sessionId),
        label: row.label,
        ...(row.harness === undefined ? {} : {harness: row.harness}),
        delegated: row.delegated,
        isCurrent: row.isCurrent,
        onPath: row.onPath,
        hasChildren: row.hasChildren,
        ...(row.turnNodeId === undefined ? {} : {turnNodeId: row.turnNodeId}),
        ...(row.seq === undefined ? {} : {seq: row.seq}),
      };
    }),
  };
}

export function parseRewindResult(json: string): RewindResult {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || (parsed.status !== 'ok' && parsed.status !== 'recovery') ||
      !nullableString(parsed.draft) || !nullableString(parsed.message)) {
    throw new TypeError('Invalid rewind result');
  }
  return {status: parsed.status, draft: parsed.draft, message: parsed.message};
}

function parseBtwTurn(value: unknown, index: number) {
  if (!isPlainRecord(value) || typeof value.question !== 'string' || typeof value.answer !== 'string' ||
      typeof value.status !== 'string' || !nullableString(value.error)) {
    throw new TypeError(`Invalid side question follow-up at index ${index}`);
  }
  return {question: value.question, answer: value.answer, status: value.status, error: value.error};
}

function parseBtwRecordValue(value: unknown) {
  if (!isPlainRecord(value) || typeof value.id !== 'string' || !value.id ||
      typeof value.question !== 'string' || typeof value.answer !== 'string' ||
      typeof value.status !== 'string' || !nullableString(value.error) ||
      !Array.isArray(value.followUps) || typeof value.updatedAt !== 'number' || !Number.isFinite(value.updatedAt)) {
    throw new TypeError('Invalid side question record');
  }
  return {
    id: value.id,
    question: value.question,
    answer: value.answer,
    status: value.status,
    error: value.error,
    followUps: value.followUps.map(parseBtwTurn),
    updatedAt: value.updatedAt,
  };
}

export function parseBtwRecord(json: string): BtwRecord {
  return parseBtwRecordValue(JSON.parse(json));
}

export function parseBtwSnapshot(json: string) {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || typeof parsed.available !== 'boolean' || typeof parsed.bound !== 'boolean' ||
      typeof parsed.running !== 'boolean' || !nullableString(parsed.reason) || !Array.isArray(parsed.records)) {
    throw new TypeError('Invalid side questions snapshot');
  }
  return {
    available: parsed.available,
    bound: parsed.bound,
    running: parsed.running,
    reason: parsed.reason,
    records: parsed.records.map(parseBtwRecordValue),
  };
}

function isHarnessAvailabilityStatus(value: unknown): value is HarnessAvailabilityStatus {
  return value === 'ready' || value === 'notInstalled' || value === 'unreachable' ||
    value === 'incompatible' || value === 'failed' || value === 'unknown';
}

export function parseHarnessesOverview(json: string) {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainRecord(parsed) || typeof parsed.defaultId !== 'string' || !Array.isArray(parsed.harnesses)) {
    throw new TypeError('Invalid harnesses overview');
  }
  return {
    defaultId: parsed.defaultId,
    harnesses: parsed.harnesses.map((entry, index) => {
      if (!isPlainRecord(entry) || typeof entry.label !== 'string' || typeof entry.program !== 'string' ||
          typeof entry.serverUrl !== 'boolean' || typeof entry.isDefault !== 'boolean' ||
          typeof entry.available !== 'boolean' || !isHarnessAvailabilityStatus(entry.status) ||
          !nullableString(entry.version) || !nullableString(entry.detail) ||
          !nullableString(entry.executable) || !nullableString(entry.configured) ||
          !nullableString(entry.recoveryHint)) {
        throw new TypeError(`Invalid harness diagnostic at index ${index}`);
      }
      return {
        id: parseHarnessId(entry.id),
        label: entry.label,
        program: entry.program,
        serverUrl: entry.serverUrl,
        isDefault: entry.isDefault,
        available: entry.available,
        status: entry.status,
        version: entry.version,
        detail: entry.detail,
        executable: entry.executable,
        configured: entry.configured,
        recoveryHint: entry.recoveryHint,
      };
    }),
  };
}

export function compareActivityIds(a: string, b: string): number {
  return a.length - b.length || (a < b ? -1 : a > b ? 1 : 0);
}

const maxRevision = '18446744073709551615';
export function isTimelineRevision(value: unknown): value is string {
  return typeof value === 'string' && /^(?:0|[1-9][0-9]{0,19})$/.test(value)
    && compareActivityIds(value, maxRevision) <= 0;
}

function sessionNode([id, nodeId]: readonly unknown[]): [string, number] {
  return [parseSessionId(id), parseNodeId(nodeId)];
}

function harnessArg([id]: readonly unknown[]): [string] {
  return [parseHarnessId(id)];
}

function parseBtwRecordId(value: unknown): string | null {
  if (value === null) return null;
  if (typeof value !== 'string' || value.length === 0 || value.length > 128 ||
      /[\p{Cc}\uD800-\uDFFF]/u.test(value)) {
    throw new TypeError('Invalid side question record ID');
  }
  return value;
}

export const sessionActivityRequests = defineRequests({
  sessionActivity: request<SessionActivitySnapshot, [sessionId: string]>(1, ([id]) => [parseSessionId(id)]),
  sessionAgentTranscript: request<AgentTranscriptPayload, [sessionId: string, nodeId: number]>(2, sessionNode),
  sessionAgentTranscriptPreview: request<Transcript['messages'], [sessionId: string, nodeId: number]>(2, sessionNode),
  sessionAgentDetach: request<string, [sessionId: string, nodeId: number]>(2, sessionNode),
  sessionJobStop: request<void, [sessionId: string, nodeId: number]>(2, sessionNode),
  sessionTimeline: request<TimelineUpdate, [sessionId: string, revision: string | null]>(2, ([id, revision]) => {
    if (revision !== null && !isTimelineRevision(revision)) throw new TypeError('Invalid Session Activity revision');
    return [parseSessionId(id), revision];
  }),
  sessionTree: request<SessionTreeSnapshot, [sessionId: string]>(1, ([id]) => [parseSessionId(id)]),
  sessionTreeFork: request<string, [sessionId: string, nodeId: number]>(2, sessionNode),
  sessionTreeRewind: request<RewindResult, [sessionId: string, nodeId: number]>(2, sessionNode),
  sessionBtw: request<BtwSnapshot, [sessionId: string]>(1, ([id]) => [parseSessionId(id)]),
  sessionBtwAsk: request<BtwRecord, [sessionId: string, question: string, recordId: string | null]>(3, ([id, question, recordId]) => [
    parseSessionId(id),
    nonBlankInput(question, SESSION_ACTIVITY_MAX_QUESTION_LENGTH, 'side question'),
    parseBtwRecordId(recordId),
  ]),
  sessionBtwCancel: request<boolean, [sessionId: string, recordId: string | null]>(2, ([id, recordId]) => [
    parseSessionId(id),
    parseBtwRecordId(recordId),
  ]),
  harnessesOverview: request<HarnessesOverview>(0, () => []),
  harnessesSetDefault: request<HarnessesOverview, [id: string]>(1, harnessArg),
  harnessesChooseExecutable: request<HarnessesOverview, [id: string]>(1, harnessArg),
  harnessesResetExecutable: request<HarnessesOverview, [id: string]>(1, harnessArg),
}, {
  activation: {
    harnessesChooseExecutable: 'Changing a harness program requires a user gesture.',
    harnessesResetExecutable: 'Changing a harness program requires a user gesture.',
  },
});
