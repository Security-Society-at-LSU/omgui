import {createSubscriptions} from '../../../ui/subscriptions';
import type {SessionInvalidation} from '../../../ui/sessionFeed';
import type {MessageDelta} from '../../../app/shared/api';
import {currentTurnStart, type Transcript, type TranscriptRead} from '../shared/api';
import {isRecord, utf8Length} from '../../../app/shared/validation';

function sameValue(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (Array.isArray(a)) {
    return Array.isArray(b) && a.length === b.length && a.every((value, index) => sameValue(value, b[index]));
  }
  if (!isRecord(a) || !isRecord(b)) return false;
  for (const key in a) if (!sameValue(a[key], b[key])) return false;
  for (const key in b) if (b[key] !== undefined && !Object.hasOwn(a, key)) return false;
  return true;
}

export function reconcileTranscript(previous: Transcript, owned: Transcript): Transcript {
  const {stream: oldStream, messages: before, todos: oldTodos = [], ...oldState} = previous;
  const {stream, messages, todos = [], ...state} = owned;
  if (before.length !== messages.length || !sameValue(oldState, state) || !sameValue(oldTodos, todos)) return owned;
  if (before !== messages) {
    for (let index = 0; index < before.length; index++) {
      const row = before[index];
      const other = messages[index];
      if (row === other) continue;
      if (row.id !== other.id || row.role !== other.role || row.text !== other.text
        || !sameValue(row.activity, other.activity) || !sameValue(row.images, other.images) || !sameValue(row.files, other.files)) return owned;
      if (row.activity || row.images || row.files) messages[index] = row;
    }
  }
  return oldStream === stream ? previous : {...previous, stream};
}

type Messages = Transcript['messages'];

export type TranscriptStore = Omit<ReturnType<typeof createTranscriptStore>, 'refetch'>;

type Turn = {key: string | undefined; at: number};
type CachedTranscript = {read?: TranscriptRead; checkedAt: number; turn?: Turn; cost: number};
type SnapshotLoad = {early?: MessageDelta[]; discard?: boolean};
type ActiveStream = {
  token: string;
  next: number;
  insert: number;
  turnStart: number;
  rows: Record<MessageDelta['role'], Map<string, number>>;
  assistant?: string;
  output?: {since: number; last: number; bytes: number; rate?: number};
  appends: Map<number, string>;
  frame?: number;
};
type ActiveTranscript = {
  id: string;
  listeners: Set<() => void>;
  read: TranscriptRead;
  checkedAt: number;
  turn?: Turn;
  dirty: boolean;
  pending: boolean;
  running: boolean;
  loading?: SnapshotLoad;
  stream?: ActiveStream;
  superseded?: string;
  timer?: ReturnType<typeof setTimeout>;
};

const emptyRead: TranscriptRead = {id: null};
const cacheAgeMs = 2 * 60_000;
const cacheLimit = 6;
const cacheBudget = 2_000_000;
const transcriptCoalesceMs = 100;
const streamingThought = {kind: 'thought', label: 'Thinking…', status: 'streaming', durationMs: null} as const;
const thinkingActivity = {kind: 'thinking'} as const;

function startStream(token: string, messages: Messages): ActiveStream {
  const rows = {assistant: new Map<string, number>(), reasoning: new Map<string, number>()};
  let insert = messages.length;
  while (insert && messages[insert - 1].role === 'queued') insert--;
  return {token, next: 0, insert, turnStart: currentTurnStart(messages), rows, appends: new Map()};
}

const outputIdleMs = 2000;

function recordOutput(stream: ActiveStream, bytes: number, at: number) {
  const sample = stream.output;
  if (!sample || at - sample.last >= outputIdleMs) {
    stream.output = {since: at, last: at, bytes: 0};
    return;
  }
  sample.last = at;
  sample.bytes += bytes;
  const ms = at - sample.since;
  if (ms < 500) return;

  const rate = sample.bytes / 4 * 1000 / ms;
  sample.rate = sample.rate === undefined ? rate : (sample.rate + rate) / 2;
  sample.bytes = 0;
  sample.since = at;
}

type DeltaBatch = {deltas: readonly MessageDelta[]; at: number; live: boolean};

function updateRows(data: Transcript, stream: ActiveStream, batch?: DeltaBatch) {
  const {appends} = stream;
  let next = data;
  let textOnly = true;

  function write(index: number, row: Messages[number]) {
    if (next === data) next = {...data, messages: data.messages.slice()};
    if (row.role === 'reasoning') {
      row.activity = streamingThought;
      next.composerActivity ??= thinkingActivity;
    }
    if (index < stream.turnStart || index === stream.insert) textOnly = false;
    if (index === stream.insert) next.messages.splice(stream.insert++, 0, row);
    else next.messages[index] = row;
  }

  if (batch) {
    let bytes = 0;
    for (const {stream: token, from, to, id, role, text} of batch.deltas) {
      if (token !== stream.token) continue;
      if (from !== stream.next || to <= from) return;
      stream.next = to;
      if (!text) continue;
      stream.assistant = role === 'assistant' ? id : undefined;
      bytes += utf8Length(text);
      const rows = stream.rows[role];
      let index = rows.get(id);
      if (index === undefined) {
        index = lastMessageIndex(data.messages, role, id);
        if (index < 0) index = stream.insert;
        rows.set(id, index);
      }
      if (index === stream.insert) write(index, {id, role, text});
      else appends.set(index, (appends.get(index) ?? '') + text);
    }
    if (!batch.live && stream.next && batch.deltas.at(-1)?.stream !== stream.token) return;
    if (bytes) recordOutput(stream, bytes, batch.at);
  }
  if (!batch?.live) {
    for (const [index, append] of appends) {
      const row = next.messages[index];
      write(index, {...row, text: row.text + append});
    }
    appends.clear();
  }
  return {data: next, textOnly: textOnly && next.composerActivity === data.composerActivity};
}

function transcriptCacheCost(data: Transcript) {
  let cost = (data.cwd?.length ?? 0) + (data.branch?.length ?? 0) + (data.mode?.length ?? 0)
    + data.status.length + (data.disconnect?.length ?? 0) + (data.composerActivity?.detail?.length ?? 0);
  for (const {id, role, text, activity, images, files} of data.messages) {
    cost += 128 + id.length + role.length + text.length + (activity?.label.length ?? 0)
      + (activity?.preview?.input.length ?? 0) + (activity?.preview?.output.length ?? 0)
      + (activity?.preview?.path?.length ?? 0);
    if (images) for (const image of images) cost += 32 + image.label.length + (image.key?.length ?? 0);
    if (files) for (const file of files) cost += 32 + file.name.length + file.kind.length;
    if (cost > cacheBudget) return cost;
  }
  for (const decision of data.decisions) {
    cost += 128 + decision.id.length + decision.title.length + decision.body.length + (decision.fields?.length ?? 0);
    for (const option of decision.options) cost += 32 + option.value.length + option.label.length;
  }
  for (const todo of data.todos ?? []) cost += 64 + todo.id.length + todo.text.length + (todo.phase?.length ?? 0);
  for (const command of data.commands ?? []) {
    cost += 64 + command.name.length + (command.description?.length ?? 0);
    for (const alias of command.aliases ?? []) cost += 16 + alias.length;
  }
  return cost;
}

function lastMessageIndex(messages: Messages, role: string, id?: string) {
  for (let index = messages.length - 1; index >= 0; index--) {
    const row = messages[index];
    if (row.role === role && (id === undefined || row.id === id)) return index;
  }
  return -1;
}

type AnimationFrames = Pick<typeof globalThis, 'requestAnimationFrame' | 'cancelAnimationFrame'>;

export function createTranscriptStore(load: (id: string) => Promise<Transcript>, now = () => performance.now(), frames: AnimationFrames = globalThis) {
  const {subscribe, notify} = createSubscriptions();
  const active = new Map<string, ActiveTranscript>();
  const cache = new Map<string, CachedTranscript>();
  let cacheCost = 0;
  let selected: ActiveTranscript | undefined;
  let layout = emptyRead;

  function isActive(entry: ActiveTranscript) {
    return active.get(entry.id) === entry;
  }

  function publish(entry: ActiveTranscript, read: TranscriptRead, textOnly = false) {
    entry.read = read;
    if (entry === selected) {
      if (!textOnly) layout = read;
      notify();
    }
    for (const listener of entry.listeners) listener();
  }

  function dropCached(id: string, keepTurn = false) {
    const entry = cache.get(id);
    if (!entry) return;
    cacheCost -= entry.cost;
    if (keepTurn) {
      entry.read = undefined;
      entry.cost = 0;
    } else {
      cache.delete(id);
    }
    return entry;
  }

  function remember(entry: ActiveTranscript) {
    const read = !entry.dirty && entry.read.data && now() - entry.checkedAt < cacheAgeMs ? entry.read : undefined;
    const cost = read?.data ? transcriptCacheCost(read.data) : 0;
    const stored = cost <= cacheBudget ? read : undefined;
    if (!stored && !entry.turn) return;
    cache.set(entry.id, {read: stored, checkedAt: entry.checkedAt, turn: entry.turn, cost: stored ? cost : 0});
    if (stored) cacheCost += cost;
    while (cache.size > cacheLimit || cacheCost > cacheBudget) dropCached(cache.keys().next().value!);
  }

  function getCached(id: string | null) {
    if (id === null) return emptyRead;
    const entry = cache.get(id);
    return entry?.read && now() - entry.checkedAt < cacheAgeMs ? entry.read : undefined;
  }

  function stopStream(entry: ActiveTranscript, keepAppends: boolean) {
    const stream = entry.stream;
    if (!stream) return;
    if (stream.frame !== undefined) frames.cancelAnimationFrame(stream.frame);
    if (keepAppends && stream.appends.size) entry.read = {...entry.read, data: updateRows(entry.read.data!, stream)!.data};
    entry.stream = undefined;
  }

  function receiveDeltas(entry: ActiveTranscript, deltas: readonly MessageDelta[] | undefined) {
    const {id, loading, stream, superseded} = entry;
    if (!deltas?.length) return false;
    const session = deltas.every(delta => delta.session === id) ? deltas : deltas.filter(delta => delta.session === id);
    if (!session.length) return false;
    const incoming = superseded === undefined ? session : session.filter(delta => delta.stream !== superseded);
    if (!incoming.length) return true;
    if (loading && entry.timer === undefined) {
      entry.dirty = true;
      if (!entry.pending) {
        const early = loading.early ??= [];
        if (early.length + incoming.length > 512) queueRead(entry);
        else early.push(...incoming);
      }
      return true;
    }

    const previous = entry.read.data!;
    const at = now();
    const data = stream && stream.token === incoming.at(-1)?.stream
      ? updateRows(previous, stream, {deltas: incoming, live: true, at})?.data
      : undefined;
    if (!stream || !data) {
      queueRead(entry);
      return true;
    }
    entry.superseded = undefined;
    entry.checkedAt = at;
    if (stream.appends.size && stream.frame === undefined) {
      stream.frame = frames.requestAnimationFrame(() => {
        if (!isActive(entry) || stream !== entry.stream) return;
        stream.frame = undefined;
        const {data, textOnly} = updateRows(entry.read.data!, stream)!;
        publish(entry, {...entry.read, data, streamingId: stream.assistant}, textOnly);
      });
    }
    if (data !== previous) {
      publish(entry, {...entry.read, data, streamingId: stream.assistant});
    }
    return true;
  }

  async function drain(entry: ActiveTranscript) {
    entry.running = true;
    while (isActive(entry) && entry.pending) {
      entry.pending = false;
      const loading: SnapshotLoad = entry.loading = {};
      try {
        const data = await load(entry.id);
        if (entry.loading !== loading) return;
        entry.loading = undefined;
        if (!isActive(entry)) continue;
        if (loading.discard) {
          entry.superseded = data.stream ?? entry.superseded;
          continue;
        }
        const previous = entry.read;
        const before = previous.data;
        let next = before ? reconcileTranscript(before, data) : data;
        if (before?.stream !== undefined && before.stream !== data.stream) entry.superseded = before.stream;
        if (data.stream !== undefined) {
          if (entry.timer !== undefined) queueRead(entry);
          if (!entry.pending) {
            const stream = startStream(data.stream, next.messages);
            const reconciled = loading.early
              ? updateRows(next, stream, {deltas: loading.early, live: false, at: now()})?.data
              : next;
            if (reconciled) {
              entry.stream = stream;
              if (stream.next) entry.superseded = undefined;
              next = reconciled;
            } else {
              queueRead(entry);
            }
          }
        }
        if (data.working) {
          const key = data.activeTurn ?? data.messages[lastMessageIndex(data.messages, 'user')]?.id;
          if (!entry.turn || entry.turn.key !== key) entry.turn = {key, at: now()};
        } else {
          entry.turn = undefined;
        }
        entry.checkedAt = now();
        entry.dirty = entry.pending || entry.timer !== undefined;
        if (next !== before || previous.error || previous.revalidating || previous.startedAt !== entry.turn?.at) {
          publish(entry, {id: entry.id, data: next, startedAt: entry.turn?.at, streamingId: entry.stream?.assistant});
        }
      } catch (error) {
        if (entry.loading !== loading) return;
        entry.loading = undefined;
        if (!isActive(entry) || loading.discard) continue;
        entry.dirty = true;
        const message = error instanceof Error && error.message ? error.message : 'The desktop service did not respond.';
        if (message !== entry.read.error) {
          publish(entry, {...entry.read, error: message});
        }
      }
    }
    entry.running = false;
  }

  function queueRead(entry: ActiveTranscript, reason: 'refresh' | 'restart' | 'activate' = 'refresh') {
    if (!isActive(entry)) return;
    stopStream(entry, false);
    if (entry.loading) entry.loading.early = undefined;
    entry.dirty ||= reason !== 'activate';
    clearTimeout(entry.timer);
    entry.timer = undefined;
    entry.pending = true;
    if (!entry.running || (reason === 'restart' && entry.loading)) void drain(entry);
  }

  function activate(id: string) {
    const existing = active.get(id);
    if (existing) return existing;
    const read = getCached(id);
    const cached = dropCached(id);
    const entry: ActiveTranscript = {
      id, listeners: new Set(), read: read ? {...read, revalidating: true} : {id},
      checkedAt: cached?.checkedAt ?? 0, turn: cached?.turn, dirty: !read, pending: false, running: false,
    };
    active.set(id, entry);
    queueRead(entry, 'activate');
    return entry;
  }

  function release(entry: ActiveTranscript) {
    if (entry === selected || entry.listeners.size) return;
    active.delete(entry.id);
    clearTimeout(entry.timer);
    if (entry.loading) entry.loading.early = undefined;
    stopStream(entry, true);
    remember(entry);
  }

  return {
    subscribe,
    getSnapshot: () => selected?.read ?? emptyRead,
    getLayoutSnapshot: () => layout,
    getOutputRate() {
      const sample = selected?.stream?.output;
      return sample && now() - sample.last < outputIdleMs ? sample.rate : undefined;
    },
    getCached,
    refresh() {
      if (selected) queueRead(selected);
    },
    refetch(id: string, block = true) {
      const entry = active.get(id);
      if (!entry) {
        dropCached(id, true);
        return;
      }
      if (entry.loading) entry.loading.discard = true;
      if (block && entry.read.data && !entry.read.revalidating) {
        publish(entry, {...entry.read, revalidating: true});
      }
      queueRead(entry);
    },
    select(id: string | null) {
      if ((selected?.id ?? null) === id) return;
      const previous = selected;
      selected = id === null ? undefined : activate(id);
      if (selected?.read.error && !selected.running) queueRead(selected);
      if (previous) release(previous);
      layout = selected?.read ?? emptyRead;
      notify();
    },
    delegated(id: string) {
      const blank: TranscriptRead = {id};
      return {
        getSnapshot: () => active.get(id)?.read ?? getCached(id) ?? blank,
        subscribe(listener: () => void) {
          const entry = activate(id);
          const view = () => listener();
          entry.listeners.add(view);
          return () => {
            if (entry.listeners.delete(view)) release(entry);
          };
        },
        refresh() {
          const entry = active.get(id);
          if (entry) queueRead(entry);
        },
      };
    },
    invalidate({resync, changed, removed, deltas}: SessionInvalidation, polling = false) {
      for (const id of resync ? cache.keys() : changed) dropCached(id, true);
      for (const id of removed) dropCached(id);
      for (const entry of active.values()) {
        if (removed.includes(entry.id)) {
          entry.turn = undefined;
          entry.superseded = entry.read.data?.stream ?? entry.superseded;
          stopStream(entry, false);
          publish(entry, {id: entry.id});
          queueRead(entry, 'restart');
        } else if (resync) {
          queueRead(entry, polling ? 'refresh' : 'restart');
        } else if (changed.includes(entry.id) && !receiveDeltas(entry, deltas)) {
          const data = entry.read.data;
          if ((data?.stream !== undefined && data.composerActivity?.kind !== 'tool') || entry.loading?.early) {
            queueRead(entry);
          } else {
            entry.dirty = true;
            entry.timer ??= setTimeout(() => queueRead(entry), transcriptCoalesceMs);
          }
        }
      }
    },
  };
}
